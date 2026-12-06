//! Changesets on the server (docs/AGENT_ACCOUNTABILITY.md §4.4, §5, backlog E3.4–E3.7):
//! agents propose, people decide.
//!
//! * [`propose`]: an agent's operation is previewed in the workbook (the real change, rolled
//!   back) and recorded as a pending changeset; a row in the control database's
//!   `agent_proposals` (kind `changeset`) indexes it for the inbox across workbooks.
//! * [`decide`]: a person approves (the workbook reruns the op and commits only on an equal
//!   effect, else the changeset goes stale) or rejects, with a comment.
//! * [`revert`], [`withdraw`], [`status`], [`list`].
//!
//! Write policy (§6.1): at most [`MAX_PENDING`] pending changesets per connection and
//! [`MAX_ROWS`] rows touched per changeset; destructive operations cannot be proposed.

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

use crate::auth::store::AgentConnection;
use crate::auth::{Cap, Principal};
use crate::sched::Class;
use crate::state::{Shared, Work};
use alephgrid_core::{ChangeOp, Changeset, NewChangeset};

/// Rows shown per kind in a preview.
pub const SAMPLE: usize = 50;
/// Pending changesets one connection may have open.
pub const MAX_PENDING: usize = 50;
/// Rows one changeset may touch (inserted + updated + deleted).
pub const MAX_ROWS: u64 = 1_000_000;

/// What an agent asks for.
pub struct Proposal {
    pub op: ChangeOp,
    pub title: String,
    pub rationale: String,
    pub operation_id: Option<String>,
    pub supersedes: Option<String>,
    pub run: Option<String>,
    pub taint: Vec<String>,
}

fn proposer_of(conn: &AgentConnection) -> String {
    format!("agent:{}", conn.id)
}

async fn lease(state: &Shared, workbook: &str) -> Result<crate::state::Lease> {
    let (s, w) = (state.clone(), workbook.to_string());
    tokio::task::spawn_blocking(move || s.get(&w)).await.map_err(|e| anyhow!("{e}"))?
}

pub(crate) async fn on_workbook<T: Send + 'static>(state: &Shared, workbook: &str, class: Class, f: impl FnOnce(&mut alephgrid_core::Workbook) -> Result<T> + Send + 'static) -> Result<T> {
    let h = lease(state, workbook).await?;
    h.run(crate::http::http_job(class, state), None, None, Work::Write(Box::new(f))).await
}

fn notify(state: &Shared, workbook: &str, changeset: &str, cs_state: &str) {
    state.metrics.inc("alephgrid_changesets_total", &[("event", crate::metrics::changeset_label(cs_state))]);
    if let Ok(h) = state.get(workbook) {
        let _ = h.events.send(crate::ws::Event::ChangesetChanged { origin: 0, changeset: changeset.to_string(), state: cs_state.to_string() });
    }
}

/// A changeset as agents and listings see it: the effect summary, samples, taint, the link a
/// person opens to review it.
pub fn view(workbook: &str, cs: &Changeset) -> Value {
    json!({
        "changeset": cs.id,
        "workbook": workbook,
        "state": cs.state,
        "title": cs.title,
        "rationale": cs.rationale,
        "proposer": cs.proposer,
        "op": cs.op,
        "effect": alephgrid_core::changeset::effect_summary(&cs.effect),
        "samples": cs.effect.tables,
        "digest": cs.effect.digest,
        "base_revision": cs.effect.base_revision,
        "taint": cs.taint,
        "checks": cs.effect.checks,
        "reason": cs.reason,
        "decided_by": cs.decided_by,
        "decided_at": cs.decided_at,
        "applied_revision": cs.applied_revision,
        "supersedes": cs.supersedes,
        "created_at": cs.created_at,
        "review_link": format!("/w/{workbook}?changeset={}", cs.id),
    })
}

/// Preview an agent's operation and record it as a pending changeset.
pub async fn propose(state: &Shared, conn: &AgentConnection, workbook: &str, p: Proposal) -> Result<Value> {
    if p.title.trim().is_empty() || p.title.chars().count() > 200 {
        bail!(crate::auth::bad_request("give the change a title (1 to 200 characters) that says what it does"));
    }
    if p.rationale.chars().count() > 4000 {
        bail!(crate::auth::bad_request("keep the rationale under 4,000 characters"));
    }
    {
        let (s, id) = (state.clone(), conn.id.clone());
        let pending = tokio::task::spawn_blocking(move || s.auth.store.proposals(&id)).await??.into_iter().filter(|x| x.kind == "changeset" && x.status == "pending").count();
        if pending >= MAX_PENDING {
            bail!(crate::auth::conflict(format!("this connection has {pending} pending changesets; wait for decisions or withdraw some (at most {MAX_PENDING})")));
        }
    }
    let proposer = proposer_of(conn);
    let op = p.op.clone();
    let (title, rationale, op_id, supersedes, run, taint) = (p.title.trim().to_string(), p.rationale.clone(), p.operation_id.clone(), p.supersedes.clone(), p.run.clone(), p.taint.clone());
    let who = proposer.clone();
    let cs = on_workbook(state, workbook, Class::Bulk, move |wb| {
        let effect = wb.preview_change(&who, &op, SAMPLE)?;
        let touched: u64 = effect.tables.iter().map(|t| t.inserted + t.updated + t.deleted).sum();
        if touched > MAX_ROWS {
            bail!(crate::auth::bad_request(format!("this change touches {touched} rows; split it into changesets of at most {MAX_ROWS}")));
        }
        if touched == 0 && effect.tables.iter().all(|t| !t.created) {
            bail!(crate::auth::bad_request("this change would change nothing; check its conditions"));
        }
        wb.create_changeset(
            NewChangeset { op: &op, title: &title, rationale: &rationale, proposer: &who, run: run.as_deref(), taint: &taint, supersedes: supersedes.as_deref(), operation_id: op_id.as_deref() },
            &effect,
        )
    })
    .await?;
    // The inbox index (control database).
    {
        let (s, c, w, cs2) = (state.clone(), conn.id.clone(), workbook.to_string(), cs.clone());
        let op_id = p.operation_id.clone();
        tokio::task::spawn_blocking(move || {
            let payload = json!({ "changeset": cs2.id, "effect": alephgrid_core::changeset::effect_summary(&cs2.effect), "taint": cs2.taint });
            s.auth.store.create_proposal(&cs2.id, &c, op_id.as_deref(), &w, "changeset", &cs2.title, &payload, cs2.effect.base_revision)
        })
        .await??;
    }
    notify(state, workbook, &cs.id, &cs.state);
    super::plane::changeset_event(state, workbook, &cs.id, &cs.state, Some(&cs.title), Some(&alephgrid_core::changeset::effect_summary(&cs.effect)));
    let mut v = view(workbook, &cs);
    let failed: Vec<&str> = cs.effect.failed_checks().map(|c| c.name.as_str()).collect();
    v["note"] = if failed.is_empty() {
        json!("Nothing has changed. A person reviews this changeset at review_link and approves or rejects it; check with changeset_status.")
    } else {
        json!(format!(
            "Nothing has changed. With this change the workbook's checks {} fail (see checks), so it cannot be approved as it is. Fix the change and propose it again with supersedes.",
            failed.iter().map(|n| format!("{n:?}")).collect::<Vec<_>>().join(", ")
        ))
    };
    Ok(v)
}

/// The changeset, if the agent proposed it.
pub async fn status(state: &Shared, conn: &AgentConnection, workbook: &str, id: &str) -> Result<Value> {
    let (who, id2) = (proposer_of(conn), id.to_string());
    let w = workbook.to_string();
    on_workbook(state, workbook, Class::Interactive, move |wb| {
        let cs = wb.changeset(&id2)?.filter(|c| c.proposer == who).ok_or_else(|| crate::auth::not_found("no such changeset"))?;
        Ok(view(&w, &cs))
    })
    .await
}

/// Changesets in a workbook: all of them for people, the agent's own for agents.
pub async fn list(state: &Shared, workbook: &str, proposer: Option<String>, filter: Option<String>) -> Result<Value> {
    let w = workbook.to_string();
    on_workbook(state, workbook, Class::Interactive, move |wb| {
        let all = wb.changesets(filter.as_deref(), proposer.as_deref())?;
        Ok(json!(all.iter().map(|c| view(&w, c)).collect::<Vec<_>>()))
    })
    .await
}

/// The agent takes its own pending (or stale) changeset back.
pub async fn withdraw(state: &Shared, conn: &AgentConnection, workbook: &str, id: &str) -> Result<Value> {
    let (who, id2, w) = (proposer_of(conn), id.to_string(), workbook.to_string());
    let v = on_workbook(state, workbook, Class::Interactive, move |wb| {
        let cs = wb.changeset(&id2)?.filter(|c| c.proposer == who).ok_or_else(|| crate::auth::not_found("no such changeset"))?;
        if !wb.set_changeset_state(&cs.id, &["pending", "stale"], "withdrawn", Some(&who), Some("withdrawn by the agent"))? {
            bail!(crate::auth::conflict(format!("this changeset is already {}", cs.state)));
        }
        Ok(view(&w, &wb.changeset(&id2)?.ok_or_else(|| anyhow!("changeset vanished"))?))
    })
    .await?;
    let (s, i) = (state.clone(), id.to_string());
    let _ = tokio::task::spawn_blocking(move || s.auth.store.decide_proposal(&i, "withdrawn", "agent", None)).await;
    notify(state, workbook, id, "withdrawn");
    Ok(v)
}

/// The effect digest of a changeset (what a passkey decision signs).
pub async fn digest_of(state: &Shared, workbook: &str, id: &str) -> Result<String> {
    let id2 = id.to_string();
    on_workbook(state, workbook, Class::Interactive, move |wb| Ok(wb.changeset(&id2)?.ok_or_else(|| crate::auth::not_found("no such changeset"))?.effect.digest)).await
}

/// A person approves or rejects a pending changeset. A person with a passkey must sign the
/// decision with it (`assertion`); the receipt keeps the signature.
#[allow(clippy::too_many_arguments)]
pub async fn decide_signed(state: &Shared, p: &Principal, headers: &axum::http::HeaderMap, workbook: &str, id: &str, approve: bool, comment: Option<String>, assertion: Option<crate::auth::passkeys::Assertion>) -> Result<Value> {
    let signed = {
        let (s, pp) = (state.clone(), p.clone());
        let has = tokio::task::spawn_blocking(move || crate::auth::passkeys::has_passkey(&s, &pp)).await??;
        match (has, assertion) {
            (false, _) => None,
            (true, None) => bail!(crate::auth::Denied::StepUp("decide on changesets: confirm with your passkey".into())),
            (true, Some(a)) => {
                let digest = digest_of(state, workbook, id).await?;
                let (s, pp, h, w, c, d) = (state.clone(), p.clone(), headers.clone(), workbook.to_string(), id.to_string(), digest.clone());
                Some((tokio::task::spawn_blocking(move || crate::auth::passkeys::verify_decision(&s, &pp, &h, &w, &c, &d, approve, &a)).await??, digest))
            }
        }
    };
    let mut v = decide_inner(state, p, workbook, id, approve, comment, signed.as_ref().map(|(_, d)| d.clone())).await?;
    if let Some((sig, _)) = signed {
        state.auth.receipt("decision", None, Some(workbook), &p.actor(), json!({ "changeset": id, "approve": approve, "passkey_assertion": sig, "digest": v["digest"] }));
        v["passkey_signed"] = json!(true);
    }
    Ok(v)
}

/// A person approves or rejects a pending changeset.
pub async fn decide(state: &Shared, p: &Principal, workbook: &str, id: &str, approve: bool, comment: Option<String>) -> Result<Value> {
    decide_inner(state, p, workbook, id, approve, comment, None).await
}

/// `signed`: the effect digest the person's passkey signed, when it did.
async fn decide_inner(state: &Shared, p: &Principal, workbook: &str, id: &str, approve: bool, comment: Option<String>, signed: Option<String>) -> Result<Value> {
    let passkey = signed.is_some();
    if !p.is_person() {
        bail!(crate::auth::forbidden("decide on changesets: only a signed-in person can"));
    }
    let (s, pp, w) = (state.clone(), p.clone(), workbook.to_string());
    let space = tokio::task::spawn_blocking(move || -> Result<crate::auth::Space> {
        let (space, _) = s.require_workbook(&pp, &w, Cap::Decide)?;
        if !passkey {
            s.auth.require_recent_auth(&pp, "decide on changesets")?;
        }
        Ok(space)
    })
    .await??;
    let actor = p.actor();
    let w = workbook.to_string();
    let (id2, a2) = (id.to_string(), actor.clone());
    // Who proposed it (for separation of duties) and the effect the person is deciding on.
    let (proposer, reviewed) = on_workbook(state, workbook, Class::Interactive, move |wb| {
        let cs = wb.changeset(&id2)?.ok_or_else(|| crate::auth::not_found("no such changeset"))?;
        Ok((cs.proposer, cs.effect.digest))
    })
    .await?;
    // The decision as the owner receives it (EA.9.1): what a passkey signed, else what the
    // person was shown now.
    let grant = {
        let (s, pp, c, d) = (state.clone(), p.clone(), id.to_string(), signed.unwrap_or(reviewed));
        tokio::task::spawn_blocking(move || super::grant::Grant::decision(&s, &pp, &c, &d, passkey)).await??
    };
    let decided_by = serde_json::to_value(grant.decided_by())?;
    let separation = {
        let (s, pr, pp) = (state.clone(), proposer.clone(), p.clone());
        tokio::task::spawn_blocking(move || -> Result<&'static str> {
            let person = pr.strip_prefix("agent:").and_then(|c| s.auth.store.agent(c).ok().flatten()).and_then(|(c, _)| c.on_behalf_of);
            Ok(match (&pp, person) {
                (Principal::Local, _) => "none (local mode)",
                (Principal::User { user, .. }, Some(u)) if user.id == u => "self",
                _ => "another person",
            })
        })
        .await??
    };
    if approve && separation == "self" && !space.allow_self_approval {
        bail!(crate::auth::forbidden("approve a changeset of an agent acting for you: another person decides, unless an owner allows self-approval in this space"));
    }
    let id2 = id.to_string();
    let outcome = on_workbook(state, workbook, Class::Bulk, move |wb| -> Result<(Value, Option<u64>)> {
        if approve {
            // The owner's check: exactly the changeset and effect the person decided on.
            let current = wb.changeset(&id2)?.ok_or_else(|| crate::auth::not_found("no such changeset"))?;
            grant.check(&current.id, &current.effect.digest)?;
            match wb.apply_changeset(&id2, grant.actor()) {
                Ok(Ok((cs, c))) => Ok((view(&w, &cs), Some(c.revision))),
                Ok(Err(_)) => Ok((view(&w, &wb.changeset(&id2)?.ok_or_else(|| anyhow!("changeset vanished"))?), None)),
                Err(e) => Err(e),
            }
        } else {
            let cs = wb.changeset(&id2)?.ok_or_else(|| crate::auth::not_found("no such changeset"))?;
            if !wb.set_changeset_state(&id2, &["pending", "stale"], "rejected", Some(&a2), comment.as_deref())? {
                bail!(crate::auth::conflict(format!("this changeset is already {}", cs.state)));
            }
            Ok((view(&w, &wb.changeset(&id2)?.ok_or_else(|| anyhow!("changeset vanished"))?), None))
        }
    })
    .await?;
    let (v, revision) = outcome;
    let cs_state = v["state"].as_str().unwrap_or("").to_string();
    if let Some(created) = v["created_at"].as_u64() {
        state.metrics.observe("alephgrid_changeset_decision_seconds", &[], std::time::Duration::from_millis(crate::auth::now_ms().saturating_sub(created)));
    }
    {
        let (s, i, a, st, r) = (state.clone(), id.to_string(), actor.clone(), cs_state.clone(), v["reason"].clone());
        let _ = tokio::task::spawn_blocking(move || s.auth.store.decide_proposal(&i, &st, &a, Some(&json!({ "reason": r })))).await;
    }
    if let Some(rev) = revision {
        if let Ok(h) = state.get(workbook) {
            let _ = h.events.send(crate::ws::Event::TablesChanged { origin: 0, revision: rev });
        }
    }
    notify(state, workbook, id, &cs_state);
    super::plane::changeset_event(state, workbook, id, &cs_state, None, None);
    let action = match cs_state.as_str() {
        "applied" => "changeset_applied",
        "stale" => "changeset_stale",
        "rejected" => "changeset_rejected",
        _ => "changeset_decided",
    };
    state.auth.record(p, action, &space, workbook, json!({ "changeset": id, "proposer": proposer, "separation": separation, "self_approved": separation == "self", "revision": revision, "digest": v["digest"] }));
    let kind = if cs_state == "applied" { "change" } else { "decision" };
    if let Some(r) = state.auth.receipt(
        kind,
        Some(&space.id),
        Some(workbook),
        &p.actor(),
        json!({ "changeset": id, "state": cs_state, "proposer": proposer, "decided_by": decided_by, "separation": separation, "self_approved": separation == "self",
                "base_revision": v["base_revision"], "applied_revision": revision, "digest": v["digest"], "tables": v["effect"], "op": v["op"], "reason": v["reason"],
                "replay": if cs_state == "applied" { "the effect digest and the stored op; revert within retention" } else { "proof of the decision" } }),
    ) {
        let mut v = v;
        v["receipt"] = json!({ "seq": r.seq, "hash": r.hash, "kid": r.kid });
        return Ok(v);
    }
    Ok(v)
}

/// A person takes back an applied changeset (refused when later work touched the same rows).
pub async fn revert(state: &Shared, p: &Principal, workbook: &str, id: &str) -> Result<Value> {
    if !p.is_person() {
        bail!(crate::auth::forbidden("revert changesets: only a signed-in person can"));
    }
    let (s, pp, w) = (state.clone(), p.clone(), workbook.to_string());
    let space = tokio::task::spawn_blocking(move || s.require_workbook(&pp, &w, Cap::Decide).map(|(sp, _)| sp)).await??;
    let (id2, a, w) = (id.to_string(), p.actor(), workbook.to_string());
    let v = on_workbook(state, workbook, Class::Bulk, move |wb| Ok(view(&w, &wb.revert_changeset(&id2, &a)?))).await?;
    let (s, i, a) = (state.clone(), id.to_string(), p.actor());
    let _ = tokio::task::spawn_blocking(move || s.auth.store.decide_proposal(&i, "reverted", &a, None)).await;
    if let Ok(h) = state.get(workbook) {
        let _ = h.events.send(crate::ws::Event::Resync { revision: None });
    }
    notify(state, workbook, id, "reverted");
    state.auth.record(p, "changeset_reverted", &space, workbook, json!({ "changeset": id }));
    state.auth.receipt("decision", Some(&space.id), Some(workbook), &p.actor(), json!({ "changeset": id, "state": "reverted", "reverted_by": p.actor(), "applied_revision": v["applied_revision"] }));
    Ok(v)
}

// ------------------------------------------------------------------ HTTP (people)

pub mod routes {
    use axum::extract::{Path, Query, State};
    use axum::{Extension, Json};
    use serde::Deserialize;
    use serde_json::{json, Value};

    use crate::auth::{Cap, Principal};
    use crate::http::ApiResult;
    use crate::state::Shared;

    #[derive(Deserialize)]
    pub struct ListQuery {
        #[serde(default)]
        state: Option<String>,
    }

    /// `GET /api/workbooks/{id}/changesets[?state=pending]`
    pub async fn list(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Query(q): Query<ListQuery>) -> ApiResult<Json<Value>> {
        let (s, pp, w) = (state.clone(), p.clone(), id.clone());
        crate::http::blocking(move || s.require_workbook(&pp, &w, Cap::View).map(|_| ())).await?;
        Ok(Json(super::list(&state, &id, None, q.state).await?))
    }

    /// `GET /api/workbooks/{id}/changesets/{changeset}`
    pub async fn get(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, cs)): Path<(String, String)>) -> ApiResult<Json<Value>> {
        let (s, pp, w) = (state.clone(), p.clone(), id.clone());
        crate::http::blocking(move || s.require_workbook(&pp, &w, Cap::View).map(|_| ())).await?;
        let w = id.clone();
        let v = super::on_workbook(&state, &id, crate::sched::Class::Interactive, move |wb| {
            let c = wb.changeset(&cs)?.ok_or_else(|| crate::auth::not_found("no such changeset"))?;
            Ok(super::view(&w, &c))
        })
        .await?;
        Ok(Json(with_names(&state, v).await))
    }

    /// Add the names reviewers read: the agent behind `proposer` and the person in
    /// `decided_by` (ids stay as they are, for receipts and links).
    async fn with_names(state: &Shared, mut v: Value) -> Value {
        let s = state.clone();
        let (proposer, decided) = (v["proposer"].as_str().unwrap_or("").to_string(), v["decided_by"].as_str().unwrap_or("").to_string());
        let names = crate::http::blocking(move || -> anyhow::Result<(Option<String>, Option<String>)> {
            let agent = match proposer.strip_prefix("agent:") {
                Some(c) => s.auth.store.agent(c)?.map(|(c, _)| c.name),
                None => None,
            };
            let person = match decided.strip_prefix("user:") {
                Some(u) => s.auth.store.user(u)?.map(|u| u.name),
                None => None,
            };
            Ok((agent, person))
        })
        .await;
        if let Ok((agent, person)) = names {
            v["proposer_name"] = json!(agent);
            v["decided_by_name"] = json!(person);
        }
        v
    }

    #[derive(Deserialize)]
    pub struct DecideBody {
        approve: bool,
        #[serde(default)]
        comment: Option<String>,
        /// A passkey assertion over the decision challenge (people with passkeys).
        #[serde(default)]
        assertion: Option<crate::auth::passkeys::Assertion>,
    }

    /// `POST /api/workbooks/{id}/changesets/{changeset}/decide {approve, comment}`
    pub async fn decide(State(state): State<Shared>, Extension(p): Extension<Principal>, headers: axum::http::HeaderMap, Path((id, cs)): Path<(String, String)>, Json(b): Json<DecideBody>) -> ApiResult<Json<Value>> {
        if b.comment.as_ref().is_some_and(|c| c.chars().count() > 4000) {
            return Err(crate::auth::bad_request("keep the comment under 4,000 characters").into());
        }
        let v = super::decide_signed(&state, &p, &headers, &id, &cs, b.approve, b.comment, b.assertion).await?;
        Ok(Json(with_names(&state, v).await))
    }

    /// `POST /api/workbooks/{id}/changesets/{changeset}/revert`
    pub async fn revert(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, cs)): Path<(String, String)>) -> ApiResult<Json<Value>> {
        let v = super::revert(&state, &p, &id, &cs).await?;
        Ok(Json(with_names(&state, v).await))
    }

    /// `GET /api/changesets`: pending changesets across the workbooks this person may decide
    /// on (the inbox, backlog E4.1).
    pub async fn inbox(State(state): State<Shared>, Extension(p): Extension<Principal>) -> ApiResult<Json<Value>> {
        Ok(Json(
            crate::http::blocking(move || {
                let mut out = Vec::new();
                for c in state.auth.store.agents()? {
                    for prop in state.auth.store.proposals(&c.id)? {
                        if prop.kind != "changeset" || prop.status != "pending" {
                            continue;
                        }
                        if state.require_workbook(&p, &prop.workbook, Cap::Decide).is_err() {
                            continue;
                        }
                        out.push(json!({
                            "changeset": prop.id, "workbook": prop.workbook, "title": prop.name, "connection": c.id, "agent": c.name,
                            "created_at": prop.created_at, "effect": prop.payload["effect"], "taint": prop.payload["taint"],
                            "review_link": format!("/w/{}?changeset={}", prop.workbook, prop.id),
                        }));
                    }
                }
                Ok(json!(out))
            })
            .await?,
        ))
    }
}

// ------------------------------------------------------------- descriptions (people)

pub mod descriptions {
    use axum::extract::{Path, State};
    use axum::{Extension, Json};
    use serde_json::{json, Value};

    use crate::auth::{Cap, Principal};
    use crate::http::ApiResult;
    use crate::state::Shared;

    /// `GET /api/workbooks/{id}/descriptions`
    pub async fn get(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
        let (s, pp, w) = (state.clone(), p.clone(), id.clone());
        crate::http::blocking(move || s.require_workbook(&pp, &w, Cap::View).map(|_| ())).await?;
        let v = super::on_workbook(&state, &id, crate::sched::Class::Interactive, |wb| Ok(json!(wb.descriptions()?))).await?;
        Ok(Json(v))
    }

    /// `PUT /api/workbooks/{id}/descriptions [{table, column?, text}]` (people who edit).
    pub async fn put(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(items): Json<Vec<alephgrid_core::Description>>) -> ApiResult<Json<Value>> {
        let (s, pp, w) = (state.clone(), p.clone(), id.clone());
        crate::http::blocking(move || s.require_workbook(&pp, &w, Cap::Edit).map(|_| ())).await?;
        let actor = p.actor();
        let v = super::on_workbook(&state, &id, crate::sched::Class::Interactive, move |wb| wb.acting_as(&actor, |wb| wb.set_descriptions(&items, "person", &actor))).await?;
        Ok(Json(v))
    }

    /// `POST /api/workbooks/{id}/descriptions/dbt` with a dbt `manifest.json` body.
    pub async fn dbt(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(manifest): Json<Value>) -> ApiResult<Json<Value>> {
        let (s, pp, w) = (state.clone(), p.clone(), id.clone());
        crate::http::blocking(move || s.require_workbook(&pp, &w, Cap::Edit).map(|_| ())).await?;
        let actor = p.actor();
        let n = super::on_workbook(&state, &id, crate::sched::Class::Bulk, move |wb| wb.acting_as(&actor, |wb| wb.import_dbt_manifest(&manifest, &actor))).await?;
        Ok(Json(json!({ "imported": n })))
    }
}

// ------------------------------------------------------------------ regions (E8)

pub mod regions {
    use axum::extract::{Path, State};
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::{Extension, Json};
    use serde::Deserialize;
    use serde_json::{json, Value};

    use crate::auth::{Cap, Principal};
    use crate::http::ApiResult;
    use crate::state::Shared;

    async fn allowed(state: &Shared, p: &Principal, id: &str, cap: Cap) -> ApiResult<()> {
        let (s, pp, w) = (state.clone(), p.clone(), id.to_string());
        crate::http::blocking(move || s.require_workbook(&pp, &w, cap).map(|_| ())).await
    }

    /// `GET /api/workbooks/{id}/regions`
    pub async fn list(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
        allowed(&state, &p, &id, Cap::View).await?;
        Ok(Json(super::on_workbook(&state, &id, crate::sched::Class::Interactive, |wb| Ok(json!(wb.regions(None)?))).await?))
    }

    #[derive(Deserialize)]
    pub struct AddBody {
        sheet: u32,
        row: u32,
        column: u32,
        relation: alephgrid_core::RegionRelation,
        #[serde(default)]
        view: Value,
    }

    /// `POST /api/workbooks/{id}/regions` (editors)
    pub async fn add(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<AddBody>) -> ApiResult<Json<Value>> {
        allowed(&state, &p, &id, Cap::Edit).await?;
        let actor = p.actor();
        let r = super::on_workbook(&state, &id, crate::sched::Class::Interactive, move |wb| wb.acting_as(&actor, |wb| wb.add_region(b.sheet, b.row, b.column, b.relation, b.view))).await?;
        if let Ok(h) = state.get(&id) {
            let _ = h.events.send(crate::ws::Event::Resync { revision: None });
        }
        Ok(Json(json!(r)))
    }

    #[derive(Deserialize)]
    pub struct UpdateBody {
        #[serde(default)]
        row: Option<u32>,
        #[serde(default)]
        column: Option<u32>,
        #[serde(default)]
        view: Option<Value>,
        #[serde(default)]
        overlay: Option<Value>,
    }

    /// `PATCH /api/workbooks/{id}/regions/{region}` (editors)
    pub async fn update(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, region)): Path<(String, String)>, Json(b): Json<UpdateBody>) -> ApiResult<impl IntoResponse> {
        allowed(&state, &p, &id, Cap::Edit).await?;
        let actor = p.actor();
        let ok = super::on_workbook(&state, &id, crate::sched::Class::Interactive, move |wb| wb.acting_as(&actor, |wb| wb.update_region(&region, b.row, b.column, b.view, b.overlay))).await?;
        if !ok {
            return Err(crate::auth::not_found("region not found").into());
        }
        Ok(StatusCode::NO_CONTENT)
    }

    #[derive(Deserialize)]
    pub struct PageQuery {
        #[serde(default)]
        offset: u64,
        #[serde(default)]
        limit: Option<u64>,
    }

    /// A page of a Parquet handle of `space`, read by a locked-down in-memory engine.
    fn handle_page(state: &Shared, space: &str, handle: &str, offset: u64, limit: u64) -> anyhow::Result<alephgrid_core::RegionPage> {
        let h = crate::governance::lake::handle(&state.config.data_dir, handle)?;
        if h.space_id != space {
            anyhow::bail!(crate::auth::not_found("no such handle"));
        }
        let file = crate::governance::lake::handles_dir(&state.config.data_dir).join(format!("{handle}.parquet"));
        let conn = duckdb::Connection::open_in_memory()?;
        let dir = file.parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default();
        conn.execute_batch(&format!(
            "SET allowed_directories = [{}]; SET enable_external_access = false; SET autoinstall_known_extensions = false; SET autoload_known_extensions = false;",
            alephgrid_core::sql::lit(&dir)
        ))?;
        let (columns, rows, total) = alephgrid_core::regions::page_of(&conn, &format!("SELECT * FROM read_parquet({})", alephgrid_core::sql::lit(&file.to_string_lossy())), "", offset, limit.min(1000))?;
        Ok(alephgrid_core::RegionPage { columns, rows, total, editable: false })
    }

    /// `GET /api/workbooks/{id}/regions/{region}/rows?offset&limit`: what the grid draws.
    /// Tables page from the workbook; handles and refreshed lake regions from their Parquet.
    pub async fn rows(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, region)): Path<(String, String)>, axum::extract::Query(q): axum::extract::Query<PageQuery>) -> ApiResult<Json<Value>> {
        let (s, pp, w) = (state.clone(), p.clone(), id.clone());
        let (space, role) = crate::http::blocking(move || s.require_workbook(&pp, &w, Cap::View)).await?;
        let limit = q.limit.unwrap_or(200);
        let rid = region.clone();
        let found = super::on_workbook(&state, &id, crate::sched::Class::Interactive, move |wb| Ok(wb.regions(None)?.into_iter().find(|r| r.id == rid))).await?;
        let Some(r) = found else { return Err(crate::auth::not_found("region not found").into()) };
        let page = match &r.relation {
            alephgrid_core::RegionRelation::Table { .. } => {
                let rid = region.clone();
                let mut page = super::on_workbook(&state, &id, crate::sched::Class::Interactive, move |wb| wb.region_page(&rid, q.offset, limit)).await?.ok_or_else(|| crate::auth::not_found("region not found"))?;
                page.editable = role >= crate::auth::SpaceRole::Editor && p.is_person();
                page
            }
            alephgrid_core::RegionRelation::Handle { handle } => {
                let (s, sp, h) = (state.clone(), space.id.clone(), handle.clone());
                crate::http::blocking(move || handle_page(&s, &sp, &h, q.offset, limit)).await?
            }
            alephgrid_core::RegionRelation::Lake { .. } => {
                let Some(h) = r.overlay.get("handle").and_then(Value::as_str).map(str::to_string) else {
                    return Err(crate::auth::conflict("this lake region has not been read yet; refresh it").into());
                };
                let (s, sp) = (state.clone(), space.id.clone());
                crate::http::blocking(move || handle_page(&s, &sp, &h, q.offset, limit)).await?
            }
        };
        Ok(Json(json!(page)))
    }

    /// `POST /api/workbooks/{id}/regions/{region}/refresh` (editors): read a lake region at its
    /// pinned snapshot into a handle (with a receipt) and remember the handle.
    pub async fn refresh(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, region)): Path<(String, String)>) -> ApiResult<Json<Value>> {
        let (s, pp, w) = (state.clone(), p.clone(), id.clone());
        let (space, _) = crate::http::blocking(move || s.require_workbook(&pp, &w, Cap::Edit)).await?;
        let rid = region.clone();
        let found = super::on_workbook(&state, &id, crate::sched::Class::Interactive, move |wb| Ok(wb.regions(None)?.into_iter().find(|r| r.id == rid))).await?;
        let Some(r) = found else { return Err(crate::auth::not_found("region not found").into()) };
        let alephgrid_core::RegionRelation::Lake { connection, source, snapshot } = r.relation.clone() else {
            return Err(crate::auth::bad_request("only lake regions are refreshed").into());
        };
        let (s, c) = (state.clone(), connection.clone());
        let conn = crate::http::blocking(move || crate::governance::lake::get(&s.auth.store, &c)).await?;
        let conn = conn.filter(|c| c.space_id == space.id).ok_or_else(|| crate::auth::not_found("connection not found"))?;
        let subject = crate::governance::broker::subject_of(&p, None);
        let pin = if snapshot.is_empty() { None } else { Some(snapshot) };
        let (h, _) = crate::governance::lake::query(&state, &conn, Some(source), None, pin, &p.actor(), subject).await.map_err(crate::http::ApiError::from)?;
        let mut overlay = if r.overlay.is_object() { r.overlay.clone() } else { json!({}) };
        overlay["handle"] = json!(h.id);
        let actor = p.actor();
        let rid = region.clone();
        super::on_workbook(&state, &id, crate::sched::Class::Interactive, move |wb| wb.acting_as(&actor, |wb| wb.update_region(&rid, None, None, None, Some(overlay)))).await?;
        if let Ok(hd) = state.get(&id) {
            let _ = hd.events.send(crate::ws::Event::Resync { revision: None });
        }
        Ok(Json(json!({ "handle": h.id, "rows": h.rows, "source_ref": h.source_ref })))
    }

    /// `DELETE /api/workbooks/{id}/regions/{region}` (editors)
    pub async fn remove(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, region)): Path<(String, String)>) -> ApiResult<impl IntoResponse> {
        allowed(&state, &p, &id, Cap::Edit).await?;
        let actor = p.actor();
        let ok = super::on_workbook(&state, &id, crate::sched::Class::Interactive, move |wb| wb.acting_as(&actor, |wb| wb.remove_region(&region))).await?;
        if !ok {
            return Err(crate::auth::not_found("region not found").into());
        }
        Ok(StatusCode::NO_CONTENT)
    }
}
