//! What a hosted metadata plane receives (backlog E11.2): never customer rows, only ids,
//! counts and digests.
//!
//! * **Approval routing** (E11.2.1, `--notify-webhook URL`): when a changeset is proposed or
//!   decided, a JSON event goes to the webhook: workbook and changeset ids, state, title, row
//!   counts and the review link. It carries a ticket (`Alephgrid-Ticket`, PASETO v4.public,
//!   audience = the webhook URL, scope `notify`, claim `body_sha256`), which the receiver checks
//!   with `/.well-known/alephgrid/keys.json`.
//! * **Read budget alerts** (docs/GOVERNED_SCALE_PLAN.md, C2): when an agent connection uses up
//!   its daily read budget, one event a day (`agent.read_budget_exhausted`: the connection,
//!   counts and budgets) goes to the same webhook, with a ticket whose subject is
//!   `connection:<id>`.
//! * **Receipt anchoring** (E11.2.2, `--anchor-url URL`): every few minutes the head of the
//!   receipt chain (sequence number and hash, signed with the receipt key) is posted. An
//!   anchor that saw a head can later prove the server did not rewrite history before it,
//!   including `passkey_registered` receipts: a server cannot quietly register a key for a
//!   person and then remove the trace.

use std::time::Duration;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::state::Shared;

fn client() -> Option<reqwest::Client> {
    reqwest::Client::builder().timeout(Duration::from_secs(10)).redirect(reqwest::redirect::Policy::none()).build().ok()
}

/// Send a changeset event to the notification webhook, if one is set (fire and forget).
pub fn changeset_event(state: &Shared, workbook: &str, changeset: &str, cs_state: &str, title: Option<&str>, effect: Option<&Value>) {
    // The space's own approval channels (Slack, Teams, email), when it has any.
    crate::integrations::approvals::changeset_event(state, workbook, changeset, cs_state, title, effect);
    let Some(url) = state.config.notify_webhook.clone() else { return };
    let base = state.auth.config.public_url.clone().unwrap_or_default();
    let event = json!({
        "type": if cs_state == "pending" { "changeset.proposed" } else { "changeset.decided" },
        "workbook": workbook,
        "changeset": changeset,
        "state": cs_state,
        "title": title,
        "effect": effect,
        "review_url": format!("{base}/w/{workbook}?review={changeset}"),
        "at_ms": crate::auth::now_ms(),
    });
    send(state, &url, &format!("workbook:{workbook}"), event);
}

/// Send an event about an agent connection (its read budget ran out) to the notification
/// webhook, if one is set (fire and forget). Ids and counts only, never rows.
pub fn agent_event(state: &Shared, kind: &str, space: &str, connection: &str, detail: Value) {
    let Some(url) = state.config.notify_webhook.clone() else { return };
    let event = json!({ "type": kind, "space": space, "connection": connection, "detail": detail, "at_ms": crate::auth::now_ms() });
    send(state, &url, &format!("connection:{connection}"), event);
}

/// Send an event about the receipts themselves (self-verification failed) to the notification
/// webhook, if one is set. Entry numbers and what is wrong, never what a receipt says.
pub fn ledger_event(state: &Shared, kind: &str, detail: Value) {
    let Some(url) = state.config.notify_webhook.clone() else { return };
    let event = json!({ "type": kind, "detail": detail, "at_ms": crate::auth::now_ms() });
    send(state, &url, "ledger", event);
}

/// Send an event about a linked table (`source.drift`: rows changed at its source without a
/// write-back of the ledger) to the notification webhook, if one is set (fire and forget).
/// Counts and ids only, never rows or keys.
pub fn source_event(state: &Shared, kind: &str, workbook: &str, detail: Value) {
    let Some(url) = state.config.notify_webhook.clone() else { return };
    let base = state.auth.config.public_url.clone().unwrap_or_default();
    let event = json!({ "type": kind, "workbook": workbook, "detail": detail, "workbook_url": format!("{base}/w/{workbook}"), "at_ms": crate::auth::now_ms() });
    send(state, &url, &format!("workbook:{workbook}"), event);
}

/// Post `event` with a `notify` ticket for `subject` (fire and forget).
fn send(state: &Shared, url: &str, subject: &str, event: Value) {
    let Some(tickets) = state.auth.tickets.as_ref() else { return };
    let base = state.auth.config.public_url.clone().unwrap_or_default();
    let body = event.to_string();
    let digest = alephgrid_auth::hex(&Sha256::digest(body.as_bytes()));
    let ticket = tickets.issue(&base, url, subject, "notify", 300, json!({ "body_sha256": digest }));
    let url = url.to_string();
    let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
    rt.spawn(async move {
        let Some(http) = client() else { return };
        match http.post(&url).header("content-type", "application/json").header("alephgrid-ticket", ticket).body(body).send().await {
            Ok(r) if r.status().is_success() => {}
            Ok(r) => tracing::warn!("notification webhook answered {}", r.status()),
            Err(e) => tracing::warn!("notification webhook unreachable: {e}"),
        }
    });
}

/// Post the receipt chain's head to the anchor every `every`, when it moved.
///
/// The post also carries the receipt log's newest checkpoint (`checkpoint`, a C2SP signed
/// note) with a consistency proof (`consistency`) from the checkpoint size the anchor last
/// accepted (`old_size`), so the anchor can be a witness (`alephgrid witness serve` takes it at
/// `/anchor`): it checks the proof and answers `{"cosignature": line}`, which the server keeps
/// when the witness is one of its `--witness` keys. A 409 with `{"size": n}` says which size
/// the witness last saw; the next post proves from there.
pub fn start_anchoring(state: &Shared, every: Duration) -> Option<tokio::task::JoinHandle<()>> {
    let url = state.config.anchor_url.clone()?;
    let s = state.clone();
    Some(tokio::spawn(async move {
        let Some(http) = client() else { return };
        let mut last = 0u64;
        let mut anchored_size = 0u64;
        loop {
            let (st, old) = (s.clone(), anchored_size);
            let head = tokio::task::spawn_blocking(move || -> anyhow::Result<Option<(Value, Option<crate::governance::tlog::CheckpointRow>)>> {
                let Some(ledger) = st.auth.ledger.as_ref() else { return Ok(None) };
                let Some((seq, hash)) = crate::governance::ledger::head(&st.auth.store)? else { return Ok(None) };
                let server = st.auth.config.public_url.clone().unwrap_or_default();
                let statement = format!("alephgrid-anchor\n{server}\n{seq}\n{hash}");
                let mut v = json!({ "server": server, "seq": seq, "head": hash, "at_ms": crate::auth::now_ms(), "kid": ledger.kid(), "public": ledger.public(), "sig": ledger.sign_hex(statement.as_bytes()),
                    "pq_kid": ledger.pq_kid(), "pq_sig": ledger.pq_sign_hex(b"alephgrid-anchor", statement.as_bytes()).ok() });
                let cp = crate::governance::tlog::latest(&st.auth.store)?;
                if let Some(c) = &cp {
                    let from = if old <= c.size { old } else { 0 };
                    let proof = st.auth.store.txn(|conn| crate::governance::tlog::consistency(conn, from, c.size))?;
                    v["checkpoint"] = json!(c.note);
                    v["old_size"] = json!(from);
                    v["consistency"] = json!(proof.iter().map(|h| alephgrid_auth::merkle::b64(h)).collect::<Vec<_>>());
                }
                Ok(Some((v, cp)))
            })
            .await;
            if let Ok(Ok(Some((h, cp)))) = head {
                let seq = h["seq"].as_u64().unwrap_or(0);
                if seq != last {
                    match http.post(&url).json(&h).send().await {
                        Ok(r) if r.status().is_success() => {
                            last = seq;
                            let answer: Value = r.json().await.unwrap_or(Value::Null);
                            if let (Some(line), Some(cp)) = (answer["cosignature"].as_str().map(str::to_string), cp) {
                                anchored_size = cp.size;
                                let st = s.clone();
                                let _ = tokio::task::spawn_blocking(move || crate::governance::witness::accept_cosignature(&st, &cp, &line)).await;
                            }
                        }
                        Ok(r) if r.status().as_u16() == 409 => {
                            let answer: Value = r.json().await.unwrap_or(Value::Null);
                            anchored_size = answer["size"].as_u64().unwrap_or(0);
                        }
                        Ok(r) => tracing::warn!("receipt anchor answered {}", r.status()),
                        Err(e) => tracing::warn!("receipt anchor unreachable: {e}"),
                    }
                }
            }
            tokio::time::sleep(every).await;
        }
    }))
}
