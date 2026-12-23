//! Sampled sign-off on the server (docs/GOVERNED_SCALE_PLAN.md G1).
//!
//! A `require` rule may carry a [`SampleRule`]: a tolerable error rate and a confidence. When
//! a changeset routed to it touches at least the rule's row count, the person approving it
//! first checks a random sample of its rows, row by row, as correct or wrong.
//!
//! * The seed is made only after the proposal is recorded, so its effect digest is fixed; the
//!   agent cannot know it when it proposes. The server commits to `sha256(seed)` in a `sample`
//!   receipt (with the digest and the plan) before it draws anything.
//! * The sample is drawn by the engine (`alephgrid_core::sampling`): stratified, over the rows
//!   the change touches, keyed by `sha256(seed:kind:_rf_id)`.
//! * Agents never see the seed, the sampled rows or the marks before a decision; tokens see
//!   only how many rows there are. People who can view the workbook see the rows; people who
//!   decide mark them. The person the agent acts for does not mark.
//! * The decision follows the marks (`alephgrid_core::sampling::evaluate`): approval needs
//!   `accept`, or `full_review` with the approver confirming they checked every row; `reject`
//!   refuses approval. The decision receipt reveals the seed and holds the plan, the sampled
//!   row ids, every mark and the math, so an auditor can draw the same rows again.
//!
//! The record lives in the control database (`changeset_samples`), next to the approvals it
//! gates. It costs one extra preview of the change when it is drawn, and nothing per row
//! afterwards.
//!
//! Monetary-unit sampling (`method: amount`) draws rows in proportion to an amount column and
//! bounds the misstated share of the amount. Sequential sampling (`stages` above 1): when the
//! marks leave the result open, a person draws more rows ([`expand`]) with the same seed, so
//! the earlier rows and their marks stay; each look is evaluated at a stricter confidence.

use std::collections::BTreeMap;

use anyhow::{anyhow, bail, Result};
use duckdb::{params, OptionalExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::auth::Store;
use crate::state::Shared;
use alephgrid_core::sampling::{SampleDecision, SampleDraw, SampleEvaluation, SamplePlan};
use alephgrid_core::Changeset;

use super::policy::{Facts, PolicyRule, Route, RuleAction, SampleRule};

/// One person's mark on a sampled row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Mark {
    /// `correct` or `wrong`.
    pub verdict: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub by: String,
    pub at_ms: u64,
}

/// A drawn sample as stored.
#[derive(Debug, Clone)]
pub struct Record {
    pub workbook: String,
    pub changeset: String,
    /// The effect digest it was drawn for.
    pub digest: String,
    pub seed: String,
    pub commitment: String,
    pub commit_seq: Option<u64>,
    /// The rule that asked for it: `{id, name, digest}`.
    pub rule: Value,
    pub terms: SampleRule,
    pub planned: u64,
    pub draw: SampleDraw,
    /// By `kind:id`.
    pub marks: BTreeMap<String, Mark>,
    pub created_at: u64,
}

pub fn key(kind: &str, id: i64) -> String {
    format!("{kind}:{id}")
}

/// The sampling terms when `cs`, routed by `route`, must be sampled before approval.
pub fn required(route: &Route, cs: &Changeset) -> Option<SampleRule> {
    let rule = route.rule.as_ref()?;
    if rule.action != RuleAction::Require {
        return None;
    }
    let terms = rule.sample.clone()?;
    let f = Facts::of(cs);
    if f.tables.is_empty() || f.kinds.contains("descriptions") {
        return None;
    }
    let rows: u64 = cs.effect.tables.iter().filter(|t| !t.table.starts_with("_rf_")).map(|t| t.inserted + t.updated + t.deleted).sum();
    (rows >= terms.min_rows()).then_some(terms)
}

fn sha256_hex(s: &str) -> String {
    alephgrid_auth::hex(&Sha256::digest(s.as_bytes()))
}

#[allow(clippy::type_complexity)]
fn row(r: &duckdb::Row) -> duckdb::Result<(String, String, String, String, String, Option<i64>, String, String, i64, String, String, i64)> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?))
}

const COLS: &str = "workbook, changeset, digest, seed, commitment, commit_seq, rule, terms, planned, draw, marks, created_at";

/// The sample of a changeset, if one was drawn.
pub fn load(store: &Store, workbook: &str, changeset: &str) -> Result<Option<Record>> {
    let found = store.txn(|c| Ok(c.query_row(&format!("SELECT {COLS} FROM changeset_samples WHERE workbook = ? AND changeset = ? ORDER BY created_at DESC LIMIT 1"), params![workbook, changeset], row).optional()?))?;
    let Some((workbook, changeset, digest, seed, commitment, commit_seq, rule, terms, planned, draw, marks, created_at)) = found else { return Ok(None) };
    Ok(Some(Record {
        workbook,
        changeset,
        digest,
        seed,
        commitment,
        commit_seq: commit_seq.map(|v| v as u64),
        rule: serde_json::from_str(&rule)?,
        terms: serde_json::from_str(&terms)?,
        planned: planned as u64,
        draw: serde_json::from_str(&draw)?,
        marks: serde_json::from_str(&marks)?,
        created_at: created_at as u64,
    }))
}

/// Store `r` unless a sample for the same changeset and digest is already there (two drawers
/// at once: the first one kept wins). Returns the one kept.
fn save(store: &Store, r: &Record) -> Result<Record> {
    store.txn(|c| {
        let there: i64 = c.query_row("SELECT count(*) FROM changeset_samples WHERE workbook = ? AND changeset = ? AND digest = ?", params![r.workbook, r.changeset, r.digest], |x| x.get(0))?;
        if there == 0 {
            c.execute(
                &format!("INSERT INTO changeset_samples ({COLS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"),
                params![
                    r.workbook,
                    r.changeset,
                    r.digest,
                    r.seed,
                    r.commitment,
                    r.commit_seq.map(|v| v as i64),
                    r.rule.to_string(),
                    serde_json::to_string(&r.terms)?,
                    r.planned as i64,
                    serde_json::to_string(&r.draw)?,
                    serde_json::to_string(&r.marks)?,
                    r.created_at as i64
                ],
            )?;
        }
        Ok(())
    })?;
    load(store, &r.workbook, &r.changeset)?.ok_or_else(|| anyhow!("the sample vanished"))
}

/// The sample of `cs` for its current digest, drawn now if there is none: seed, commitment
/// receipt, then the draw.
pub async fn ensure(state: &Shared, space: &str, workbook: &str, cs: &Changeset, rule: &PolicyRule, terms: &SampleRule) -> Result<Record> {
    {
        let (s, w, c) = (state.clone(), workbook.to_string(), cs.id.clone());
        if let Some(r) = tokio::task::spawn_blocking(move || load(&s.auth.store, &w, &c)).await?? {
            if r.digest == cs.effect.digest {
                return Ok(r);
            }
        }
    }
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| anyhow!("random source: {e}"))?;
    let seed = alephgrid_auth::hex(&b);
    let commitment = sha256_hex(&seed);
    let planned = terms.planned();
    let rule_ref = json!({ "id": rule.id, "name": rule.name, "digest": rule.digest() });
    // Commit first: the receipt names the fixed effect digest and the seed's hash.
    let committed = state.auth.receipt(
        "sample",
        Some(space),
        Some(workbook),
        "server",
        json!({ "action": "sample_committed", "changeset": cs.id, "digest": cs.effect.digest, "commitment": commitment, "rule": rule_ref,
                "plan": { "tolerable_rate": terms.tolerable_rate, "confidence": terms.confidence, "planned": planned, "min_rows": terms.min_rows(),
                          "strata_column": terms.strata_column, "bands": terms.bands(), "method": if terms.by_amount() { "amount" } else { "rows" },
                          "amount_column": terms.amount_column, "stages": terms.stages() },
                "replay": "the decision receipt reveals the seed; sha256(seed) equals commitment, and the seed draws the same rows" }),
    );
    let plan = SamplePlan {
        size: planned,
        seed: seed.clone(),
        strata_column: terms.strata_column.clone(),
        bands: terms.bands(),
        amount_column: if terms.by_amount() { terms.amount_column.clone() } else { None },
        certain_above: None,
    };
    let id = cs.id.clone();
    let draw = super::changesets::on_workbook(state, workbook, crate::sched::Class::Bulk, move |wb| wb.draw_sample(&id, &plan)).await?;
    let rec = Record {
        workbook: workbook.to_string(),
        changeset: cs.id.clone(),
        digest: cs.effect.digest.clone(),
        seed,
        commitment,
        commit_seq: committed.map(|r| r.seq),
        rule: rule_ref,
        terms: terms.clone(),
        planned,
        draw,
        marks: BTreeMap::new(),
        created_at: crate::auth::now_ms(),
    };
    let s = state.clone();
    tokio::task::spawn_blocking(move || save(&s.auth.store, &rec)).await?
}

/// What the marks say now (at the confidence of the sample's current look).
pub fn evaluation(r: &Record) -> SampleEvaluation {
    let is_wrong = |x: &alephgrid_core::sampling::SampledRow| r.marks.get(&key(&x.kind, x.id)).is_some_and(|m| m.verdict == "wrong");
    let marked = r.draw.rows.iter().filter(|x| r.marks.contains_key(&key(&x.kind, x.id))).count() as u64;
    let confidence = alephgrid_core::sampling::stage_confidence(r.terms.confidence, r.draw.stage);
    if r.draw.method == "amount" {
        let rest: Vec<_> = r.draw.rows.iter().filter(|x| !x.certain).collect();
        let wrong_rest = rest.iter().filter(|x| is_wrong(x)).count() as u64;
        let wrong_certain: f64 = r.draw.rows.iter().filter(|x| x.certain && is_wrong(x)).filter_map(|x| x.amount).sum();
        return alephgrid_core::sampling::evaluate_amount(
            r.draw.population,
            r.planned,
            r.draw.rows.len() as u64,
            marked,
            r.draw.amount_total.unwrap_or(0.0),
            r.draw.certain_total.unwrap_or(0.0),
            rest.len() as u64,
            wrong_rest,
            wrong_certain,
            r.terms.tolerable_rate,
            confidence,
        );
    }
    let wrong = r.draw.rows.iter().filter(|x| is_wrong(x)).count() as u64;
    alephgrid_core::sampling::evaluate(r.draw.population, r.planned, r.draw.rows.len() as u64, marked, wrong, r.terms.tolerable_rate, confidence)
}

/// How many rows the next look would draw, when the result is open and the rule allows
/// another stage (None otherwise).
pub fn expandable(r: &Record) -> Option<u64> {
    let ev = evaluation(r);
    if ev.decision != SampleDecision::FullReview || r.draw.stage >= r.terms.stages() || ev.census {
        return None;
    }
    let next = alephgrid_core::sampling::next_size(ev.wrong, r.terms.tolerable_rate, r.terms.confidence, r.draw.stage + 1, r.draw.method == "amount")?;
    (next > r.planned).then_some(next)
}

/// Draw the next look of a sequential sample: the same seed, more rows (every earlier row
/// stays, with its mark). A `sample` receipt records it.
pub async fn expand(state: &Shared, space: &str, workbook: &str, cs: &Changeset, by: &str) -> Result<Record> {
    let (s, w, c) = (state.clone(), workbook.to_string(), cs.id.clone());
    let r = tokio::task::spawn_blocking(move || load(&s.auth.store, &w, &c)).await??.filter(|r| r.digest == cs.effect.digest).ok_or_else(|| crate::auth::conflict("this change has no sample to expand; draw it first"))?;
    let Some(next) = expandable(&r) else {
        bail!(crate::auth::conflict("this sample cannot grow: its result is not open, or its rule allows no more stages"));
    };
    let plan = SamplePlan {
        size: next,
        seed: r.seed.clone(),
        strata_column: r.terms.strata_column.clone(),
        bands: r.terms.bands(),
        amount_column: if r.terms.by_amount() { r.terms.amount_column.clone() } else { None },
        certain_above: r.draw.certain_above,
    };
    let id = cs.id.clone();
    let mut draw = super::changesets::on_workbook(state, workbook, crate::sched::Class::Bulk, move |wb| wb.draw_sample(&id, &plan)).await?;
    // The same keys extend the sample: every earlier row must still be in it.
    let lost = r.draw.rows.iter().filter(|x| !draw.rows.iter().any(|y| y.kind == x.kind && y.id == x.id)).count();
    if lost > 0 {
        bail!("the expanded sample left out {lost} earlier row(s); nothing was changed");
    }
    draw.stage = r.draw.stage + 1;
    let stage = draw.stage;
    let mut next_rec = r.clone();
    next_rec.planned = next;
    next_rec.draw = draw;
    let (s, rec) = (state.clone(), next_rec.clone());
    tokio::task::spawn_blocking(move || {
        s.auth.store.txn(|c| {
            c.execute(
                "UPDATE changeset_samples SET draw = ?, planned = ? WHERE workbook = ? AND changeset = ? AND digest = ?",
                params![serde_json::to_string(&rec.draw)?, rec.planned as i64, rec.workbook, rec.changeset, rec.digest],
            )?;
            Ok(())
        })
    })
    .await??;
    state.auth.receipt(
        "sample",
        Some(space),
        Some(workbook),
        by,
        json!({ "action": "sample_expanded", "changeset": cs.id, "digest": cs.effect.digest, "commitment": r.commitment, "stage": stage, "planned": next,
                "wrong_so_far": evaluation(&r).wrong, "confidence_this_look": alephgrid_core::sampling::stage_confidence(r.terms.confidence, stage),
                "replay": "the same seed and keys: the earlier rows are a part of this sample" }),
    );
    Ok(next_rec)
}

/// The sample as the review page reads it. `rows`: with the sampled rows and their marks
/// (people); `seed`: with the seed (once decided).
pub fn view(r: &Record, rows: bool, seed: bool) -> Value {
    let ev = evaluation(r);
    let mut v = json!({
        "required": true, "drawn": true, "table": r.draw.table, "planned": r.planned, "terms": r.terms, "population": r.draw.population,
        "sampled": r.draw.rows.len(), "strata": r.draw.strata, "strata_column": r.draw.strata_column, "commitment": r.commitment, "commit_receipt": r.commit_seq,
        "population_digest": r.draw.population_digest, "digest": r.digest, "rule": r.rule, "evaluation": ev,
        "method": r.draw.method, "amount_total": r.draw.amount_total, "certain_above": r.draw.certain_above, "zero_amount_rows": r.draw.zero_amount_rows,
        "stage": r.draw.stage, "stages": r.terms.stages(), "expand_to": expandable(r),
    });
    if rows {
        v["rows"] = json!(r
            .draw
            .rows
            .iter()
            .map(|x| {
                let m = r.marks.get(&key(&x.kind, x.id));
                json!({ "kind": x.kind, "band": x.band, "id": x.id, "before": x.before, "after": x.after, "amount": x.amount, "certain": x.certain,
                        "verdict": m.map(|m| m.verdict.clone()), "reason": m.and_then(|m| m.reason.clone()), "by": m.map(|m| m.by.clone()) })
            })
            .collect::<Vec<_>>());
    }
    if seed {
        v["seed"] = json!(r.seed);
    }
    v
}

/// What a changeset that must be sampled but has no sample yet shows.
pub fn pending_view(terms: &SampleRule) -> Value {
    json!({ "required": true, "drawn": false, "planned": terms.planned(), "terms": terms })
}

/// What agents see: that a sample gates approval, and its size. Never the rows or marks.
pub fn agent_view(planned: u64) -> Value {
    json!({ "required": true, "rows": planned, "note": "A person checks a random sample of this change's rows, drawn after it was proposed, before approving it." })
}

/// The receipt's account of a sample: the seed (revealed), the plan, every sampled row with
/// its mark, and the math.
pub fn receipt_block(r: &Record, full_review: bool) -> Value {
    let ev = evaluation(r);
    json!({
        "seed": r.seed, "commitment": r.commitment, "commit_receipt": r.commit_seq, "rule": r.rule,
        "plan": if r.draw.method == "amount" {
            json!({ "method": "amount", "tolerable_rate": r.terms.tolerable_rate, "confidence": r.terms.confidence, "planned": r.planned, "amount_column": r.terms.amount_column,
                    "certain_above": r.draw.certain_above, "amount_total": r.draw.amount_total, "certain_total": r.draw.certain_total, "zero_amount_rows": r.draw.zero_amount_rows,
                    "key": "-ln(u) / amount with u = (first 8 bytes of sha256(seed ':' kind ':' _rf_id) + 0.5) / 2^64; smallest keys after the certain rows",
                    "stage": r.draw.stage, "confidence_this_look": alephgrid_core::sampling::stage_confidence(r.terms.confidence, r.draw.stage) })
        } else {
            json!({ "method": "rows", "tolerable_rate": r.terms.tolerable_rate, "confidence": r.terms.confidence, "planned": r.planned, "strata_column": r.draw.strata_column, "bands": r.terms.bands(),
                    "key": "sha256(seed ':' kind ':' _rf_id); smallest keys per stratum", "allocation": "min(N_h, ceil(n * N_h / N))",
                    "stage": r.draw.stage, "confidence_this_look": alephgrid_core::sampling::stage_confidence(r.terms.confidence, r.draw.stage) })
        },
        "table": r.draw.table, "population": r.draw.population, "population_digest": r.draw.population_digest, "strata": r.draw.strata,
        "rows": r.draw.rows.iter().map(|x| {
            let m = r.marks.get(&key(&x.kind, x.id));
            json!({ "kind": x.kind, "id": x.id, "band": x.band, "verdict": m.map(|m| m.verdict.clone()), "reason": m.and_then(|m| m.reason.clone()), "by": m.map(|m| m.by.clone()) })
        }).collect::<Vec<_>>(),
        "evaluation": ev, "full_review_confirmed": full_review && ev.decision == SampleDecision::FullReview,
    })
}

/// Before an approval: the sample must be drawn for the current digest, every row marked, and
/// the result `accept`, or `full_review` with `full_review` confirmed. Returns the receipt's
/// account of it.
pub fn gate(r: Option<&Record>, digest: &str, full_review: bool) -> Result<Value> {
    let Some(r) = r.filter(|r| r.digest == digest) else {
        bail!(crate::auth::conflict("this change is approved after a sampled check: draw the sample on its review page and mark every sampled row first"));
    };
    let ev = evaluation(r);
    match ev.decision {
        SampleDecision::Incomplete => bail!(crate::auth::conflict(format!("mark every sampled row before approving ({} of {} are marked)", ev.marked, ev.sampled))),
        SampleDecision::Reject => bail!(crate::auth::conflict(format!("the sample refuses this change: {}", ev.statement))),
        SampleDecision::FullReview if !full_review => {
            bail!(crate::auth::conflict(format!("the sample does not support approval on its own: {} Confirm that you checked every row to approve it.", ev.statement)))
        }
        _ => Ok(receipt_block(r, full_review)),
    }
}

/// One mark as sent.
#[derive(Debug, Clone, Deserialize)]
pub struct MarkInput {
    pub kind: String,
    pub id: i64,
    /// `correct`, `wrong`, or `clear` to take a mark back.
    pub verdict: String,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Record marks on the sample of `changeset` (drawn for `digest`). Returns the record.
pub fn set_marks(store: &Store, workbook: &str, changeset: &str, digest: &str, by: &str, marks: &[MarkInput]) -> Result<Record> {
    if marks.is_empty() || marks.len() > alephgrid_core::sampling::MAX_SAMPLE as usize {
        bail!(crate::auth::bad_request("send 1 to 2,000 marks"));
    }
    let mut r = load(store, workbook, changeset)?.filter(|r| r.digest == digest).ok_or_else(|| crate::auth::conflict("this change has no sample to mark; draw it first"))?;
    let now = crate::auth::now_ms();
    for m in marks {
        if !r.draw.rows.iter().any(|x| x.kind == m.kind && x.id == m.id) {
            bail!(crate::auth::bad_request(format!("row {} ({}) is not in the sample", m.id, m.kind)));
        }
        let reason = m.reason.as_ref().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        if reason.as_ref().is_some_and(|s| s.chars().count() > 500) {
            bail!(crate::auth::bad_request("keep a reason under 500 characters"));
        }
        match m.verdict.as_str() {
            "correct" | "wrong" => {
                r.marks.insert(key(&m.kind, m.id), Mark { verdict: m.verdict.clone(), reason, by: by.to_string(), at_ms: now });
            }
            "clear" => {
                r.marks.remove(&key(&m.kind, m.id));
            }
            other => bail!(crate::auth::bad_request(format!("a mark is correct, wrong or clear, not {other:?}"))),
        }
    }
    store.txn(|c| {
        c.execute("UPDATE changeset_samples SET marks = ? WHERE workbook = ? AND changeset = ? AND digest = ?", params![serde_json::to_string(&r.marks)?, workbook, changeset, digest])?;
        Ok(())
    })?;
    Ok(r)
}

// ------------------------------------------------------------------ HTTP (people)

pub mod routes {
    use axum::extract::{Path, State};
    use axum::{Extension, Json};
    use serde::Deserialize;
    use serde_json::{json, Value};

    use crate::auth::{Cap, Principal};
    use crate::http::ApiResult;
    use crate::state::Shared;

    /// The pending changeset, its space, and the sampling terms that apply, for a person who
    /// decides.
    async fn deciding(state: &Shared, p: &Principal, workbook: &str, id: &str) -> anyhow::Result<(crate::auth::Space, alephgrid_core::Changeset, super::super::policy::Route)> {
        if !p.is_person() {
            anyhow::bail!(crate::auth::forbidden("check a sample: only a signed-in person can"));
        }
        let (s, pp, w) = (state.clone(), p.clone(), workbook.to_string());
        let (space, _) = tokio::task::spawn_blocking(move || s.require_workbook(&pp, &w, Cap::Decide)).await??;
        let id2 = id.to_string();
        let cs = super::super::changesets::on_workbook(state, workbook, crate::sched::Class::Interactive, move |wb| wb.changeset(&id2)?.ok_or_else(|| crate::auth::not_found("no such changeset"))).await?;
        if cs.state != "pending" {
            anyhow::bail!(crate::auth::conflict(format!("this changeset is already {}", cs.state)));
        }
        let (s, sp, w2, c2) = (state.clone(), space.id.clone(), workbook.to_string(), cs.clone());
        let route = tokio::task::spawn_blocking(move || -> anyhow::Result<super::super::policy::Route> {
            let rules = super::super::policy::rules(&s.auth.store, &sp)?.rules;
            Ok(super::super::policy::route(&rules, &super::super::policy::facts_for(&s.auth.store, &sp, &w2, &c2, &rules)?))
        })
        .await??;
        // The person the agent acts for does not check its work.
        let (s, pr, pp) = (state.clone(), cs.proposer.clone(), p.clone());
        let own = tokio::task::spawn_blocking(move || -> anyhow::Result<bool> {
            let person = pr.strip_prefix("agent:").and_then(|c| s.auth.store.agent(c).ok().flatten()).and_then(|(c, _)| c.on_behalf_of);
            Ok(matches!((&pp, person), (Principal::User { user, .. }, Some(u)) if user.id == u))
        })
        .await??;
        if own {
            anyhow::bail!(crate::auth::forbidden("check the sample of a change by an agent acting for you: another person checks it"));
        }
        Ok((space, cs, route))
    }

    /// `POST /api/workbooks/{id}/changesets/{changeset}/sample`: draw the sample now (when the
    /// space's rule asks for one and none was drawn, say because the rule came later).
    pub async fn draw(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, cs)): Path<(String, String)>) -> ApiResult<Json<Value>> {
        let (space, c, route) = deciding(&state, &p, &id, &cs).await?;
        let Some(terms) = super::required(&route, &c) else {
            return Err(crate::auth::conflict("no approval rule asks for a sample of this change").into());
        };
        let rule = route.rule.clone().ok_or_else(|| anyhow::anyhow!("no rule"))?;
        let rec = super::ensure(&state, &space.id, &id, &c, &rule, &terms).await?;
        state.auth.record(&p, "changeset_sample_drawn", &space, &id, json!({ "changeset": cs, "rows": rec.draw.rows.len(), "commitment": rec.commitment }));
        Ok(Json(super::view(&rec, true, false)))
    }

    /// `POST /api/workbooks/{id}/changesets/{changeset}/sample/expand`: draw the next look of a
    /// sequential sample (people who decide), when its result is open and the rule allows it.
    pub async fn expand(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, cs)): Path<(String, String)>) -> ApiResult<Json<Value>> {
        let (space, c, _) = deciding(&state, &p, &id, &cs).await?;
        let rec = super::expand(&state, &space.id, &id, &c, &p.actor()).await?;
        state.auth.record(&p, "changeset_sample_expanded", &space, &id, json!({ "changeset": cs, "rows": rec.draw.rows.len(), "stage": rec.draw.stage }));
        Ok(Json(super::view(&rec, true, false)))
    }

    #[derive(Deserialize)]
    pub struct MarksBody {
        marks: Vec<super::MarkInput>,
    }

    /// `PUT /api/workbooks/{id}/changesets/{changeset}/sample {marks: [{kind, id, verdict, reason?}]}`:
    /// mark sampled rows correct or wrong (people who decide; never the person the agent acts for).
    pub async fn marks(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, cs)): Path<(String, String)>, Json(b): Json<MarksBody>) -> ApiResult<Json<Value>> {
        let (space, c, _) = deciding(&state, &p, &id, &cs).await?;
        let (s, w, i, d, by, m) = (state.clone(), id.clone(), cs.clone(), c.effect.digest.clone(), p.actor(), b.marks);
        let count = m.len();
        let wrong = m.iter().filter(|x| x.verdict == "wrong").count();
        let rec = crate::http::blocking(move || super::set_marks(&s.auth.store, &w, &i, &d, &by, &m)).await?;
        state.auth.record(&p, "changeset_sample_marked", &space, &id, json!({ "changeset": cs, "marks": count, "wrong": wrong }));
        Ok(Json(super::view(&rec, true, false)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(n: usize) -> Record {
        let rows = (0..n as i64).map(|i| alephgrid_core::sampling::SampledRow { kind: "update".into(), band: "all".into(), id: i, before: None, after: None, amount: None, certain: false }).collect();
        Record {
            workbook: "w".into(),
            changeset: "c".into(),
            digest: "d".into(),
            seed: "s".into(),
            commitment: sha256_hex("s"),
            commit_seq: Some(1),
            rule: json!({}),
            terms: SampleRule { tolerable_rate: 0.05, confidence: 0.95, min_rows: None, strata_column: None, bands: None, method: None, amount_column: None, stages: Some(2) },
            planned: 59,
            draw: SampleDraw {
                table: "t".into(), population: 10_000, strata: vec![], rows, population_digest: String::new(), strata_column: None, effect_digest: "d".into(),
                method: "rows".into(), amount_total: None, certain_total: None, certain_above: None, zero_amount_rows: 0, stage: 1,
            },
            marks: BTreeMap::new(),
            created_at: 0,
        }
    }

    #[test]
    fn approval_waits_for_every_mark_and_follows_the_math() {
        let mut r = record(59);
        assert!(gate(Some(&r), "d", false).is_err(), "nothing marked");
        assert!(gate(Some(&r), "other", false).is_err(), "another digest");
        for i in 0..59 {
            r.marks.insert(key("update", i), Mark { verdict: "correct".into(), reason: None, by: "user:a".into(), at_ms: 0 });
        }
        let block = gate(Some(&r), "d", false).unwrap();
        assert_eq!(block["evaluation"]["decision"], "accept");
        assert_eq!(block["seed"], "s");
        r.marks.insert(key("update", 0), Mark { verdict: "wrong".into(), reason: Some("bad".into()), by: "user:a".into(), at_ms: 0 });
        assert!(gate(Some(&r), "d", false).is_err(), "one wrong row needs a full review");
        assert!(expandable(&r).is_some_and(|n| n > 59), "an open result may draw more rows");
        assert!(gate(Some(&r), "d", true).is_ok());
        for i in 1..12 {
            r.marks.insert(key("update", i), Mark { verdict: "wrong".into(), reason: None, by: "user:a".into(), at_ms: 0 });
        }
        assert!(gate(Some(&r), "d", true).is_err(), "too many wrong rows: rejected");
    }
}
