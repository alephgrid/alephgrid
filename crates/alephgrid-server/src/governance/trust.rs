//! Earned trust and the overwrite guard (docs/GOVERNED_SCALE_PLAN.md G2).
//!
//! Every writer (an agent connection, a person, a sync) earns a record per column from what
//! happened to what it wrote:
//!
//! * `approved`: a changeset that sets the column was applied (each applied changeset is also a
//!   write); `rejected`: a person sent it back; `superseded`: the agent revised it (neutral, not
//!   in the rate); `reverted`: it was applied, then taken back;
//! * `overwritten`: a person replaced what it wrote within the space's window (default 30 days);
//! * `written`: a person's or a sync's own edit of the column (their writes).
//!
//! The rate is plain: kept = writes − reverted − overwritten, out of writes + rejected. A
//! record is *established* from [`DEFAULT_MIN_OUTCOMES`] outcomes. Column `*` stands for rows
//! added or deleted.
//!
//! Outcomes are labelled once (`trust_labels`, keyed by the changeset or revision, so labelling
//! again changes nothing) and added to counters (`trust_counters`), both in the control
//! database. Decisions label at once; people's overwrites come from the workbook's outcome log
//! (`alephgrid_core::provenance`), read past a per-workbook mark (`trust_watermarks`) when a
//! change in that workbook is proposed or reviewed. Nothing scans the ledger or the history:
//! the cost of a proposal is the outcomes since the last read plus one counter lookup per
//! column and writer. Labels of overwrites and revisions are also written to the receipt
//! ledger (kind `outcome`).
//!
//! The overwrite guard (owners turn it on per space: `off`, `flag` or `refuse`): a change that
//! overwrites values whose writer has an established record on the column, better than the
//! proposer's (or the proposer has none), is contested. `refuse` turns it away at proposal;
//! `flag` records it and the review page shows the contested values.

use anyhow::{bail, Result};
use duckdb::{params, OptionalExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

use crate::auth::Store;
use crate::state::Shared;
use alephgrid_core::{Changeset, Overwritten};

/// Days within which a person's overwrite counts against the earlier writer (default).
pub const DEFAULT_WINDOW_DAYS: u64 = 30;
/// Outcomes before a record counts (default).
pub const DEFAULT_MIN_OUTCOMES: u64 = 5;
/// Outcomes read from a workbook at once.
const DRAIN_BATCH: usize = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Guard {
    Off,
    /// Record contested changes; the review page shows what they overwrite.
    Flag,
    /// Refuse contested changes at proposal.
    Refuse,
}

/// A space's trust settings.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct TrustPolicy {
    pub guard: Guard,
    /// A person's overwrite within this many days counts against the earlier writer (1 to 365).
    #[ts(type = "number")]
    pub window_days: u64,
    /// Outcomes before a record counts (1 to 1,000).
    #[ts(type = "number")]
    pub min_outcomes: u64,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_by: Option<String>,
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
}

impl Default for TrustPolicy {
    fn default() -> Self {
        TrustPolicy { guard: Guard::Off, window_days: DEFAULT_WINDOW_DAYS, min_outcomes: DEFAULT_MIN_OUTCOMES, updated_by: None, updated_at: None }
    }
}

/// One writer's record on one column.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
pub struct Trust {
    pub writer: String,
    pub workbook: String,
    pub table: String,
    /// The column, or `*` for rows added or deleted.
    pub column: String,
    #[ts(type = "number")]
    pub writes: u64,
    #[ts(type = "number")]
    pub approved: u64,
    #[ts(type = "number")]
    pub rejected: u64,
    #[ts(type = "number")]
    pub reverted: u64,
    #[ts(type = "number")]
    pub overwritten: u64,
    #[ts(type = "number")]
    pub superseded: u64,
    /// writes − reverted − overwritten.
    #[ts(type = "number")]
    pub kept: u64,
    /// writes + rejected.
    #[ts(type = "number")]
    pub decided: u64,
    /// kept / decided, when anything was decided.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<f64>,
    /// At least the space's minimum of outcomes.
    pub established: bool,
}

impl Trust {
    fn finish(mut self, min: u64) -> Trust {
        self.decided = self.writes + self.rejected;
        self.kept = self.writes.saturating_sub(self.reverted + self.overwritten);
        self.rate = (self.decided > 0).then(|| self.kept as f64 / self.decided as f64);
        self.established = self.decided >= min.max(1);
        self
    }

    /// Whether `other` (the writer of a value) has a better record than `self` (the writer
    /// that would overwrite it).
    pub fn below(&self, other: &Trust) -> bool {
        other.established && (!self.established || self.rate.unwrap_or(0.0) < other.rate.unwrap_or(0.0))
    }
}

// ------------------------------------------------------------------ control database

pub fn policy(store: &Store, space: &str) -> Result<TrustPolicy> {
    let found: Option<(String, i64, i64, String, i64)> = store.txn(|c| {
        Ok(c.query_row("SELECT guard, window_days, min_outcomes, updated_by, updated_at FROM trust_policy WHERE space_id = ?", params![space], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            .optional()?)
    })?;
    Ok(match found {
        Some((guard, w, m, by, at)) => TrustPolicy {
            guard: serde_json::from_value(json!(guard)).unwrap_or(Guard::Off),
            window_days: w.max(1) as u64,
            min_outcomes: m.max(1) as u64,
            updated_by: Some(by),
            updated_at: Some(at as u64),
        },
        None => TrustPolicy::default(),
    })
}

fn set_policy(store: &Store, space: &str, p: &TrustPolicy, by: &str) -> Result<()> {
    let guard = serde_json::to_value(p.guard)?.as_str().unwrap_or("off").to_string();
    store.txn(|c| {
        c.execute("DELETE FROM trust_policy WHERE space_id = ?", params![space])?;
        c.execute(
            "INSERT INTO trust_policy (space_id, guard, window_days, min_outcomes, updated_by, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
            params![space, guard, p.window_days as i64, p.min_outcomes as i64, by, crate::auth::now_ms() as i64],
        )?;
        Ok(())
    })
}

/// The counter an outcome adds to.
fn field(outcome: &str) -> Option<&'static str> {
    Some(match outcome {
        "approved" => "approved",
        "rejected" => "rejected",
        "reverted" => "reverted",
        "overwritten" => "overwritten",
        "superseded" => "superseded",
        "written" => "writes",
        _ => return None,
    })
}

/// One labelled outcome.
#[derive(Debug, Clone, Serialize)]
pub struct Label {
    pub workbook: String,
    /// The changeset id, or `rev:<n>` for a write outside changesets.
    pub reference: String,
    pub table: String,
    pub column: String,
    pub writer: String,
    pub outcome: String,
}

/// Label each outcome once and add it to its writer's counters. Returns the labels that were
/// new.
pub fn label(store: &Store, space: &str, labels: &[Label]) -> Result<Vec<Label>> {
    if labels.is_empty() {
        return Ok(vec![]);
    }
    let now = crate::auth::now_ms() as i64;
    store.txn_retry(|c| {
        let mut fresh = Vec::new();
        for l in labels {
            let Some(f) = field(&l.outcome) else { continue };
            let there: i64 = c.query_row(
                "SELECT count(*) FROM trust_labels WHERE workbook = ? AND ref_id = ? AND table_name = ? AND column_name = ? AND outcome = ?",
                params![l.workbook, l.reference, l.table, l.column, l.outcome],
                |r| r.get(0),
            )?;
            if there > 0 {
                continue;
            }
            c.execute(
                "INSERT INTO trust_labels (workbook, ref_id, table_name, column_name, writer, outcome, at_ms) VALUES (?, ?, ?, ?, ?, ?, ?)",
                params![l.workbook, l.reference, l.table, l.column, l.writer, l.outcome, now],
            )?;
            // An approval is also a write.
            let set = if f == "approved" { "approved = approved + 1, writes = writes + 1".to_string() } else { format!("{f} = {f} + 1") };
            let n = c.execute(
                &format!("UPDATE trust_counters SET {set}, updated_at = ? WHERE workbook = ? AND table_name = ? AND column_name = ? AND writer = ?"),
                params![now, l.workbook, l.table, l.column, l.writer],
            )?;
            if n == 0 {
                c.execute(
                    "INSERT INTO trust_counters (space_id, workbook, table_name, column_name, writer, writes, approved, rejected, reverted, overwritten, superseded, updated_at)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    params![
                        space,
                        l.workbook,
                        l.table,
                        l.column,
                        l.writer,
                        (f == "writes" || f == "approved") as i64,
                        (f == "approved") as i64,
                        (f == "rejected") as i64,
                        (f == "reverted") as i64,
                        (f == "overwritten") as i64,
                        (f == "superseded") as i64,
                        now
                    ],
                )?;
            }
            fresh.push(l.clone());
        }
        Ok(fresh)
    })
}

const TRUST_COLS: &str = "writer, workbook, table_name, column_name, writes, approved, rejected, reverted, overwritten, superseded";

fn trust_row(r: &duckdb::Row) -> duckdb::Result<Trust> {
    let n = |i: usize| -> duckdb::Result<u64> { Ok(r.get::<_, i64>(i)?.max(0) as u64) };
    Ok(Trust {
        writer: r.get(0)?,
        workbook: r.get(1)?,
        table: r.get(2)?,
        column: r.get(3)?,
        writes: n(4)?,
        approved: n(5)?,
        rejected: n(6)?,
        reverted: n(7)?,
        overwritten: n(8)?,
        superseded: n(9)?,
        ..Default::default()
    })
}

/// `writer`'s record on `table.column` of `workbook` (letter case of names ignored).
pub fn trust_of(store: &Store, workbook: &str, table: &str, column: &str, writer: &str, min: u64) -> Result<Trust> {
    let found = store.txn(|c| {
        Ok(c.query_row(
            &format!("SELECT {TRUST_COLS} FROM trust_counters WHERE workbook = ? AND lower(table_name) = lower(?) AND lower(column_name) = lower(?) AND writer = ?"),
            params![workbook, table, column, writer],
            trust_row,
        )
        .optional()?)
    })?;
    Ok(found
        .unwrap_or_else(|| Trust { writer: writer.into(), workbook: workbook.into(), table: table.into(), column: column.into(), ..Default::default() })
        .finish(min))
}

/// A writer's record on a column, or on the rows it added when the column has none yet.
fn record_on(store: &Store, workbook: &str, table: &str, column: &str, writer: &str, min: u64) -> Result<Trust> {
    let t = trust_of(store, workbook, table, column, writer, min)?;
    if t.decided > 0 || column == "*" {
        return Ok(t);
    }
    trust_of(store, workbook, table, "*", writer, min)
}

/// Every record of `writer`, busiest first.
pub fn records_of(store: &Store, writer: &str, min: u64) -> Result<Vec<Trust>> {
    store.txn(|c| {
        let mut s = c.prepare(&format!("SELECT {TRUST_COLS} FROM trust_counters WHERE writer = ? ORDER BY writes + rejected DESC, workbook, table_name, column_name LIMIT 500"))?;
        let rows = s.query_map(params![writer], trust_row)?;
        Ok(rows.map(|r| r.map(|t| t.finish(min))).collect::<duckdb::Result<Vec<_>>>()?)
    })
}

// ------------------------------------------------------------------ outcomes

/// The columns a changeset writes: the columns its updates set, and `*` when it adds or
/// deletes rows.
pub fn columns_of(cs: &Changeset) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for t in cs.effect.tables.iter().filter(|t| !t.table.starts_with("_rf_")) {
        for c in &t.changed_columns {
            out.push((t.table.clone(), c.clone()));
        }
        if t.inserted > 0 || t.deleted > 0 || t.created {
            out.push((t.table.clone(), "*".into()));
        }
    }
    out
}

/// Label what happened to a changeset (`approved`, `rejected`, `superseded`, `reverted`) for
/// every column it writes. Best effort: a failure is logged, never the decision's.
pub fn label_changeset(state: &Shared, space: &str, workbook: &str, cs: &Changeset, outcome: &str) {
    let labels: Vec<Label> = columns_of(cs)
        .into_iter()
        .map(|(table, column)| Label { workbook: workbook.into(), reference: cs.id.clone(), table, column, writer: cs.proposer.clone(), outcome: outcome.into() })
        .collect();
    match label(&state.auth.store, space, &labels) {
        Ok(fresh) if !fresh.is_empty() && matches!(outcome, "superseded" | "reverted") => {
            state.auth.receipt("outcome", Some(space), Some(workbook), "server", json!({ "action": "outcomes_labelled", "changeset": cs.id, "outcome": outcome, "writer": cs.proposer, "labels": fresh }));
        }
        Ok(_) => {}
        Err(e) => tracing::warn!("labelling changeset {} {outcome}: {e:#}", cs.id),
    }
}

fn watermark(store: &Store, workbook: &str) -> Result<u64> {
    store.txn(|c| Ok(c.query_row("SELECT revision FROM trust_watermarks WHERE workbook = ?", params![workbook], |r| r.get::<_, i64>(0)).optional()?.unwrap_or(0).max(0) as u64))
}

fn set_watermark(store: &Store, workbook: &str, revision: u64) -> Result<()> {
    store.txn_retry(|c| {
        let n = c.execute("UPDATE trust_watermarks SET revision = greatest(revision, ?) WHERE workbook = ?", params![revision as i64, workbook])?;
        if n == 0 {
            c.execute("INSERT INTO trust_watermarks (workbook, revision) VALUES (?, ?)", params![workbook, revision as i64])?;
        }
        Ok(())
    })
}

/// Read the workbook's new outcomes into the counters: people's and syncs' own writes, and
/// people's overwrites within the space's window. Idempotent; best effort.
pub async fn drain(state: &Shared, space: &str, workbook: &str) {
    if let Err(e) = drain_inner(state, space, workbook).await {
        tracing::warn!("reading trust outcomes of workbook {workbook}: {e:#}");
    }
}

async fn drain_inner(state: &Shared, space: &str, workbook: &str) -> Result<()> {
    let (s, sp, w) = (state.clone(), space.to_string(), workbook.to_string());
    let (mark, pol) = tokio::task::spawn_blocking(move || -> Result<(u64, TrustPolicy)> { Ok((watermark(&s.auth.store, &w)?, policy(&s.auth.store, &sp)?)) }).await??;
    let rows = super::changesets::on_workbook(state, workbook, crate::sched::Class::Interactive, move |wb| wb.outcomes_since(mark, DRAIN_BATCH)).await?;
    if rows.is_empty() {
        return Ok(());
    }
    let window_ms = pol.window_days.saturating_mul(86_400_000);
    let mut labels = Vec::new();
    for o in &rows {
        match o.outcome.as_str() {
            // Writes of applied changesets are counted with their approval.
            "written" if o.changeset.is_none() => labels.push(Label {
                workbook: workbook.into(),
                reference: format!("rev:{}", o.revision),
                table: o.table.clone(),
                column: o.column.clone(),
                writer: o.writer.clone(),
                outcome: "written".into(),
            }),
            "overwritten" if o.prev_at_ms.is_some_and(|p| o.at_ms.saturating_sub(p) <= window_ms) => labels.push(Label {
                workbook: workbook.into(),
                reference: o.changeset.clone().unwrap_or_else(|| format!("rev:{}", o.prev_revision.unwrap_or(0))),
                table: o.table.clone(),
                column: o.column.clone(),
                writer: o.writer.clone(),
                outcome: "overwritten".into(),
            }),
            _ => {}
        }
    }
    // A cut batch may end inside a revision: read that revision again next time (labels
    // make it harmless).
    let last = rows.last().map(|o| o.revision).unwrap_or(mark);
    let next = if rows.len() >= DRAIN_BATCH { last.saturating_sub(1).max(mark) } else { last };
    let (s, sp, w) = (state.clone(), space.to_string(), workbook.to_string());
    let fresh = tokio::task::spawn_blocking(move || -> Result<Vec<Label>> {
        let fresh = label(&s.auth.store, &sp, &labels)?;
        set_watermark(&s.auth.store, &w, next)?;
        Ok(fresh)
    })
    .await??;
    let overwrites: Vec<&Label> = fresh.iter().filter(|l| l.outcome == "overwritten").collect();
    if !overwrites.is_empty() {
        state.auth.receipt(
            "outcome",
            Some(space),
            Some(workbook),
            "server",
            json!({ "action": "outcomes_labelled", "outcome": "overwritten", "window_days": pol.window_days, "labels": overwrites,
                    "replay": "the workbook's outcome log (_rf_outcomes) up to this revision", "through_revision": next }),
        );
    }
    Ok(())
}

// ------------------------------------------------------------------ the guard

/// One contested overwrite: the writer of the values has a better record on the column than
/// the proposer.
#[derive(Debug, Clone, Serialize)]
pub struct Contested {
    pub table: String,
    pub column: String,
    pub writer: String,
    pub cells: u64,
    pub writer_trust: Trust,
    pub proposer_trust: Trust,
}

/// What `proposer`'s change overwrites, compared record by record.
pub fn compare(store: &Store, workbook: &str, proposer: &str, overwrites: &[Overwritten], min: u64) -> Result<Vec<(Overwritten, Trust, Trust, bool)>> {
    let mut out = Vec::new();
    for o in overwrites.iter().filter(|o| o.writer != proposer).take(200) {
        let theirs = record_on(store, workbook, &o.table, &o.column, &o.writer, min)?;
        let mine = record_on(store, workbook, &o.table, &o.column, proposer, min)?;
        let contested = mine.below(&theirs);
        out.push((o.clone(), theirs, mine, contested));
    }
    Ok(out)
}

/// The contested overwrites of a proposal.
pub fn contested(store: &Store, workbook: &str, proposer: &str, overwrites: &[Overwritten], min: u64) -> Result<Vec<Contested>> {
    Ok(compare(store, workbook, proposer, overwrites, min)?
        .into_iter()
        .filter(|x| x.3)
        .map(|(o, theirs, mine, _)| Contested { table: o.table, column: o.column, writer: o.writer, cells: o.cells, writer_trust: theirs, proposer_trust: mine })
        .collect())
}

/// Refuse a proposal the guard turns away (`refuse` mode); in `flag` mode, say what a reviewer
/// will see. Called after the preview, before anything is recorded.
pub fn guard(store: &Store, pol: &TrustPolicy, workbook: &str, proposer: &str, overwrites: &[Overwritten]) -> Result<Option<String>> {
    if pol.guard == Guard::Off || overwrites.is_empty() {
        return Ok(None);
    }
    let found = contested(store, workbook, proposer, overwrites, pol.min_outcomes)?;
    if found.is_empty() {
        return Ok(None);
    }
    let what = found.iter().map(|c| format!("{} cells of {}.{}", c.cells, c.table, c.column)).collect::<Vec<_>>().join(", ");
    if pol.guard == Guard::Refuse {
        bail!(crate::auth::bad_request(format!(
            "the space's overwrite guard refuses this change: it overwrites values set by a writer with a better record on these columns ({what}); nothing was recorded. Leave those rows out, or ask a person to change them"
        )));
    }
    Ok(Some(format!("Some values this change overwrites were set by a writer with a better record on these columns ({what}); a reviewer sees them as contested.")))
}

/// A writer as people read it: the agent's or person's name.
fn name_of(store: &Store, writer: &str) -> Option<String> {
    if let Some(c) = writer.strip_prefix("agent:") {
        return store.agent(c).ok().flatten().map(|(c, _)| c.name);
    }
    if let Some(u) = writer.strip_prefix("user:") {
        return store.user(u).ok().flatten().map(|u| u.name);
    }
    (writer == "local").then(|| "you".to_string())
}

/// The trust section of a review: the proposer's record on each column the change writes,
/// and each overwritten writer's record against it.
pub fn review_view(store: &Store, space: &str, workbook: &str, cs: &Changeset) -> Result<Value> {
    let pol = policy(store, space)?;
    let mut mine = Vec::new();
    for (table, column) in columns_of(cs) {
        mine.push(trust_of(store, workbook, &table, &column, &cs.proposer, pol.min_outcomes)?);
    }
    let overwrites: Vec<Value> = compare(store, workbook, &cs.proposer, &cs.effect.overwrites, pol.min_outcomes)?
        .into_iter()
        .map(|(o, theirs, me, contested)| {
            json!({ "table": o.table, "column": o.column, "writer": o.writer, "writer_name": name_of(store, &o.writer), "cells": o.cells,
                    "writer_trust": theirs, "proposer_trust": me, "contested": contested })
        })
        .collect();
    Ok(json!({ "proposer": mine, "overwrites": overwrites, "policy": pol }))
}

// ------------------------------------------------------------------ HTTP (people)

pub mod routes {
    use axum::extract::{Path, State};
    use axum::{Extension, Json};
    use serde::Deserialize;
    use serde_json::{json, Value};

    use super::{Guard, TrustPolicy};
    use crate::auth::{Cap, Principal};
    use crate::http::ApiResult;
    use crate::ops::{Mode, Risk};
    use crate::state::Shared;

    /// `GET /api/spaces/{id}/trust`: the space's overwrite guard and trust settings.
    pub async fn get(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
        Ok(Json(
            crate::http::blocking(move || {
                state.auth.require_space(&p, &id, Cap::View)?;
                Ok(json!(super::policy(&state.auth.store, &id)?))
            })
            .await?,
        ))
    }

    #[derive(Deserialize)]
    pub struct PolicyBody {
        guard: Guard,
        #[serde(default)]
        window_days: Option<u64>,
        #[serde(default)]
        min_outcomes: Option<u64>,
    }

    /// `PUT /api/spaces/{id}/trust {guard, window_days?, min_outcomes?}` (owners, people only,
    /// recent sign-in; a `decision` receipt).
    pub async fn put(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<PolicyBody>) -> ApiResult<Json<Value>> {
        Ok(Json(
            crate::http::blocking(move || {
                let (space, _) = state.auth.require_space(&p, &id, Cap::ManageSpace)?;
                crate::ops::authorize_risk(&p, Risk::Write, Mode::Commit)?;
                if !p.is_person() {
                    anyhow::bail!(crate::auth::forbidden("change the overwrite guard: only a signed-in person can"));
                }
                state.auth.require_recent_auth(&p, "change the space's overwrite guard")?;
                let window_days = b.window_days.unwrap_or(super::DEFAULT_WINDOW_DAYS);
                let min_outcomes = b.min_outcomes.unwrap_or(super::DEFAULT_MIN_OUTCOMES);
                if !(1..=365).contains(&window_days) {
                    anyhow::bail!(crate::auth::bad_request("count overwrites within 1 to 365 days"));
                }
                if !(1..=1000).contains(&min_outcomes) {
                    anyhow::bail!(crate::auth::bad_request("a record counts from 1 to 1,000 outcomes"));
                }
                let before = super::policy(&state.auth.store, &id)?;
                let next = TrustPolicy { guard: b.guard, window_days, min_outcomes, updated_by: None, updated_at: None };
                super::set_policy(&state.auth.store, &id, &next, &p.actor())?;
                let after = super::policy(&state.auth.store, &id)?;
                state.auth.audit(&p, "trust_policy_changed", Some(&space.org_id), Some(&id), None, json!({ "guard": after.guard, "window_days": after.window_days, "min_outcomes": after.min_outcomes, "previous": before.guard }));
                let mut v = json!(after);
                if let Some(r) = state.auth.receipt("decision", Some(&id), None, &p.actor(), json!({ "action": "trust_policy_changed", "space": id, "policy": after, "previous": before })) {
                    v["receipt"] = json!({ "seq": r.seq, "hash": r.hash, "kid": r.kid });
                }
                Ok(v)
            })
            .await?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_count_reverts_and_overwrites_against_writes() {
        let t = Trust { writes: 34, rejected: 1, reverted: 1, overwritten: 0, ..Default::default() }.finish(5);
        assert_eq!((t.kept, t.decided), (33, 35));
        assert!(t.established);
        assert!((t.rate.unwrap() - 33.0 / 35.0).abs() < 1e-9);
        let new = Trust::default().finish(5);
        assert!(!new.established && new.rate.is_none());
        // A writer with no record is below an established one, never the other way round.
        assert!(new.below(&t));
        assert!(!t.below(&new));
        let worse = Trust { writes: 10, overwritten: 4, ..Default::default() }.finish(5);
        assert!(worse.below(&t));
        assert!(!t.below(&worse));
    }
}
