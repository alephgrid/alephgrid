//! Key figures on the server (docs/MCP.md): pinning them, what each
//! changeset moves (computed in the preview, `alephgrid_core::figures`), "explain the move"
//! and the "AI-off view".
//!
//! * Pinning a figure needs `decide` (exposure budgets and reviewers rely on it), a person and
//!   a recent sign-in; it is audited, recorded in the workbook's history and leaves a receipt.
//! * **Explain the move**: a figure's change since a time, split by writer. Every change of
//!   the period that the undo store still keeps is grouped by who made it (an agent connection,
//!   a person, an import or refresh); each group is taken back in a scratch transaction that
//!   always rolls back, and the figure recomputed there. A writer's share is the figure now
//!   minus the figure without its changes (leave one out); what the shares do not add up to
//!   (changes that interact, changes that cannot be taken back) is "not split".
//! * **AI-off view**: every figure recomputed with all the changes agents' changesets applied
//!   in the period taken back, then without each agent's, then without each changeset's
//!   (the newest [`MAX_CHANGESETS`]). Nothing is ever written.
//!
//! Costs: one scratch transaction per group, each figure stopped after
//! [`alephgrid_core::figures::FIGURE_TIME`], the whole view after
//! [`alephgrid_core::figures::SCRATCH_TIME`] (groups left are marked as not computed). Only
//! the last [`alephgrid_core::undo::UNDO_KEEP`] changes can be taken back; older or
//! larger changes are named, not guessed.

use std::collections::BTreeMap;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::{Cap, Principal, Space};
use crate::http::ApiResult;
use crate::ops::{Mode, Risk};
use crate::sched::Class;
use crate::state::{ReadFor, Shared};
use alephgrid_core::figures::{FIGURE_TIME, MAX_FIGURES, SCRATCH_TIME};
use alephgrid_core::{FigureSource, GroupValues, KeyFigure, PeriodChange, RevertGroup};

use super::changesets::on_workbook;

/// Changesets the AI-off view takes back one by one (the newest).
pub const MAX_CHANGESETS: usize = 20;
/// Writers "explain the move" splits by; the rest are one group.
pub const MAX_WRITERS: usize = 8;
/// History entries a view reads.
const MAX_HISTORY: usize = 1_000;

async fn allowed(state: &Shared, p: &Principal, id: &str, cap: Cap) -> ApiResult<Space> {
    let (s, pp, w) = (state.clone(), p.clone(), id.to_string());
    crate::http::blocking(move || {
        let (space, _) = s.require_workbook(&pp, &w, cap)?;
        if cap != Cap::View {
            crate::ops::authorize_risk(&pp, Risk::Write, Mode::Commit)?;
        }
        if cap == Cap::Decide {
            s.auth.require_recent_auth(&pp, "pin or unpin a key figure")?;
        }
        Ok(space)
    })
    .await
}

fn people_only(p: &Principal, what: &str) -> ApiResult<()> {
    if p.is_person() {
        Ok(())
    } else {
        Err(crate::auth::forbidden(format!("{what}: only a signed-in person can")).into())
    }
}

#[derive(Deserialize)]
pub struct FigureBody {
    name: String,
    source: FigureSource,
    #[serde(default)]
    query: String,
    #[serde(default)]
    cell: String,
    #[serde(default)]
    unit: String,
    #[serde(default)]
    note: String,
}

/// `GET /api/workbooks/{id}/figures`: the pinned figures with their values now.
pub async fn list(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    allowed(&state, &p, &id, Cap::View).await?;
    let (s, w) = (state.clone(), id.clone());
    let v = crate::http::blocking(move || {
        // Each figure has its own limit, and one that is too slow says so beside the others.
        let of = ReadFor::person(&s).medium().and(FIGURE_TIME * MAX_FIGURES as u32);
        s.get(&w)?.read_blocking(of, |r| {
            let figures = r.key_figures()?;
            let values = r.figure_values()?;
            Ok(json!(figures.iter().map(|f| {
                let mut v = json!(f);
                if let Some(now) = values.iter().find(|x| x.figure == f.id) {
                    v["value"] = json!(now.value);
                    v["error"] = json!(now.error);
                }
                v
            }).collect::<Vec<_>>()))
        })
    })
    .await?;
    Ok(Json(json!({ "figures": v })))
}

fn receipt_body(action: &str, f: &KeyFigure) -> Value {
    json!({ "action": action, "figure": f.id, "name": f.name, "source": f.source, "query": f.query, "cell": f.cell, "unit": f.unit })
}

/// `POST /api/workbooks/{id}/figures {name, source, query|cell, unit, note}` (people who decide).
pub async fn add(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<FigureBody>) -> ApiResult<Json<Value>> {
    people_only(&p, "pin a key figure")?;
    let space = allowed(&state, &p, &id, Cap::Decide).await?;
    let actor = p.actor();
    let f = on_workbook(&state, &id, Class::Interactive, move |wb| wb.acting_as(&actor.clone(), |wb| wb.save_key_figure(None, &b.name, b.source, &b.query, &b.cell, &b.unit, &b.note, &actor))).await?;
    finish(&state, &p, &space, &id, "key_figure_pinned", f).await
}

/// `PUT /api/workbooks/{id}/figures/{figure}` (people who decide).
pub async fn update(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, figure)): Path<(String, String)>, Json(b): Json<FigureBody>) -> ApiResult<Json<Value>> {
    people_only(&p, "change a key figure")?;
    let space = allowed(&state, &p, &id, Cap::Decide).await?;
    let actor = p.actor();
    let f = on_workbook(&state, &id, Class::Interactive, move |wb| {
        if !wb.key_figures()?.iter().any(|f| f.id == figure) {
            anyhow::bail!(crate::auth::not_found("key figure not found"));
        }
        wb.acting_as(&actor.clone(), |wb| wb.save_key_figure(Some(&figure), &b.name, b.source, &b.query, &b.cell, &b.unit, &b.note, &actor))
    })
    .await?;
    finish(&state, &p, &space, &id, "key_figure_changed", f).await
}

async fn finish(state: &Shared, p: &Principal, space: &Space, id: &str, action: &str, f: KeyFigure) -> ApiResult<Json<Value>> {
    let body = receipt_body(action, &f);
    state.auth.record(p, action, space, id, body.clone());
    let mut v = json!(f);
    if let Some(r) = state.auth.receipt("decision", Some(&space.id), Some(id), &p.actor(), body) {
        v["receipt"] = json!({ "seq": r.seq, "hash": r.hash, "kid": r.kid });
    }
    Ok(Json(v))
}

/// `DELETE /api/workbooks/{id}/figures/{figure}` (people who decide).
pub async fn remove(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, figure)): Path<(String, String)>) -> ApiResult<impl IntoResponse> {
    people_only(&p, "unpin a key figure")?;
    let space = allowed(&state, &p, &id, Cap::Decide).await?;
    let actor = p.actor();
    let f2 = figure.clone();
    let removed = on_workbook(&state, &id, Class::Interactive, move |wb| wb.acting_as(&actor, |wb| wb.delete_key_figure(&f2))).await?;
    if !removed {
        return Err(crate::auth::not_found("key figure not found").into());
    }
    let body = json!({ "action": "key_figure_unpinned", "figure": figure });
    state.auth.record(&p, "key_figure_unpinned", &space, &id, body.clone());
    state.auth.receipt("decision", Some(&space.id), Some(&id), &p.actor(), body);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct SinceQuery {
    /// Start of the period (ms since the epoch); default seven days ago.
    #[serde(default)]
    since: Option<u64>,
}

/// Who made a change: `(key, kind, raw id)`.
fn writer_of(c: &PeriodChange) -> (String, &'static str, String) {
    if let Some(p) = c.proposer.as_deref().filter(|p| p.starts_with("agent:") && c.changeset.is_some()) {
        return (p.to_string(), "agent", p.to_string());
    }
    let op = c.op.as_str();
    if op.contains("import") || op.contains("refresh") || op.contains("materializ") || op.contains("lake") {
        return ("sync".into(), "sync", "sync".into());
    }
    let actor = c.actor.clone().unwrap_or_else(|| "unknown".into());
    (actor.clone(), "person", actor)
}

/// A readable name for a writer key (`agent:<id>`, `user:<id>`, `local`, `sync`).
fn writer_name(state: &Shared, key: &str) -> String {
    if let Some(c) = key.strip_prefix("agent:") {
        return state.auth.store.agent(c).ok().flatten().map(|(c, _)| c.name).unwrap_or_else(|| format!("agent {c}"));
    }
    if let Some(u) = key.strip_prefix("user:") {
        return state.auth.store.user(u).ok().flatten().map(|u| u.name).unwrap_or_else(|| u.to_string());
    }
    match key {
        "sync" => "Imports and refreshes".into(),
        "local" => "You".into(),
        "others" => "Other writers".into(),
        k if k.starts_with("policy:") => "Automatic approval rule".into(),
        k => k.to_string(),
    }
}

fn value_of(g: &GroupValues, figure: &str) -> Option<f64> {
    g.values.iter().find(|v| v.figure == figure).and_then(|v| v.value)
}

/// `GET /api/workbooks/{id}/figures/{figure}/explain?since=ms`: the figure's move since then,
/// split by writer (people who can view the workbook).
pub async fn explain(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, figure)): Path<(String, String)>, Query(q): Query<SinceQuery>) -> ApiResult<Json<Value>> {
    people_only(&p, "explain a key figure's move")?;
    allowed(&state, &p, &id, Cap::View).await?;
    let since = q.since.unwrap_or_else(|| crate::auth::now_ms().saturating_sub(7 * 86_400_000));
    let fig = figure.clone();
    let (f, changes, results) = on_workbook(&state, &id, Class::Bulk, move |wb| {
        let f = wb.key_figures()?.into_iter().find(|f| f.id == fig).ok_or_else(|| crate::auth::not_found("key figure not found"))?;
        let changes: Vec<PeriodChange> = wb.changes_since(since, MAX_HISTORY)?.into_iter().filter(|c| !c.cancelled).collect();
        // Writers by how many changes they made; past MAX_WRITERS, one group.
        let mut by: BTreeMap<String, Vec<u64>> = BTreeMap::new();
        for c in changes.iter().filter(|c| c.reversible) {
            by.entry(writer_of(c).0).or_default().push(c.revision);
        }
        let mut writers: Vec<(String, Vec<u64>)> = by.into_iter().collect();
        writers.sort_by_key(|(_, r)| std::cmp::Reverse(r.len()));
        if writers.len() > MAX_WRITERS {
            let rest: Vec<u64> = writers.drain(MAX_WRITERS - 1..).flat_map(|(_, r)| r).collect();
            writers.push(("others".into(), rest));
        }
        let all: Vec<u64> = changes.iter().filter(|c| c.reversible).map(|c| c.revision).collect();
        let mut groups = vec![RevertGroup { label: "now".into(), revisions: vec![] }, RevertGroup { label: "all".into(), revisions: all }];
        for (w, mut revs) in writers {
            revs.sort_unstable_by(|a, b| b.cmp(a));
            groups.push(RevertGroup { label: w, revisions: revs });
        }
        let results = wb.figures_without(std::slice::from_ref(&f), &groups, SCRATCH_TIME)?;
        Ok((f, changes, results))
    })
    .await?;
    let s = state.clone();
    let v = crate::http::blocking(move || {
        let now = results.first().and_then(|g| value_of(g, &f.id));
        let start = results.get(1).filter(|g| g.skipped.is_none() && g.refused.is_empty()).and_then(|g| value_of(g, &f.id));
        let total = match (now, start) {
            (Some(a), Some(b)) => Some(a - b),
            _ => None,
        };
        let mut buckets = Vec::new();
        let mut split = 0.0;
        for g in results.iter().skip(2) {
            let without = value_of(g, &f.id);
            let share = match (now, without) {
                (Some(a), Some(b)) => Some(a - b),
                _ => None,
            };
            split += share.unwrap_or(0.0);
            let kind = if g.label.starts_with("agent:") { "agent" } else if g.label == "sync" { "sync" } else if g.label == "others" { "others" } else { "person" };
            let items: Vec<Value> = changes
                .iter()
                .filter(|c| c.reversible && (writer_of(c).0 == g.label || (g.label == "others" && g.reverted.contains(&c.revision))))
                .map(|c| json!({ "revision": c.revision, "op": c.op, "at_ms": c.at_ms, "table": c.table, "changeset": c.changeset, "title": c.title, "state": c.changeset_state }))
                .collect();
            buckets.push(json!({ "writer": g.label, "kind": kind, "name": writer_name(&s, &g.label), "share": share, "changes": items,
                "refused": g.refused, "skipped": g.skipped }));
        }
        let fixed: Vec<Value> = changes
            .iter()
            .filter(|c| !c.reversible)
            .take(50)
            .map(|c| json!({ "revision": c.revision, "op": c.op, "at_ms": c.at_ms, "writer": writer_name(&s, &writer_of(c).0), "changeset": c.changeset }))
            .collect();
        let not_split = total.map(|t| t - split);
        let mut notes = vec![format!("Only the last {} changes keep the copies needed to take them back; older and larger changes, sheet edits and schema changes are counted in \"not split\".", alephgrid_core::undo::UNDO_KEEP)];
        if start.is_none() {
            notes.push("The figure at the start of the period could not be computed: some changes could not be taken back together (see each writer).".into());
        }
        Ok(json!({ "figure": f, "since_ms": since, "now": now, "start": start, "move": total, "buckets": buckets, "not_split": not_split,
            "not_reversible": fixed, "not_reversible_count": changes.iter().filter(|c| !c.reversible).count(), "notes": notes }))
    })
    .await?;
    Ok(Json(v))
}

/// `GET /api/workbooks/{id}/figures/ai-off?since=ms`: every figure recomputed with the changes
/// agents' changesets applied since then taken back (people who can view the workbook).
pub async fn ai_off(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Query(q): Query<SinceQuery>) -> ApiResult<Json<Value>> {
    people_only(&p, "see the AI-off view")?;
    allowed(&state, &p, &id, Cap::View).await?;
    let since = q.since.unwrap_or_else(|| crate::auth::now_ms().saturating_sub(30 * 86_400_000));
    let (figures, agent_changes, results) = on_workbook(&state, &id, Class::Bulk, move |wb| {
        let figures = wb.key_figures()?;
        let agent_changes: Vec<PeriodChange> = wb
            .changes_since(since, MAX_HISTORY)?
            .into_iter()
            .filter(|c| !c.cancelled && c.changeset.is_some() && c.changeset_state.as_deref() == Some("applied") && c.proposer.as_deref().is_some_and(|p| p.starts_with("agent:")))
            .collect();
        if figures.is_empty() {
            return Ok((figures, agent_changes, Vec::new()));
        }
        let reversible: Vec<&PeriodChange> = agent_changes.iter().filter(|c| c.reversible).collect();
        let mut groups = vec![
            RevertGroup { label: "now".into(), revisions: vec![] },
            RevertGroup { label: "all".into(), revisions: reversible.iter().map(|c| c.revision).collect() },
        ];
        let mut agents: BTreeMap<String, Vec<u64>> = BTreeMap::new();
        for c in &reversible {
            agents.entry(c.proposer.clone().unwrap_or_default()).or_default().push(c.revision);
        }
        for (a, revs) in agents {
            groups.push(RevertGroup { label: a, revisions: revs });
        }
        for c in reversible.iter().take(MAX_CHANGESETS) {
            groups.push(RevertGroup { label: format!("changeset:{}", c.changeset.clone().unwrap_or_default()), revisions: vec![c.revision] });
        }
        let results = wb.figures_without(&figures, &groups, SCRATCH_TIME)?;
        Ok((figures, agent_changes, results))
    })
    .await?;
    let s = state.clone();
    let v = crate::http::blocking(move || {
        let now = results.first();
        let all = results.get(1);
        let diff = |g: Option<&GroupValues>, f: &KeyFigure| -> Option<f64> { Some(now.and_then(|n| value_of(n, &f.id))? - g.and_then(|g| value_of(g, &f.id))?) };
        let figs: Vec<Value> = figures
            .iter()
            .map(|f| {
                let reported = now.and_then(|n| value_of(n, &f.id));
                let without = all.and_then(|g| value_of(g, &f.id));
                let error = now.and_then(|n| n.values.iter().find(|v| v.figure == f.id)).and_then(|v| v.error.clone())
                    .or_else(|| all.and_then(|g| g.values.iter().find(|v| v.figure == f.id)).and_then(|v| v.error.clone()));
                json!({ "figure": f.id, "name": f.name, "unit": f.unit, "reported": reported, "without_agents": without, "difference": diff(all, f), "error": error })
            })
            .collect();
        let mut by_agent = Vec::new();
        let mut by_changeset = Vec::new();
        for g in results.iter().skip(2) {
            let values: Vec<Value> = figures.iter().map(|f| json!({ "figure": f.id, "difference": diff(Some(g), f) })).collect();
            if let Some(cs) = g.label.strip_prefix("changeset:") {
                let c = agent_changes.iter().find(|c| c.changeset.as_deref() == Some(cs));
                by_changeset.push(json!({ "changeset": cs, "title": c.and_then(|c| c.title.clone()), "agent": c.and_then(|c| c.proposer.clone()).map(|p| writer_name(&s, &p)),
                    "revision": c.map(|c| c.revision), "at_ms": c.map(|c| c.at_ms), "values": values, "refused": g.refused, "skipped": g.skipped }));
            } else {
                by_agent.push(json!({ "connection": g.label.trim_start_matches("agent:"), "name": writer_name(&s, &g.label), "changesets": g.reverted.len() + g.refused.len(),
                    "values": values, "refused": g.refused, "skipped": g.skipped }));
            }
        }
        let fixed: Vec<Value> = agent_changes.iter().filter(|c| !c.reversible).map(|c| json!({ "changeset": c.changeset, "title": c.title, "revision": c.revision, "at_ms": c.at_ms })).collect();
        let mut notes = vec![format!(
            "Computed in transactions that always roll back: nothing was written. Only the last {} changes can be taken back; agent changes older or larger than that are listed as not taken back.",
            alephgrid_core::undo::UNDO_KEEP
        )];
        if all.is_some_and(|g| !g.refused.is_empty()) {
            notes.push("Some agent changes could not be taken back together, because later work changed the same rows; the figures without agents leave them in.".into());
        }
        Ok(json!({ "since_ms": since, "figures": figs, "by_agent": by_agent, "by_changeset": by_changeset, "not_taken_back": fixed,
            "agent_changesets": agent_changes.len(), "refused": all.map(|g| json!(g.refused)).unwrap_or(json!([])), "notes": notes }))
    })
    .await?;
    Ok(Json(v))
}
