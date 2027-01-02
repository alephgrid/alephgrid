//! Changesets on the server (docs/AGENT_ACCOUNTABILITY.md §4.4, §5, backlog E3.4–E3.7):
//! agents propose, people decide.
//!
//! * [`propose`]: an agent's operation is previewed in the workbook (the real change, rolled
//!   back) and recorded as a pending changeset; a row in the control database's
//!   `agent_proposals` (kind `changeset`) indexes it for the inbox across workbooks.
//! * [`decide`]: a person approves (the workbook reruns the op and commits only on an equal
//!   effect, else the changeset goes stale) or rejects, with a comment.
//! * [`approve_batch`]: several pending changesets in one sign-off (A2), each decided as
//!   [`decide`] would, in the order they were proposed per workbook; it stops at the first one
//!   that does not go through and says which.
//! * [`revert`], [`withdraw`], [`status`], [`list`].
//!
//! Write policy (§6.1): at most [`MAX_PENDING`] pending changesets per connection and
//! [`MAX_ROWS`] rows touched per changeset; destructive operations cannot be proposed.
//!
//! Approval policy (docs/TEAMS.md, [`super::policy`]): the space's rules
//! route each changeset. `block` refuses it at proposal; `auto_approve` applies it at
//! proposal, decided by the rule (bounded); `require` asks for N different people and applies
//! on the Nth approval. No rule: one person decides.

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

use crate::auth::store::AgentConnection;
use crate::auth::{Cap, Principal, SpaceRole};
use crate::sched::Class;
use crate::state::{Shared, Work};
use alephgrid_core::{ChangeOp, Changeset, Hiding, NewChangeset};

use super::policy::{self, Approval, Facts, Route, RuleAction};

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
    /// Rows the agent says the change relies on (read proof, checked against its run's reads).
    pub because: Vec<super::readproof::Cite>,
}

/// The facts the space's rules read for `cs` now (blocking): the proposer's records, and its
/// evidence checked again against the data when a rule asks whether it moved.
pub(crate) fn facts_now(state: &Shared, space: &str, workbook: &str, cs: &Changeset, rules: &[policy::PolicyRule]) -> Result<Facts> {
    facts_or(state, space, workbook, cs, rules, Err)
}

/// [`facts_now`] to show, not to decide by: evidence that cannot be read now is unchecked, which
/// the rules take as moved.
fn facts_to_show(state: &Shared, space: &str, workbook: &str, cs: &Changeset, rules: &[policy::PolicyRule]) -> Result<Facts> {
    facts_or(state, space, workbook, cs, rules, |e| Ok(super::premises::unchecked(&cs.effect.premises, 0, &e)))
}

fn facts_or(
    state: &Shared,
    space: &str,
    workbook: &str,
    cs: &Changeset,
    rules: &[policy::PolicyRule],
    unread: impl FnOnce(anyhow::Error) -> Result<Vec<alephgrid_core::PremiseCheck>>,
) -> Result<Facts> {
    let mut f = policy::facts_for(&state.auth.store, space, workbook, cs, rules)?;
    if cs.state == "pending" && !cs.effect.premises.is_empty() && rules.iter().any(|r| r.when.premise_moved.is_some()) {
        let read = state.get(workbook).and_then(|h| h.read_blocking(super::premises::read_for(state), |r| Ok(super::premises::evaluate(state, workbook, r, &cs.effect.premises))));
        let checks = read.or_else(unread)?;
        f = f.with_premise_checks(&checks);
    }
    Ok(f)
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

pub(crate) fn notify(state: &Shared, workbook: &str, changeset: &str, cs_state: &str) {
    state.metrics.inc("alephgrid_changesets_total", &[("event", crate::metrics::changeset_label(cs_state))]);
    if let Ok(h) = state.get(workbook) {
        let _ = h.events.send(crate::ws::Event::ChangesetChanged { origin: 0, changeset: changeset.to_string(), state: cs_state.to_string() });
    }
}

/// What a person typed can be many rows: a view says how many (the samples show the first, and
/// the workbook keeps all of it).
fn op_view(op: &ChangeOp) -> Value {
    match op {
        ChangeOp::SourceEdits { table, updates, inserts, deletes, authors } => {
            json!({ "kind": "source_edits", "table": table, "updates": updates.len(), "inserts": inserts.len(), "deletes": deletes.len(), "authors": authors })
        },
        other => json!(other),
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
        // The agent run it belongs to (a label, or the session's run id).
        "run": cs.run,
        "op": op_view(&cs.op),
        "effect": alephgrid_core::changeset::effect_summary(&cs.effect),
        "samples": cs.effect.tables,
        "digest": cs.effect.digest,
        "base_revision": cs.effect.base_revision,
        // What a batch does to cells, sheets, columns and charts.
        "sheet_effect": cs.effect.sheet_effect,
        "taint": cs.taint,
        "checks": cs.effect.checks,
        // The evidence it relied on (F1), what it moves (F2), what budgets valued it at (F3):
        // stored with the effect, outside its digest.
        "premises": super::premises::view_for_people(&cs.effect.premises),
        "premises_digest": super::premises::premises_digest(&cs.effect.premises),
        "figures": cs.effect.figures,
        "valuations": cs.effect.valuations.iter().map(|v| json!({ "id": v.id, "amount": v.amount, "keys_total": v.keys_total, "error": v.error })).collect::<Vec<_>>(),
        // What its run read (read proof): the Merkle root, what the reads covered, rows it
        // touches that no read returned, and the rows it cited. No values.
        "reads": super::readproof::summary(cs.effect.reads.as_ref()),
        "reason": cs.reason,
        "decided_by": cs.decided_by,
        "decided_at": cs.decided_at,
        "applied_revision": cs.applied_revision,
        "supersedes": cs.supersedes,
        "created_at": cs.created_at,
        "review_link": format!("/w/{workbook}?changeset={}", cs.id),
    })
}

/// [`view`] for an agent, or for a person who only reads: without formulas once a sheet hides any.
fn view_for_readers(wb: &alephgrid_core::Workbook, workbook: &str, cs: &Changeset, hiding: Hiding) -> Value {
    let mut v = view(workbook, cs);
    if hiding == Hiding::Every || hiding == Hiding::Hidden && wb.has_hidden_formulas().unwrap_or(true) {
        super::protection::without_formulas(&mut v);
    }
    v
}

/// Whether an operation runs SQL that someone wrote: refused, like the SQL console, while
/// `--disable-sql` is on (SEC.10).
fn runs_sql(op: &ChangeOp) -> bool {
    matches!(op, ChangeOp::SqlChange { .. } | ChangeOp::CreateTableFromQuery { .. })
}

fn sql_allowed(state: &Shared, op: &ChangeOp) -> Result<()> {
    if runs_sql(op) && !state.config.allow_sql {
        bail!(crate::auth::bad_request("SQL is disabled on this server"));
    }
    Ok(())
}

/// Record what waits to be sent to a linked table's source as a changeset of the person who
/// sends it (`drafts.rs`), checked as an approval will check it. The person's own confirmation
/// follows at once ([`decide`]): nothing goes through an inbox, unless the space's rules ask for
/// more people. `reviewed` is the digest of what the person looked at: when something else waits
/// by now, nothing is recorded.
pub async fn propose_source_edits(state: &Shared, p: &Principal, space: &crate::auth::Space, workbook: &str, link: &str, reviewed: &str) -> Result<Value> {
    if !p.is_person() {
        bail!(crate::auth::forbidden("send changes to a source: only a signed-in person can"));
    }
    let (st, w, l, who, reviewed) = (state.clone(), workbook.to_string(), link.to_string(), p.actor(), reviewed.to_string());
    let (cs, writes_to, source_digest, dropped) = on_workbook(state, workbook, Class::Bulk, move |wb| {
        let link = wb.source_link(&l)?.ok_or_else(|| crate::auth::not_found("no such linked table"))?;
        // In this write job nothing can be typed between the comparison and the change.
        if wb.source_drafts(&link.table)?.digest != reviewed {
            bail!(crate::auth::conflict("what waits changed since you opened it. Look at it again, then send"));
        }
        let op = wb.source_edits(&link.table)?;
        let Some(wt) = super::sources::writeback_for(&st, &w, wb, &op)? else {
            bail!(crate::auth::conflict("write-back is off for this Table; turn it on again to send these changes"));
        };
        // One that was left undecided earlier (a passkey prompt closed, say) is replaced.
        let mut dropped = Vec::new();
        for old in wb.changesets(Some("pending"), Some(&who))? {
            if matches!(&old.op, ChangeOp::SourceEdits { table, .. } if *table == link.table) && wb.set_changeset_state(&old.id, &["pending"], "withdrawn", Some(&who), Some("sent again"))? {
                dropped.push(old.id);
            }
        }
        wb.set_writeback_capture(Some(wt.link.writeback_spec(wt.max_rows())));
        let previewed = wb.preview_change(&who, &op, SAMPLE);
        let digest = wb.take_writeback_rows().map(|r| super::targets::rows_digest(&r));
        wb.set_writeback_capture(None);
        let effect = previewed.map_err(|e| match super::sources::refusal(&e) {
            Some(r) => crate::auth::bad_request(r),
            None => e,
        })?;
        let failed: Vec<String> = effect.failed_checks().map(|c| format!("{:?}", c.name)).collect();
        if !failed.is_empty() {
            bail!(crate::auth::conflict(format!("with these changes the workbook's checks {} fail; nothing was sent", failed.join(", "))));
        }
        let title = format!("Changes to {}", link.qualified());
        let cs = wb.create_changeset(NewChangeset { op: &op, title: &title, rationale: "", proposer: &who, run: None, taint: &[], supersedes: None, operation_id: None }, &effect)?;
        Ok((cs, wt.writes_to(), digest, dropped))
    })
    .await?;
    let (s, w, c, who) = (state.clone(), workbook.to_string(), cs.clone(), p.actor());
    tokio::task::spawn_blocking(move || {
        for id in dropped {
            let _ = s.auth.store.decide_proposal(&id, "withdrawn", &who, None);
        }
        let payload = json!({ "changeset": c.id, "effect": alephgrid_core::changeset::effect_summary(&c.effect), "taint": [], "writes_to": writes_to, "source_digest": source_digest });
        s.auth.store.create_proposal(&c.id, &who, None, &w, "changeset", &c.title, &payload, c.effect.base_revision)
    })
    .await??;
    state.auth.record(p, "source_changes_sent", space, workbook, json!({ "changeset": cs.id, "link": link, "digest": cs.effect.digest }));
    Ok(view(workbook, &cs))
}

/// A send that wrote nothing leaves no changeset waiting.
pub async fn withdraw_source_edits(state: &Shared, p: &Principal, workbook: &str, id: &str, why: &str) {
    let (i, who, r) = (id.to_string(), p.actor(), crate::http::sentence(why));
    let moved = on_workbook(state, workbook, Class::Interactive, move |wb| wb.set_changeset_state(&i, &["pending"], "withdrawn", Some(&who), Some(&r))).await.unwrap_or(false);
    if moved {
        let (s, i, who) = (state.clone(), id.to_string(), p.actor());
        let _ = tokio::task::spawn_blocking(move || s.auth.store.decide_proposal(&i, "withdrawn", &who, None)).await;
        notify(state, workbook, id, "withdrawn");
    }
}

/// Preview an agent's operation and record it as a pending changeset.
pub async fn propose(state: &Shared, conn: &AgentConnection, workbook: &str, p: Proposal) -> Result<Value> {
    if matches!(p.op, ChangeOp::SourceEdits { .. }) {
        bail!(crate::auth::forbidden("send changes to a source: only a person can"));
    }
    sql_allowed(state, &p.op)?;
    // A proposal adds data (its preview writes copies too): not past the size limit (SEC.11).
    state.check_workbook_size(workbook)?;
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
    // The run it belongs to: the agent's label, or the session's run id, so a person can revert
    // a whole run (`revert_run`).
    // Runs live in the control database, so the run id is the same on every node.
    let run_label = {
        let (s, c, l) = (state.clone(), conn.id.clone(), p.run.clone());
        Some(tokio::task::spawn_blocking(move || super::runs::touch(&s.auth.store, &c, l.as_deref())).await?)
    };
    let (title, rationale, op_id, supersedes, run, taint) = (p.title.trim().to_string(), p.rationale.clone(), p.operation_id.clone(), p.supersedes.clone(), run_label, p.taint.clone());
    let who = proposer.clone();
    // The space's approval rules (control database), asked once the effect is known.
    let rules = {
        let (s, sp) = (state.clone(), conn.space_id.clone());
        tokio::task::spawn_blocking(move || policy::rules(&s.auth.store, &sp)).await??.rules
    };
    let rules_after = rules.clone();
    let space_id = conn.space_id.clone();
    // Earned trust (G2): the space's guard, with the workbook's latest outcomes counted first.
    super::trust::drain(state, &conn.space_id, workbook).await;
    let trust_policy = {
        let (s, sp) = (state.clone(), conn.space_id.clone());
        tokio::task::spawn_blocking(move || super::trust::policy(&s.auth.store, &sp)).await??
    };
    // The run's reads of this workbook: the evidence this change relies on (F1) and the rows
    // it read (read proof, I1). The connection's exposure budgets for this workbook (F3) and
    // the amounts the space's approval rules ask about: their valuations run in the preview,
    // the rules' last, so a rule naming a missing column cannot spoil a budget's valuation.
    let (run_id, premises, dropped, valuations, reads) = {
        let (s, c, r, w, sp) = (state.clone(), conn.id.clone(), run.clone().unwrap_or_default(), workbook.to_string(), conn.space_id.clone());
        type Loaded = (String, Vec<alephgrid_core::Premise>, usize, Vec<alephgrid_core::Valuation>, super::readproof::RunReads);
        tokio::task::spawn_blocking(move || -> Result<Loaded> {
            let (premises, dropped) = super::premises::for_proposal(&s, &c, &r, &w)?;
            let owners = s.auth.store.agent(&c)?.map(|(a, _)| super::exposure::owners(&a)).unwrap_or_else(|| vec![c.clone()]);
            let budgets = super::exposure::budgets_of(&s.auth.store, &owners)?;
            let reads = super::readproof::for_proposal(&s.auth.store, &c, &r, &w)?;
            let mut valuations = super::exposure::valuations(&budgets, &w);
            valuations.extend(policy::amount_valuations(&policy::rules(&s.auth.store, &sp)?.rules));
            Ok((r, premises, dropped, valuations, reads))
        })
        .await??
    };
    // Rows the agent cites must be rows its run read.
    let cited = super::readproof::cite(&reads.scope, &p.because);
    super::readproof::refuse_unread_citations(&cited)?;
    let _ = &run_id;
    let (st, label, wb_id, sp_id) = (state.clone(), conn.max_label, workbook.to_string(), conn.space_id.clone());
    // Whose budgets count: the connection's and the person it acts for (F3).
    let owners = super::exposure::owners(conn);
    type Proposed = (Changeset, Option<(policy::PolicyRule, u64, Value)>, Vec<super::exposure::ExposureLine>, bool, Option<Changeset>, Option<String>, Option<(String, String)>, Option<String>);
    let (cs, auto, exposure, numbers, superseded, contested, writes_to, auto_attempt) = on_workbook(state, workbook, Class::Bulk, move |wb| -> Result<Proposed> {
        // A revision supersedes a changeset of the same connection; any other is not found.
        let prev = match supersedes.as_deref() {
            Some(id) => Some(wb.changeset(id)?.filter(|c| c.proposer == who).ok_or_else(|| crate::auth::not_found("supersedes names no changeset of this connection"))?),
            None => None,
        };
        let batch = matches!(op, ChangeOp::Batch { .. });
        // An agent working on the sheet moves its own evidence with every change it makes; a
        // batch is held to the cells and rows it touches instead (its digest). One that was
        // applied under this operation id is not recorded as well.
        let premises = if batch { Vec::new() } else { premises };
        if let (true, Some(id)) = (batch, &op_id) {
            if wb.agent_changed(&who, id)? {
                bail!(crate::auth::conflict("this operation_id was applied already"));
            }
        }
        // Evidence that moved since it was read refuses the proposal: nothing is recorded.
        let premises = super::premises::at_proposal(&st, &wb_id, wb, &premises)?;
        // Amounts may be named to the agent only when nothing is masked for it, column or cell.
        let numbers = {
            let r = wb.reader()?;
            r.masking_for(label)?.is_empty() && !r.sheet_ranges_masked(label)?
        };
        // A linked table with write-back on (E2): the preview also collects every row the
        // change would write to the source, so the source's rules refuse it here, not later.
        let writeback = super::sources::writeback_for(&st, &wb_id, wb, &op)?;
        if let Some(w) = &writeback {
            wb.set_writeback_capture(Some(w.link.writeback_spec(w.max_rows())));
        }
        // The read proof: its root joins the digest inputs, and the capture names rows the
        // change touches that the run never read.
        wb.set_read_scope(Some(reads.scope.clone()));
        let previewed = wb.preview_change_measured(&who, &op, SAMPLE, &valuations);
        wb.set_read_scope(None);
        // The digest of exactly the rows it would write there (targets.rs): the apply writes
        // only rows with this digest.
        let source_digest = wb.take_writeback_rows().map(|r| super::targets::rows_digest(&r));
        wb.set_writeback_capture(None);
        let writes_to = writeback.as_ref().map(|w| (w.writes_to(), source_digest.unwrap_or_default()));
        let mut effect = previewed.map_err(|e| match super::sources::refusal(&e) {
            Some(r) => crate::auth::bad_request(r),
            None => e,
        })?;
        effect.premises = premises;
        effect.reads = Some(reads.proof(effect.reads.take(), cited.clone()));
        let touched: u64 = effect.tables.iter().map(|t| t.inserted + t.updated + t.deleted).sum();
        if touched > MAX_ROWS {
            bail!(crate::auth::bad_request(format!("this change touches {touched} rows; split it into changesets of at most {MAX_ROWS}")));
        }
        if touched == 0 && effect.tables.iter().all(|t| !t.created) && effect.sheet_effect.as_ref().is_none_or(|e| e.is_empty()) {
            bail!(crate::auth::bad_request("this change would change nothing; check its conditions"));
        }
        let draft = Changeset {
            id: String::new(), op: op.clone(), title: title.clone(), rationale: rationale.clone(), proposer: who.clone(), run: run.clone(), effect: effect.clone(),
            taint: taint.clone(), state: "pending".into(), reason: None, decided_by: None, decided_at: None, applied_revision: None, supersedes: None, operation_id: None, created_at: 0,
        };
        let facts = policy::facts_for(&st.auth.store, &space_id, &wb_id, &draft, &rules)?;
        let route = policy::route(&rules, &facts);
        if let (Some(RuleAction::Block), Some(r)) = (route.action(), &route.rule) {
            let unread = effect.reads.as_ref().map(|p| p.unread_count()).unwrap_or(0);
            let why = if r.when.unread_rows == Some(true) && unread > 0 { format!(" (it changes {unread} row{} this run never read)", if unread == 1 { "" } else { "s" }) } else { String::new() };
            bail!(crate::auth::bad_request(format!("the space's approval rule {:?} refuses this change{why}; nothing was recorded", r.name)));
        }
        // What an automatic approval relied on: the rule's bar and the records that met it.
        let relied = json!({ "trust": route.rule.as_ref().and_then(|r| r.trust.clone()), "records": facts.records });
        // The overwrite guard: refuse here, or say what a reviewer sees as contested.
        let contested = super::trust::guard(&st.auth.store, &trust_policy, &wb_id, &who, &effect.overwrites)?;
        let superseded = prev.filter(|c| matches!(c.state.as_str(), "pending" | "stale"));
        // Exposure budgets (F3): checked and reserved in the control database, in one
        // transaction, before the changeset is recorded; a `refuse` budget past its limit
        // refuses the proposal.
        let provisional = format!("res-{}", crate::auth::random_id());
        let exposure = super::exposure::reserve_all(&st.auth.store, &owners, &wb_id, &provisional, &effect, numbers)?;
        let cs = match wb.create_changeset(
            NewChangeset { op: &op, title: &title, rationale: &rationale, proposer: &who, run: run.as_deref(), taint: &taint, supersedes: supersedes.as_deref(), operation_id: op_id.as_deref() },
            &effect,
        ) {
            Ok(cs) => cs,
            Err(e) => {
                super::exposure::release(&st.auth.store, &provisional);
                return Err(e);
            }
        };
        if !exposure.is_empty() {
            super::exposure::bind(&st.auth.store, &provisional, &cs.id)?;
        }
        // Automatic approval (bounded by the rule, see policy.rs): the same apply a person's
        // approval runs, decided by the rule. A retry with the same operation id finds the
        // changeset already decided and leaves it. A change past an exposure budget waits for
        // people.
        // A change written back to a source is always decided by a person (E2).
        // So is a batch: what may apply without a person was decided in direct.rs.
        let over = exposure.iter().any(|l| l.over) || writes_to.is_some() || batch;
        if let (Some(RuleAction::AutoApprove), Some(r), "pending", false) = (route.action(), route.rule, cs.state.as_str(), over) {
            let decider = format!("policy:{}", r.id);
            // The intent first, as for a person's approval (intents.rs); the guard lives as long
            // as this job.
            let (attempt, _running) = match super::intents::begin(&st, &wb_id, &cs.id, "apply", Some(&sp_id), &decider, Some(&cs.effect.digest)) {
                Ok((a, g)) => (Some(a), Some(g)),
                Err(_) => (None, None),
            };
            if attempt.is_none() {
                return Ok((cs, None, exposure, numbers, superseded, contested, writes_to, None));
            }
            return match wb.apply_changeset(&cs.id, &decider) {
                Ok(Ok((applied, c))) => Ok((applied, Some((r, c.revision, relied)), exposure, numbers, superseded, contested, writes_to, attempt)),
                Ok(Err(_)) | Err(_) => Ok((wb.changeset(&cs.id)?.ok_or_else(|| anyhow!("changeset vanished"))?, None, exposure, numbers, superseded, contested, writes_to, attempt)),
            };
        }
        Ok((cs, None, exposure, numbers, superseded, contested, writes_to, None))
    })
    .await?;
    // The changeset it revises leaves the inbox too, and counts as superseded (G2).
    if let Some(prev) = &superseded {
        let (s, i, by) = (state.clone(), prev.id.clone(), proposer.clone());
        let r = json!({ "reason": "revised", "superseded_by": cs.id });
        let _ = tokio::task::spawn_blocking(move || s.auth.store.decide_proposal(&i, "withdrawn", &by, Some(&r))).await;
        super::trust::label_changeset(state, &conn.space_id, workbook, prev, "superseded");
        notify(state, workbook, &prev.id, "withdrawn");
    }
    // The inbox index (control database).
    {
        let (s, c, w, cs2, wt) = (state.clone(), conn.id.clone(), workbook.to_string(), cs.clone(), writes_to.clone());
        let op_id = p.operation_id.clone();
        tokio::task::spawn_blocking(move || {
            // The inbox draws from this: what it writes and what it read (premise links between
            // pending changesets), what it moves, and the source it writes to.
            let read: std::collections::BTreeSet<String> = cs2.effect.premises.iter().flat_map(|p| p.tables.iter().map(|t| t.table.to_lowercase())).collect();
            let figures: Vec<Value> = cs2.effect.figures.iter().filter_map(|f| Some(json!({ "name": f.name, "unit": f.unit, "delta": f.delta()?, "before": f.before }))).collect();
            let payload = json!({ "changeset": cs2.id, "effect": alephgrid_core::changeset::effect_summary(&cs2.effect), "taint": cs2.taint, "premise_tables": read, "figures": figures, "supersedes": cs2.supersedes,
                                   "writes_to": wt.as_ref().map(|w| w.0.clone()), "source_digest": wt.as_ref().map(|w| w.1.clone()), "run": cs2.run });
            s.auth.store.create_proposal(&cs2.id, &c, op_id.as_deref(), &w, "changeset", &cs2.title, &payload, cs2.effect.base_revision)
        })
        .await??;
    }
    if cs.state != "pending" {
        // Decided at proposal by an automatic rule (applied, or stale or failed on the way).
        let (s, i, by, st, r) = (state.clone(), cs.id.clone(), cs.decided_by.clone().unwrap_or_default(), cs.state.clone(), json!({ "reason": cs.reason }));
        let _ = tokio::task::spawn_blocking(move || s.auth.store.decide_proposal(&i, &st, &by, Some(&r))).await;
    }
    let mut auto_receipt = None;
    if cs.state == "applied" {
        super::trust::label_changeset(state, &conn.space_id, workbook, &cs, "approved");
    }
    if let Some((rule, revision, relied)) = &auto {
        if let Ok(h) = state.get(workbook) {
            let _ = h.events.send(crate::ws::Event::TablesChanged { origin: 0, revision: *revision });
        }
        auto_receipt = state.auth.receipt(
            "change",
            Some(&conn.space_id),
            Some(workbook),
            &format!("policy:{}", rule.id),
            json!({ "changeset": cs.id, "state": cs.state, "proposer": proposer, "auto_approved": true,
                    "decided_by": { "policy": { "rule": rule.id, "name": rule.name, "digest": rule.digest(), "space": conn.space_id } },
                    // Approved in advance for an agent that earned it: the bar and its records.
                    "earned_trust": relied,
                    "base_revision": cs.effect.base_revision, "applied_revision": revision, "digest": cs.effect.digest,
                    "tables": alephgrid_core::changeset::effect_summary(&cs.effect), "op": cs.op,
                    "premises_digest": super::premises::premises_digest(&cs.effect.premises), "figures": cs.effect.figures, "exposure": exposure,
                    "read_root": cs.effect.reads.as_ref().map(|r| r.root.clone()), "reads": cs.effect.reads.as_ref().map(|r| r.leaves.len()),
                    "replay": "the effect digest and the stored op; revert within retention" }),
        );
    }
    if let Some(a) = auto_attempt {
        let (s, st, seq) = (state.clone(), cs.state.clone(), auto_receipt.as_ref().map(|r| r.seq));
        let _ = tokio::task::spawn_blocking(move || super::intents::settle(&s, &a, &st, None, seq)).await;
    }
    notify(state, workbook, &cs.id, &cs.state);
    super::plane::changeset_event(state, workbook, &cs.id, &cs.state, Some(&cs.title), Some(&alephgrid_core::changeset::effect_summary(&cs.effect)));
    let mut v = view(workbook, &cs);
    if !exposure.is_empty() {
        v["exposure"] = super::exposure::for_agent(&exposure, numbers);
    }
    if dropped > 0 {
        v["premises_note"] = json!(format!("This run read more than {} things in this workbook; only the newest {} are this change's evidence.", alephgrid_core::premises::MAX_PREMISES, alephgrid_core::premises::MAX_PREMISES));
    }
    if let Some((rule, _, _)) = &auto {
        v["policy"] = json!({ "rule": { "id": rule.id, "name": rule.name, "action": rule.action, "digest": rule.digest() }, "auto_approved": true });
        if let Some(r) = &auto_receipt {
            v["receipt"] = json!({ "seq": r.seq, "hash": r.hash, "kid": r.kid });
        }
        v["note"] = json!(format!("Applied at once: the space's rule {:?} approves changes like this one automatically. A person can still revert it.", rule.name));
        return Ok(v);
    }
    // Sampled sign-off (G1): the effect digest is fixed now, so the seed is made, committed to
    // in the ledger, and the sample drawn. The agent learns only its size.
    let route = {
        let (s, sp, w, c, rl) = (state.clone(), conn.space_id.clone(), workbook.to_string(), cs.clone(), rules_after.clone());
        let f = tokio::task::spawn_blocking(move || policy::facts_for(&s.auth.store, &sp, &w, &c, &rl)).await??;
        policy::route(&rules_after, &f)
    };
    if let (Some(terms), Some(rule), "pending") = (super::sampling::required(&route, &cs), route.rule.clone(), cs.state.as_str()) {
        match super::sampling::ensure(state, &conn.space_id, workbook, &cs, &rule, &terms).await {
            Ok(rec) => v["sample"] = super::sampling::agent_view(rec.draw.rows.len() as u64),
            Err(e) => {
                tracing::warn!("drawing the sample of changeset {}: {e:#}", cs.id);
                v["sample"] = super::sampling::agent_view(terms.planned());
            }
        }
    }
    let failed: Vec<&str> = cs.effect.failed_checks().map(|c| c.name.as_str()).collect();
    let over: Vec<String> = exposure.iter().filter(|l| l.over).map(|l| super::exposure::over_sentence(l, numbers)).collect();
    let note = if !over.is_empty() && failed.is_empty() {
        format!("Nothing has changed. It is recorded, but it cannot be approved while {}. Make it smaller, or wait for the budget's window to move on.", over.join("; and "))
    } else if failed.is_empty() {
        "Nothing has changed. A person reviews this changeset at review_link and approves or rejects it; check with changeset_status.".to_string()
    } else {
        format!(
            "Nothing has changed. With this change the workbook's checks {} fail (see checks), so it cannot be approved as it is. Fix the change and propose it again with supersedes.",
            failed.iter().map(|n| format!("{n:?}")).collect::<Vec<_>>().join(", ")
        )
    };
    // Rows it changes that its run never read (read proof): the reviewer sees them.
    let unread = cs.effect.reads.as_ref().map(|r| r.unread_count()).unwrap_or(0);
    let note = if unread > 0 {
        format!("{note} It updates or deletes {unread} row{} this run never read; a reviewer sees which (reads.unread), and some spaces refuse such changes.", if unread == 1 { "" } else { "s" })
    } else {
        note
    };
    let note = match writes_to.as_ref().map(|w| &w.0) {
        Some(w) => {
            v["writes_to"] = json!(w);
            format!("{note} Approving it writes the change to {w} first, each row only if it is still as the preview saw it.")
        }
        None => note,
    };
    v["note"] = json!(match &contested {
        Some(c) => format!("{note} {c}"),
        None => note,
    });
    Ok(v)
}

/// The changeset, if the agent proposed it.
pub async fn status(state: &Shared, conn: &AgentConnection, workbook: &str, id: &str) -> Result<Value> {
    let (who, id2) = (proposer_of(conn), id.to_string());
    let w = workbook.to_string();
    let (mut v, cs) = on_workbook(state, workbook, Class::Interactive, move |wb| {
        let cs = wb.changeset(&id2)?.filter(|c| c.proposer == who).ok_or_else(|| crate::auth::not_found("no such changeset"))?;
        Ok((view_for_readers(wb, &w, &cs, Hiding::Hidden), cs))
    })
    .await?;
    // Outcome unknown (intents.rs): agents must not propose it again; nothing is resent.
    if cs.state == "unknown" {
        v["note"] = json!("Outcome unknown: a person approved this change, and whether it reached its source is not known yet. Do not propose it again: it is never sent again automatically, and the server settles it within minutes. Check changeset_status again later.");
    }
    // How it is approved: the rule that applies and the approvals so far (B3).
    if cs.state == "pending" {
        let (s, sp, w, c) = (state.clone(), conn.space_id.clone(), workbook.to_string(), cs.clone());
        if let Ok(Ok(mut pv)) = tokio::task::spawn_blocking(move || routes::policy_view(&s, &sp, &w, &c)).await {
            // Agents see how many people approved and with which role, not who.
            if let Some(list) = pv["approvals"].as_array_mut() {
                for a in list.iter_mut() {
                    if let Some(o) = a.as_object_mut() {
                        o.remove("name");
                        o.remove("approver");
                    }
                }
            }
            v["policy"] = pv;
        }
        let (s, sp, w, c) = (state.clone(), conn.space_id.clone(), workbook.to_string(), cs.clone());
        if let Ok(Ok(route)) = tokio::task::spawn_blocking(move || -> Result<Route> {
            let rules = policy::rules(&s.auth.store, &sp)?.rules;
            Ok(policy::route(&rules, &policy::facts_for(&s.auth.store, &sp, &w, &c, &rules)?))
        })
        .await
        {
            if let Some(terms) = super::sampling::required(&route, &cs) {
                v["sample"] = super::sampling::agent_view(terms.planned());
            }
        }
    }
    Ok(v)
}

/// Changesets in a workbook: all of them for people, the agent's own for agents.
pub async fn list(state: &Shared, workbook: &str, proposer: Option<String>, filter: Option<String>, hiding: Hiding) -> Result<Value> {
    let w = workbook.to_string();
    on_workbook(state, workbook, Class::Interactive, move |wb| {
        let all = wb.changesets(filter.as_deref(), proposer.as_deref())?;
        Ok(json!(all.iter().map(|c| view_for_readers(wb, &w, c, hiding)).collect::<Vec<_>>()))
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
pub async fn decide_signed(state: &Shared, p: &Principal, headers: &axum::http::HeaderMap, workbook: &str, id: &str, approve: bool, comment: Option<String>, assertion: Option<crate::auth::passkeys::Assertion>, full_review: bool) -> Result<Value> {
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
    let mut v = decide_inner(state, p, workbook, id, approve, comment, signed.as_ref().map(|(_, d)| d.clone()), full_review).await?;
    if let Some((sig, _)) = signed {
        state.auth.receipt("decision", None, Some(workbook), &p.actor(), json!({ "changeset": id, "approve": approve, "passkey_assertion": sig, "digest": v["digest"] }));
        v["passkey_signed"] = json!(true);
    }
    Ok(v)
}

/// A person approves or rejects a pending changeset.
pub async fn decide(state: &Shared, p: &Principal, workbook: &str, id: &str, approve: bool, comment: Option<String>) -> Result<Value> {
    decide_inner(state, p, workbook, id, approve, comment, None, false).await
}

/// `signed`: the effect digest the person's passkey signed, when it did. `full_review`: the
/// person confirms they checked every row, when a sample asks for that (G1).
#[allow(clippy::too_many_arguments)]
async fn decide_inner(state: &Shared, p: &Principal, workbook: &str, id: &str, approve: bool, comment: Option<String>, signed: Option<String>, full_review: bool) -> Result<Value> {
    let passkey = signed.is_some();
    if !p.is_person() {
        bail!(crate::auth::forbidden("decide on changesets: only a signed-in person can"));
    }
    let (s, pp, w) = (state.clone(), p.clone(), workbook.to_string());
    let (space, role) = tokio::task::spawn_blocking(move || -> Result<(crate::auth::Space, SpaceRole)> {
        let decided = s.require_workbook(&pp, &w, Cap::Decide)?;
        if !passkey {
            s.auth.require_recent_auth(&pp, "decide on changesets")?;
        }
        Ok(decided)
    })
    .await??;
    let actor = p.actor();
    let w = workbook.to_string();
    let (id2, a2) = (id.to_string(), actor.clone());
    // The changeset as the person decides on it: who proposed it (separation of duties), the
    // effect, and the facts the space's rules match on.
    let current = on_workbook(state, workbook, Class::Interactive, move |wb| wb.changeset(&id2)?.ok_or_else(|| crate::auth::not_found("no such changeset"))).await?;
    // Approving runs the proposed SQL (proposed before SQL was turned off, say).
    if approve {
        sql_allowed(state, &current.op)?;
    }
    let (proposer, reviewed) = (current.proposer.clone(), current.effect.digest.clone());
    // The decision as the owner receives it (EA.9.1): what a passkey signed, else what the
    // person was shown now.
    let grant = {
        let (s, pp, c, d) = (state.clone(), p.clone(), id.to_string(), signed.unwrap_or(reviewed));
        tokio::task::spawn_blocking(move || super::grant::Grant::decision(&s, &pp, &c, &d, passkey)).await??
    };
    let decided_by = serde_json::to_value(grant.decided_by())?;
    // What several people typed is sent by one of them: each of them made this change.
    let typed = matches!(&current.op, ChangeOp::SourceEdits { authors, .. } if authors.contains(&actor));
    let separation = {
        let (s, pr, pp) = (state.clone(), proposer.clone(), p.clone());
        tokio::task::spawn_blocking(move || -> Result<&'static str> {
            let person = pr.strip_prefix("agent:").and_then(|c| s.auth.store.agent(c).ok().flatten()).and_then(|(c, _)| c.on_behalf_of);
            Ok(match (&pp, person) {
                (Principal::Local, _) => "none (local mode)",
                (Principal::User { user, .. }, Some(u)) if user.id == u => "self",
                // What the person typed themselves (drafts.rs).
                _ if typed || pr == pp.actor() => "own change",
                _ => "another person",
            })
        })
        .await??
    };
    // The space's approval rules (B3), on the facts the changeset carries, its evidence
    // checked again now when a rule asks whether it moved.
    let route = if approve {
        let (s, sp, w, c) = (state.clone(), space.id.clone(), workbook.to_string(), current.clone());
        tokio::task::spawn_blocking(move || -> Result<Route> {
            let rules = policy::rules(&s.auth.store, &sp)?.rules;
            let f = facts_now(&s, &sp, &w, &c, &rules)?;
            Ok(policy::route(&rules, &f))
        })
        .await??
    } else {
        Route { rule: None, skipped: vec![] }
    };
    // Exposure budgets (F3): no approval while the change goes past one of its agent's budgets.
    if approve && current.state == "pending"
        && current.proposer.starts_with("agent:") {
            let (s, w, cs) = (state.clone(), workbook.to_string(), current.clone());
            let lines = tokio::task::spawn_blocking(move || -> Result<Vec<super::exposure::ExposureLine>> {
                let owners = super::exposure::owners_of_proposer(&s.auth.store, &cs.proposer)?;
                super::exposure::lines_all(&s.auth.store, &owners, &w, &cs.effect, &cs.id)
            })
            .await??;
            if let Some(l) = lines.iter().find(|l| l.over) {
                bail!(crate::auth::conflict(format!("{}; it cannot be approved while it is past the budget. Reject it, or ask a space owner to change the budget", super::exposure::over_sentence(l, true))));
            }
        }
    let mut approvals: Vec<Approval> = Vec::new();
    // The sampled check (G1): what the receipt says about it.
    let mut sample_block: Option<Value> = None;
    match (approve, route.action(), &route.rule) {
        (true, Some(RuleAction::Block), Some(r)) => {
            bail!(crate::auth::conflict(format!("the space's approval rule {:?} refuses this change; reject it, or ask an owner to change the rule", r.name)));
        }
        (true, Some(RuleAction::Require), Some(r)) => {
            if separation == "own change" {
                bail!(crate::auth::forbidden(format!("{}: the space's rule {:?} asks another person to approve it. It waits in Review", if proposer == actor { "send this change yourself" } else { "approve a change you typed a part of" }, r.name)));
            }
            if separation == "self" {
                bail!(crate::auth::forbidden(format!("approve this change: the space's rule {:?} needs people other than the one the agent acts for", r.name)));
            }
            let least = r.role.unwrap_or(space.decide_role).max(SpaceRole::Editor);
            if role < least {
                bail!(crate::auth::forbidden(format!("approve this change: the space's rule {:?} needs approvers who are at least {}", r.name, least.as_str())));
            }
            grant.check(&current.id, &current.effect.digest)?;
            if current.state != "pending" {
                bail!(crate::auth::conflict(format!("this changeset is already {}; only a pending one can be approved", current.state)));
            }
            // Read proof (I1): the rule refuses a change to rows its agent never read.
            if r.require_read == Some(true) {
                match current.effect.reads.as_ref() {
                    None => bail!(crate::auth::conflict(format!("the space's rule {:?} approves only changes to rows the agent read, and this change has no read proof; reject it and ask the agent to propose it again", r.name))),
                    Some(p) if p.unread_count() > 0 => {
                        let which = p.unread.iter().map(|u| format!("{} rows of {}", u.rows, u.table)).collect::<Vec<_>>().join(", ");
                        bail!(crate::auth::conflict(format!("the space's rule {:?} approves only changes to rows the agent read; this change touches {which} its run never read. Reject it, or ask the agent to read those rows and propose again", r.name)));
                    }
                    Some(_) => {}
                }
            }
            if super::sampling::required(&route, &current).is_some() {
                let (s, w2, c2) = (state.clone(), workbook.to_string(), id.to_string());
                let rec = tokio::task::spawn_blocking(move || super::sampling::load(&s.auth.store, &w2, &c2)).await??;
                sample_block = Some(super::sampling::gate(rec.as_ref(), &current.effect.digest, full_review)?);
            }
            let mine = Approval { approver: actor.clone(), role, digest: current.effect.digest.clone(), rule: Some(r.id.clone()), at_ms: crate::auth::now_ms() };
            let (s, w2, c2) = (state.clone(), workbook.to_string(), id.to_string());
            let fresh = tokio::task::spawn_blocking(move || -> Result<(bool, Vec<Approval>)> {
                let fresh = policy::approve(&s.auth.store, &w2, &c2, &mine)?;
                Ok((fresh, policy::approvals(&s.auth.store, &w2, &c2, &mine.digest)?))
            })
            .await??;
            approvals = fresh.1;
            let needed = route.needed() as usize;
            if !fresh.0 && approvals.len() < needed {
                bail!(crate::auth::conflict(format!("you already approved this change; it needs {needed} approvals from different people")));
            }
            if approvals.len() < needed {
                // Recorded; nothing applies until the Nth approval.
                let (s, sp, w2, c2, a2, pr) = (state.clone(), space.id.clone(), workbook.to_string(), current.clone(), actor.clone(), proposer.clone());
                let sampled = sample_block.is_some();
                let _ = tokio::task::spawn_blocking(move || {
                    let rows = c2.effect.tables.iter().map(|t| t.inserted + t.updated + t.deleted).sum();
                    super::trust::record_decision(&s.auth.store, &super::trust::Decision { space: &sp, workbook: &w2, changeset: &c2.id, approver: &a2, decision: "approved", proposer: &pr, rows, created_at: c2.created_at, sampled });
                })
                .await;
                let mut v = view(workbook, &current);
                v["policy"] = route.view(&approvals);
                state.auth.record(p, "changeset_approval_recorded", &space, workbook, json!({ "changeset": id, "rule": r.id, "approvals": approvals.len(), "needed": needed, "digest": current.effect.digest }));
                if let Some(rc) = state.auth.receipt(
                    "decision",
                    Some(&space.id),
                    Some(workbook),
                    &actor,
                    json!({ "changeset": id, "state": "pending", "approval": approvals.len(), "needed": needed, "proposer": proposer, "decided_by": decided_by, "separation": separation,
                            "rule": { "id": r.id, "name": r.name, "digest": r.digest() }, "digest": current.effect.digest, "sample": sample_block,
                            "replay": "an approval of this effect digest; the change applies on the last one" }),
                ) {
                    v["receipt"] = json!({ "seq": rc.seq, "hash": rc.hash, "kid": rc.kid });
                }
                if let Ok(h) = state.get(workbook) {
                    let _ = h.events.send(crate::ws::Event::ChangesetChanged { origin: 0, changeset: id.to_string(), state: "pending".into() });
                }
                v["note"] = json!(format!("Your approval is recorded ({} of {needed}). The change applies when {needed} different people have approved it.", approvals.len()));
                return Ok(v);
            }
        }
        _ => {
            if approve && separation == "self" && !space.allow_self_approval {
                bail!(crate::auth::forbidden("approve a changeset of an agent acting for you: another person decides, unless an owner allows self-approval in this space"));
            }
        }
    }
    let id2 = id.to_string();
    let st = state.clone();
    let rt = tokio::runtime::Handle::current();
    // The intent, before the workbook job (intents.rs): the control side and the workbook
    // cannot commit together, so a crash or a lost request between them is settled from the
    // workbook's own record. A second approval waits while one runs or its outcome is unknown.
    let (attempt, guard) = if approve {
        let (s, w, c, a, sp, d) = (state.clone(), workbook.to_string(), id.to_string(), actor.clone(), space.id.clone(), current.effect.digest.clone());
        let (a, g) = tokio::task::spawn_blocking(move || super::intents::begin(&s, &w, &c, "apply", Some(&sp), &a, Some(&d))).await??;
        (Some(a), Some(g))
    } else {
        (None, None)
    };
    let outcome = on_workbook(state, workbook, Class::Bulk, move |wb| -> Result<(Value, Option<u64>)> {
        // While this lives, the attempt is running here (it goes with the job).
        let _running = guard;
        if approve {
            // The owner's check: exactly the changeset and effect the person decided on.
            let current = wb.changeset(&id2)?.ok_or_else(|| crate::auth::not_found("no such changeset"))?;
            grant.check(&current.id, &current.effect.digest)?;
            // Premise pins (F1): the evidence it relied on is checked again in this write job,
            // just before it applies; evidence that moved makes it stale, nothing is written.
            if current.state == "pending" && super::premises::guard(&st, &w, wb, &current)?.is_some() {
                return Ok((view(&w, &wb.changeset(&id2)?.ok_or_else(|| anyhow!("changeset vanished"))?), None));
            }
            // A linked table with write-back on: the source first, then the workbook (E2).
            match super::writeback::apply(&st, &rt, &w, wb, &id2, grant.actor()) {
                Ok(Ok((cs, c, source))) => {
                    let mut v = view(&w, &cs);
                    if let Some(s) = source {
                        v["writeback"] = s;
                    }
                    Ok((v, Some(c.revision)))
                }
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
    .await;
    let (mut v, revision) = match outcome {
        Ok(o) => o,
        Err(e) => {
            if let Some(a) = &attempt {
                super::intents::settle_error(state, a, &e).await;
            }
            return Err(e);
        }
    };
    if route.rule.is_some() {
        v["policy"] = route.view(&approvals);
    }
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
            // A batch may have changed anything on a sheet.
            let ev = if v["op"]["kind"] == "batch" { crate::ws::Event::Resync { revision: Some(rev) } } else { crate::ws::Event::TablesChanged { origin: 0, revision: rev } };
            let _ = h.events.send(ev);
        }
    }
    notify(state, workbook, id, &cs_state);
    super::plane::changeset_event(state, workbook, id, &cs_state, None, None);
    // Earned trust (G2): what happened to the agent's change.
    match cs_state.as_str() {
        _ if !proposer.starts_with("agent:") => {}
        "applied" => super::trust::label_changeset(state, &space.id, workbook, &current, "approved"),
        "rejected" => super::trust::label_changeset(state, &space.id, workbook, &current, "rejected"),
        _ => {}
    }
    // Approver scorecards: the person's decision, whatever happens to the change later.
    if separation != "own change" && matches!(cs_state.as_str(), "applied" | "rejected") {
        let (s, sp, w2, c2, a2, pr, st2) = (state.clone(), space.id.clone(), workbook.to_string(), current.clone(), actor.clone(), proposer.clone(), cs_state.clone());
        let sampled = sample_block.is_some();
        let _ = tokio::task::spawn_blocking(move || {
            let rows = c2.effect.tables.iter().map(|t| t.inserted + t.updated + t.deleted).sum();
            let decision = if st2 == "applied" { "approved" } else { "rejected" };
            super::trust::record_decision(&s.auth.store, &super::trust::Decision { space: &sp, workbook: &w2, changeset: &c2.id, approver: &a2, decision, proposer: &pr, rows, created_at: c2.created_at, sampled });
        })
        .await;
    }
    let action = match cs_state.as_str() {
        "applied" => "changeset_applied",
        "stale" => "changeset_stale",
        "rejected" => "changeset_rejected",
        _ => "changeset_decided",
    };
    state.auth.record(p, action, &space, workbook, json!({ "changeset": id, "proposer": proposer, "separation": separation, "self_approved": separation == "self", "revision": revision, "digest": v["digest"] }));
    let kind = if cs_state == "applied" { "change" } else { "decision" };
    if sample_block.is_none() && !approve {
        // A rejected change reveals its sample's seed, plan and marks too.
        let (s, w2, c2) = (state.clone(), workbook.to_string(), id.to_string());
        if let Ok(Ok(Some(rec))) = tokio::task::spawn_blocking(move || super::sampling::load(&s.auth.store, &w2, &c2)).await {
            sample_block = Some(super::sampling::receipt_block(&rec, false));
        }
    }
    let receipt = state.auth.receipt(
        kind,
        Some(&space.id),
        Some(workbook),
        &p.actor(),
        json!({ "changeset": id, "state": cs_state, "proposer": proposer, "decided_by": decided_by, "separation": separation, "self_approved": separation == "self",
                "base_revision": v["base_revision"], "applied_revision": revision, "digest": v["digest"], "tables": v["effect"], "op": v["op"], "reason": v["reason"],
                "premises_digest": v["premises_digest"], "figures": v["figures"],
                // The read proof's root (I1): which rows the agent read, committed.
                "read_root": v["reads"]["root"], "reads": v["reads"]["reads"], "unread_rows": v["reads"]["unread"],
                // Written back to a linked table's source (E2): its transaction id there, and the
                // source's own commit evidence in the shape every target shares.
                "source": if v["writeback"].is_null() { Value::Null } else { v["writeback"].clone() },
                "source_evidence": v["writeback"]["source_evidence"].clone(),
                "policy": route.rule.as_ref().map(|r| json!({ "rule": r.id, "name": r.name, "action": r.action, "digest": r.digest() })),
                "approvals": approvals.iter().map(|a| json!({ "approver": a.approver, "role": a.role, "at_ms": a.at_ms })).collect::<Vec<_>>(),
                "sample": sample_block,
                "outcome_unknown": if cs_state == "unknown" { Some(true) } else { None },
                "replay": if cs_state == "applied" { "the effect digest and the stored op; revert within retention" } else if cs_state == "unknown" { "an approval whose result at the source is not known yet; the reconciler settles it" } else { "proof of the decision" } }),
    );
    // The control side is written: settle the intent (an outcome still unknown stays open for
    // the reconciler).
    if let Some(a) = attempt {
        let (s, st, seq) = (state.clone(), cs_state.clone(), receipt.as_ref().map(|r| r.seq));
        let _ = tokio::task::spawn_blocking(move || {
            if st == "unknown" {
                super::intents::mark_unknown(&s, &a, "the connection to the source was lost while it committed");
            } else {
                super::intents::settle(&s, &a, &st, None, seq);
            }
        })
        .await;
    }
    if let Some(r) = receipt {
        v["receipt"] = json!({ "seq": r.seq, "hash": r.hash, "kid": r.kid });
    }
    Ok(v)
}

/// Most changesets one batch approval decides.
pub const MAX_BATCH: usize = 50;

/// What a batch signs: one line `workbook|changeset|digest` per changeset, in the order given.
/// Returns the batch key (it stands for the changeset in the passkey challenge) and the digest
/// over all lines (it stands for the effect digest).
pub fn batch_terms(items: &[(String, String, String)]) -> (String, String) {
    use sha2::{Digest, Sha256};
    let ids = items.iter().map(|(w, c, _)| format!("{w}|{c}")).collect::<Vec<_>>().join("\n");
    let lines = items.iter().map(|(w, c, d)| format!("{w}|{c}|{d}")).collect::<Vec<_>>().join("\n");
    (format!("batch:{}", &alephgrid_auth::hex(&Sha256::digest(ids.as_bytes()))[..16]), alephgrid_auth::hex(&Sha256::digest(lines.as_bytes())))
}

/// The effect digests of `items` (`(workbook, changeset)`), checking the person may decide on
/// every workbook. A workbook they cannot see is "not found", like a missing one.
pub async fn batch_digests(state: &Shared, p: &Principal, items: &[(String, String)]) -> Result<Vec<(String, String, String, u64)>> {
    if items.is_empty() || items.len() > MAX_BATCH {
        bail!(crate::auth::bad_request(format!("approve 1 to {MAX_BATCH} changesets at once")));
    }
    let mut seen = std::collections::BTreeSet::new();
    for it in items {
        if !seen.insert(it.clone()) {
            bail!(crate::auth::bad_request(format!("changeset {} is listed twice", it.1)));
        }
    }
    let workbooks: std::collections::BTreeSet<String> = items.iter().map(|(w, _)| w.clone()).collect();
    for w in &workbooks {
        let (s, pp, w) = (state.clone(), p.clone(), w.clone());
        tokio::task::spawn_blocking(move || s.require_workbook(&pp, &w, Cap::Decide)).await??;
    }
    let mut out = Vec::with_capacity(items.len());
    for (w, c) in items {
        let c2 = c.clone();
        let (digest, created) = on_workbook(state, w, Class::Interactive, move |wb| {
            let cs = wb.changeset(&c2)?.ok_or_else(|| crate::auth::not_found(format!("no such changeset {c2}")))?;
            Ok((cs.effect.digest, cs.created_at))
        })
        .await?;
        out.push((w.clone(), c.clone(), digest, created));
    }
    Ok(out)
}

/// A person approves several pending changesets in one sign-off (docs/TEAMS.md).
/// Each one goes through exactly what a single approval does (rights, separation of
/// duties, the space's rules, tie-out checks, period locks, the digest the person saw) and gets
/// its own receipt. They are decided per workbook in the order they were proposed (workbooks in
/// the order of their oldest changeset); the batch stops at the first one that is refused, goes
/// stale or fails, and says which. A person with a passkey signs the whole list once.
pub async fn approve_batch(state: &Shared, p: &Principal, headers: &axum::http::HeaderMap, items: Vec<(String, String)>, assertion: Option<crate::auth::passkeys::Assertion>) -> Result<Value> {
    if !p.is_person() {
        bail!(crate::auth::forbidden("decide on changesets: only a signed-in person can"));
    }
    let listed = batch_digests(state, p, &items).await?;
    let signed_list: Vec<(String, String, String)> = listed.iter().map(|(w, c, d, _)| (w.clone(), c.clone(), d.clone())).collect();
    let (key, digest) = batch_terms(&signed_list);
    let passkey = {
        let (s, pp) = (state.clone(), p.clone());
        let has = tokio::task::spawn_blocking(move || crate::auth::passkeys::has_passkey(&s, &pp)).await??;
        match (has, assertion) {
            (false, _) => None,
            (true, None) => bail!(crate::auth::Denied::StepUp("decide on changesets: confirm with your passkey".into())),
            (true, Some(a)) => {
                let (s, pp, h, k, d) = (state.clone(), p.clone(), headers.clone(), key.clone(), digest.clone());
                Some(tokio::task::spawn_blocking(move || crate::auth::passkeys::verify_decision(&s, &pp, &h, "batch", &k, &d, true, &a)).await??)
            }
        }
    };
    if passkey.is_none() {
        let (s, pp) = (state.clone(), p.clone());
        tokio::task::spawn_blocking(move || s.auth.require_recent_auth(&pp, "decide on changesets")).await??;
    }
    // Per workbook in the order proposed; workbooks by their oldest changeset.
    let mut order = listed.clone();
    let first: std::collections::BTreeMap<String, u64> = listed.iter().fold(Default::default(), |mut m, (w, _, _, at)| {
        let e = m.entry(w.clone()).or_insert(*at);
        *e = (*e).min(*at);
        m
    });
    order.sort_by(|a, b| (first[&a.0], &a.0, a.3, &a.1).cmp(&(first[&b.0], &b.0, b.3, &b.1)));
    let batch_receipt = passkey.as_ref().and_then(|sig| {
        state.auth.receipt(
            "decision",
            None,
            None,
            &p.actor(),
            json!({ "batch": signed_list.iter().map(|(w, c, d)| json!({ "workbook": w, "changeset": c, "digest": d })).collect::<Vec<_>>(),
                    "batch_key": key, "digest": digest, "approve": true, "passkey_assertion": sig }),
        )
    });
    let mut results = Vec::new();
    let mut stopped: Option<Value> = None;
    for (w, c, d, _) in &order {
        if stopped.is_some() {
            results.push(json!({ "workbook": w, "changeset": c, "state": "not_decided" }));
            continue;
        }
        let signed = passkey.as_ref().map(|_| d.clone());
        match decide_inner(state, p, w, c, true, None, signed, false).await {
            Ok(v) => {
                let st = v["state"].as_str().unwrap_or("").to_string();
                let ok = st == "applied" || st == "pending";
                let r = json!({ "workbook": w, "changeset": c, "title": v["title"], "state": st, "reason": v["reason"], "receipt": v["receipt"], "note": v["note"], "policy": v["policy"] });
                if !ok {
                    stopped = Some(json!({ "workbook": w, "changeset": c, "title": v["title"], "reason": v["reason"].as_str().map(str::to_string).unwrap_or_else(|| format!("it is {st}")) }));
                }
                results.push(r);
            }
            Err(e) => {
                // People read it in the batch report: a sentence, like every refusal they see.
                let reason = crate::http::sentence(&crate::http::ApiError::from(e).1);
                results.push(json!({ "workbook": w, "changeset": c, "state": "refused", "reason": reason }));
                stopped = Some(json!({ "workbook": w, "changeset": c, "reason": reason }));
            }
        }
    }
    let mut v = json!({ "results": results, "stopped": stopped, "digest": digest });
    if let Some(r) = batch_receipt {
        v["receipt"] = json!({ "seq": r.seq, "hash": r.hash, "kid": r.kid });
        v["passkey_signed"] = json!(true);
    }
    Ok(v)
}

/// The three-way revert plan of an applied changeset, for a person (see
/// `writeback::revert_plan`): what a revert takes back and the conflicts per cell.
pub async fn revert_plan(state: &Shared, p: &Principal, workbook: &str, id: &str) -> Result<Value> {
    let (s, pp, w) = (state.clone(), p.clone(), workbook.to_string());
    tokio::task::spawn_blocking(move || s.require_workbook(&pp, &w, Cap::Decide).map(|_| ())).await??;
    let (id2, w, st) = (id.to_string(), workbook.to_string(), state.clone());
    let rt = tokio::runtime::Handle::current();
    let (plan, source) = on_workbook(state, workbook, Class::Interactive, move |wb| super::writeback::revert_plan(&st, &rt, &w, wb, &id2)).await?;
    Ok(json!({ "plan": plan, "source": source }))
}

/// A person takes back an applied changeset. Without `plan_digest`, all of it, refused when
/// later work touched the same rows; with it, by three-way merge, only the rows later work left
/// untouched, exactly as in that plan (here and at its source), and the conflicts stay for a
/// person (the changeset becomes `partly_reverted`).
pub async fn revert(state: &Shared, p: &Principal, workbook: &str, id: &str) -> Result<Value> {
    revert_with(state, p, workbook, id, None).await
}

pub async fn revert_with(state: &Shared, p: &Principal, workbook: &str, id: &str, plan_digest: Option<String>) -> Result<Value> {
    if !p.is_person() {
        bail!(crate::auth::forbidden("revert changesets: only a signed-in person can"));
    }
    let (s, pp, w) = (state.clone(), p.clone(), workbook.to_string());
    let space = tokio::task::spawn_blocking(move || s.require_workbook(&pp, &w, Cap::Decide).map(|(sp, _)| sp)).await??;
    let (id2, a, w, st) = (id.to_string(), p.actor(), workbook.to_string(), state.clone());
    let rt = tokio::runtime::Handle::current();
    // The intent first (intents.rs), as for an approval.
    let (attempt, guard) = {
        let (s, w, c, a, sp) = (state.clone(), workbook.to_string(), id.to_string(), p.actor(), space.id.clone());
        tokio::task::spawn_blocking(move || super::intents::begin(&s, &w, &c, "revert", Some(&sp), &a, None)).await??
    };
    let partial = plan_digest.clone();
    let ran = on_workbook(state, workbook, Class::Bulk, move |wb| {
        let _running = guard;
        // Three-way: the untouched rows only, here and at the source, as in the plan seen.
        if let Some(d) = partial {
            let (cs, plan, source) = super::writeback::revert_partial(&st, &rt, &w, wb, &id2, &a, &d)?;
            let mut v = view(&w, &cs);
            v["revert_plan"] = json!(plan);
            return Ok((v, cs, source));
        }
        // Written to a linked table's source (E2): a compensating change there first.
        if let Some((cs, source)) = super::writeback::revert(&st, &rt, &w, wb, &id2, &a)? {
            return Ok((view(&w, &cs), cs, Some(source)));
        }
        let cs = wb.revert_changeset(&id2, &a)?;
        Ok((view(&w, &cs), cs, None))
    })
    .await;
    let (v, reverted, source) = match ran {
        Ok(r) => r,
        Err(e) => {
            super::intents::settle_error(state, &attempt, &e).await;
            return Err(e);
        }
    };
    let new_state = reverted.state.clone();
    super::trust::label_changeset(state, &space.id, workbook, &reverted, "reverted");
    {
        // Approver scorecards: an approved change that was taken back.
        let (s, w, i) = (state.clone(), workbook.to_string(), id.to_string());
        let _ = tokio::task::spawn_blocking(move || super::trust::later(&s.auth.store, &w, &i, "reverted")).await;
    }
    let (s, i, a, st2) = (state.clone(), id.to_string(), p.actor(), new_state.clone());
    let _ = tokio::task::spawn_blocking(move || s.auth.store.resettle_proposal(&i, &st2, &a, None)).await;
    if let Ok(h) = state.get(workbook) {
        let _ = h.events.send(crate::ws::Event::Resync { revision: None });
    }
    notify(state, workbook, id, &new_state);
    state.auth.record(p, "changeset_reverted", &space, workbook, json!({ "changeset": id, "state": new_state }));
    // A three-way revert names the plan the person saw and what it left for a person.
    let plan = &v["revert_plan"];
    let conflicts = if plan.is_null() {
        Value::Null
    } else {
        json!({ "digest": plan["digest"], "rows": plan["rows"], "untouched": plan["untouched"], "conflicted": plan["conflicted"], "cells": plan["conflicts_total"],
                "sample": plan["conflicts"].as_array().map(|a| a.iter().take(20).cloned().collect::<Vec<_>>()) })
    };
    let receipt = state.auth.receipt(
        "decision",
        Some(&space.id),
        Some(workbook),
        &p.actor(),
        json!({ "changeset": id, "state": new_state, "reverted_by": p.actor(), "applied_revision": v["applied_revision"], "source": source,
                "source_evidence": source.as_ref().map(|s| s["source_evidence"].clone()),
                "three_way": if conflicts.is_null() { None } else { Some(conflicts) } }),
    );
    {
        let (s, seq, st2) = (state.clone(), receipt.as_ref().map(|r| r.seq), new_state.clone());
        let _ = tokio::task::spawn_blocking(move || super::intents::settle(&s, &attempt, &st2, None, seq)).await;
    }
    let mut v = v;
    if let Some(s) = source {
        v["writeback_revert"] = s;
    }
    if let Some(r) = receipt {
        v["revert_receipt"] = json!({ "seq": r.seq, "hash": r.hash, "kid": r.kid });
    }
    Ok(v)
}

// ------------------------------------------------------------------ reverting a whole run

/// One applied changeset of a run, newest first.
struct RunItem {
    workbook: String,
    changeset: String,
    title: String,
    digest: String,
    decided_at: Option<u64>,
    tables: Vec<String>,
    source: Option<String>,
    plan: Option<alephgrid_core::RevertPlan>,
    /// Why no plan could be made (the change can no longer be undone, its table is gone).
    refusal: Option<String>,
}

/// The applied changesets of agent connection `connection`'s run `run` (its label, or the
/// session's run id), in the workbooks `p` may decide on, newest first, each with its
/// three-way revert plan. Found through the inbox index (a connection's newest 200 proposals);
/// the workbook's own record decides what is applied.
async fn run_items(state: &Shared, p: &Principal, connection: &str, run: &str) -> Result<(Vec<RunItem>, Option<String>)> {
    let (s, c, r, pp) = (state.clone(), connection.to_string(), run.to_string(), p.clone());
    #[allow(clippy::type_complexity)]
    let (found, agent) = tokio::task::spawn_blocking(move || -> Result<(Vec<(String, String)>, Option<String>)> {
        let agent = s.auth.store.agent(&c)?.map(|(a, _)| a.name);
        let mut out = Vec::new();
        for prop in s.auth.store.proposals(&c)? {
            if prop.kind != "changeset" || prop.status != "applied" || prop.payload["run"].as_str() != Some(r.as_str()) {
                continue;
            }
            // Workbooks the person cannot decide on are left out, as if they did not exist.
            if s.require_workbook(&pp, &prop.workbook, Cap::Decide).is_err() {
                continue;
            }
            out.push((prop.workbook.clone(), prop.id.clone()));
        }
        Ok((out, agent))
    })
    .await??;
    let mut items = Vec::new();
    for (w, id) in found {
        let (st, w2, id2, r2) = (state.clone(), w.clone(), id.clone(), run.to_string());
        let rt = tokio::runtime::Handle::current();
        let item = on_workbook(state, &w, Class::Interactive, move |wb| -> Result<Option<RunItem>> {
            let Some(cs) = wb.changeset(&id2)? else { return Ok(None) };
            if cs.state != "applied" || cs.run.as_deref() != Some(r2.as_str()) {
                return Ok(None);
            }
            let tables = cs.effect.tables.iter().map(|t| t.table.clone()).collect();
            let (plan, source, refusal) = match super::writeback::revert_plan(&st, &rt, &w2, wb, &id2) {
                Ok((plan, source)) => (Some(plan), source, None),
                Err(e) => (None, None, Some(crate::http::sentence(&crate::http::ApiError::from(e).1))),
            };
            Ok(Some(RunItem { workbook: w2, changeset: cs.id, title: cs.title, digest: cs.effect.digest, decided_at: cs.decided_at, tables, source, plan, refusal }))
        })
        .await;
        match item {
            Ok(Some(i)) => items.push(i),
            Ok(None) => {}
            Err(e) => tracing::debug!("run revert: workbook {w} skipped: {e:#}"),
        }
    }
    items.sort_by(|a, b| b.decided_at.cmp(&a.decided_at).then(b.changeset.cmp(&a.changeset)));
    Ok((items, agent))
}

/// What a run revert's person signs off on: one line per changeset, newest first.
fn run_digest(connection: &str, run: &str, items: &[RunItem]) -> String {
    use sha2::{Digest, Sha256};
    let mut lines = vec![format!("{connection}|{run}")];
    lines.extend(items.iter().map(|i| format!("{}|{}|{}|{}", i.workbook, i.changeset, i.digest, i.plan.as_ref().map(|p| p.digest.as_str()).unwrap_or("-"))));
    alephgrid_auth::hex(&Sha256::digest(lines.join("\n").as_bytes()))
}

fn run_view(connection: &str, agent: Option<&str>, run: &str, items: &[RunItem]) -> Value {
    json!({
        "connection": connection, "agent": agent, "run": run, "digest": run_digest(connection, run, items),
        "items": items.iter().map(|i| json!({
            "workbook": i.workbook, "changeset": i.changeset, "title": i.title, "decided_at": i.decided_at, "tables": i.tables, "source": i.source,
            "conflicts": i.plan.as_ref().map(|p| p.conflicted).unwrap_or(0), "untouched": i.plan.as_ref().map(|p| p.untouched).unwrap_or(0), "refusal": i.refusal,
        })).collect::<Vec<_>>(),
    })
}

/// The plan of reverting a whole agent run (a person who decides): its applied changesets,
/// newest first, with what would conflict.
pub async fn run_plan(state: &Shared, p: &Principal, connection: &str, run: &str) -> Result<Value> {
    if !p.is_person() {
        bail!(crate::auth::forbidden("revert changesets: only a signed-in person can"));
    }
    let (items, agent) = run_items(state, p, connection, run).await?;
    Ok(run_view(connection, agent.as_deref(), run, &items))
}

/// Revert a whole agent run as one reviewed operation: the list the person saw (`digest`), each
/// changeset reverted newest first through the single revert path (its own intent, source
/// write-back and receipt), stopping at the first one with a conflict or a refusal. A
/// `decision` receipt records the run revert and every outcome.
pub async fn revert_run(state: &Shared, p: &Principal, connection: &str, run: &str, digest: &str) -> Result<Value> {
    if !p.is_person() {
        bail!(crate::auth::forbidden("revert changesets: only a signed-in person can"));
    }
    {
        let (s, pp) = (state.clone(), p.clone());
        tokio::task::spawn_blocking(move || s.auth.require_recent_auth(&pp, "revert an agent run")).await??;
    }
    let (items, _) = run_items(state, p, connection, run).await?;
    if items.is_empty() {
        bail!(crate::auth::not_found("nothing of this run is applied in a workbook you decide on"));
    }
    if run_digest(connection, run, &items) != digest {
        bail!(crate::auth::conflict("the run changed since you looked at it (a change was applied, reverted or touched since); nothing was reverted. Look at it again"));
    }
    let mut results = Vec::new();
    let mut stopped: Option<Value> = None;
    for i in &items {
        if stopped.is_some() {
            results.push(json!({ "workbook": i.workbook, "changeset": i.changeset, "title": i.title, "state": "not_reverted" }));
            continue;
        }
        let conflict = match (&i.plan, &i.refusal) {
            (_, Some(why)) => Some(why.clone()),
            (Some(p), None) if p.conflicted > 0 => Some(format!(
                "later work changed {} cells in {} of its rows; revert it on its own page, where its untouched rows can still be taken back",
                p.conflicts_total, p.conflicted
            )),
            _ => None,
        };
        if let Some(reason) = conflict {
            results.push(json!({ "workbook": i.workbook, "changeset": i.changeset, "title": i.title, "state": "conflicts", "reason": reason }));
            stopped = Some(json!({ "workbook": i.workbook, "changeset": i.changeset, "title": i.title, "reason": reason }));
            continue;
        }
        match revert(state, p, &i.workbook, &i.changeset).await {
            Ok(v) => results.push(json!({ "workbook": i.workbook, "changeset": i.changeset, "title": i.title, "state": v["state"], "receipt": v["revert_receipt"] })),
            Err(e) => {
                let reason = crate::http::sentence(&crate::http::ApiError::from(e).1);
                results.push(json!({ "workbook": i.workbook, "changeset": i.changeset, "title": i.title, "state": "refused", "reason": reason }));
                stopped = Some(json!({ "workbook": i.workbook, "changeset": i.changeset, "title": i.title, "reason": reason }));
            }
        }
    }
    let space = {
        let (s, w) = (state.clone(), items[0].workbook.clone());
        tokio::task::spawn_blocking(move || s.workbook_space(&w)).await?.ok()
    };
    let mut v = json!({ "results": results, "stopped": stopped });
    if let Some(r) = state.auth.receipt(
        "decision",
        space.as_deref(),
        None,
        &p.actor(),
        json!({ "action": "run_reverted", "connection": connection, "run": run, "digest": digest, "results": v["results"], "stopped": v["stopped"],
                "replay": "each changeset's own revert receipt; this one records the run revert a person signed off on" }),
    ) {
        v["receipt"] = json!({ "seq": r.seq, "hash": r.hash, "kid": r.kid });
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_run_revert_signs_the_list_newest_first_with_each_plan() {
        let item = |id: &str, plan: Option<&str>| super::RunItem {
            workbook: "w".into(),
            changeset: id.into(),
            title: id.into(),
            digest: format!("d-{id}"),
            decided_at: None,
            tables: vec![],
            source: None,
            plan: plan.map(|d| alephgrid_core::RevertPlan { table: "t".into(), revision: 1, rows: 1, untouched: 1, conflicted: 0, conflicts: vec![], conflicts_total: 0, digest: d.into() }),
            refusal: None,
        };
        let a = super::run_digest("c", "r", &[item("2", Some("p2")), item("1", Some("p1"))]);
        assert_ne!(a, super::run_digest("c", "r", &[item("1", Some("p1")), item("2", Some("p2"))]), "the order is signed");
        assert_ne!(a, super::run_digest("c", "r", &[item("2", Some("other")), item("1", Some("p1"))]), "each plan is signed");
        assert_ne!(a, super::run_digest("c", "other run", &[item("2", Some("p2")), item("1", Some("p1"))]));
    }

    #[test]
    fn a_batch_signs_every_changeset_and_its_digest_in_order() {
        let list = |d2: &str| vec![("w".to_string(), "c1".to_string(), "d1".to_string()), ("w".to_string(), "c2".to_string(), d2.to_string())];
        let (key, digest) = super::batch_terms(&list("d2"));
        let (key2, digest2) = super::batch_terms(&list("d3"));
        assert_eq!(key, key2, "the key names the changesets");
        assert_ne!(digest, digest2, "the digest covers every effect digest");
        let mut swapped = list("d2");
        swapped.swap(0, 1);
        assert_ne!(super::batch_terms(&swapped).1, digest);
    }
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
        let hiding = crate::http::blocking(move || {
            let (_, role) = s.require_workbook(&pp, &w, Cap::View)?;
            s.hiding_from(&pp, &w, role)
        })
        .await?;
        Ok(Json(super::list(&state, &id, None, q.state, hiding).await?))
    }

    /// `GET /api/workbooks/{id}/changesets/{changeset}`, with the approval rule that applies
    /// now and the approvals so far.
    pub async fn get(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, cs)): Path<(String, String)>) -> ApiResult<Json<Value>> {
        let (s, pp, w) = (state.clone(), p.clone(), id.clone());
        let (space, hiding) = crate::http::blocking(move || {
            let (space, role) = s.require_workbook(&pp, &w, Cap::View)?;
            let hiding = s.hiding_from(&pp, &w, role)?;
            Ok((space, hiding))
        })
        .await?;
        let w = id.clone();
        let (mut v, c, link, revision) = super::on_workbook(&state, &id, crate::sched::Class::Interactive, move |wb| {
            let c = wb.changeset(&cs)?.ok_or_else(|| crate::auth::not_found("no such changeset"))?;
            let link = super::super::sources::linked_target(wb, &c.op).ok().flatten();
            Ok((super::view_for_readers(wb, &w, &c, hiding), c, link, wb.revision()?))
        })
        .await?;
        // A linked table (E2): whether approving writes to its source, or what was written.
        let (s, w, c2) = (state.clone(), id.clone(), c.clone());
        if let Ok(wv) = crate::http::blocking(move || super::super::writeback::review_view(&s, &w, link.as_ref(), &c2)).await {
            if !wv.is_null() {
                v["writeback"] = wv;
            }
        }
        // An apply or revert that is running, or whose outcome is unknown (intents.rs):
        // approving and reverting wait until it is settled.
        let (s, w, i) = (state.clone(), id.clone(), c.id.clone());
        if let Ok(Some(o)) = crate::http::blocking(move || super::super::intents::open_for(&s, &w, &i)).await {
            v["in_flight"] = o;
        }
        let (s, w, sp, c2) = (state.clone(), id.clone(), space.id.clone(), c.clone());
        let policy = crate::http::blocking(move || policy_view(&s, &sp, &w, &c2)).await;
        if let Ok(pv) = policy {
            v["policy"] = pv;
        }
        // The receipt of an applied change (and of its revert), so the review page shows its
        // number after a reload too.
        if matches!(c.state.as_str(), "applied" | "reverted") {
            let (s, w, i, reverted) = (state.clone(), id.clone(), c.id.clone(), c.state == "reverted");
            let found = crate::http::blocking(move || -> anyhow::Result<_> {
                let applied = super::super::ledger::changeset_receipt(&s.auth.store, &w, &i, "change", None)?;
                let revert = if reverted { super::super::ledger::changeset_receipt(&s.auth.store, &w, &i, "decision", Some("\"state\":\"reverted\""))? } else { None };
                Ok((applied, revert))
            })
            .await;
            if let Ok((applied, revert)) = found {
                if let Some((seq, hash, kid)) = applied {
                    v["receipt"] = json!({ "seq": seq, "hash": hash, "kid": kid });
                }
                if let Some((seq, hash, kid)) = revert {
                    v["revert_receipt"] = json!({ "seq": seq, "hash": hash, "kid": kid });
                }
            }
        }
        // Earned trust (G2): the proposer's record on what it writes, and what it overwrites.
        super::super::trust::drain(&state, &space.id, &id).await;
        let (s, w, sp, c2) = (state.clone(), id.clone(), space.id.clone(), c.clone());
        if let Ok(tv) = crate::http::blocking(move || super::super::trust::review_view(&s.auth.store, &sp, &w, &c2)).await {
            v["trust"] = tv;
        }
        // Sampled sign-off (G1): people see the sampled rows; everyone sees the seed once decided.
        let (s, w, sp, c2, person) = (state.clone(), id.clone(), space.id.clone(), c.clone(), p.is_person());
        if let Ok(sv) = crate::http::blocking(move || sample_view(&s, &sp, &w, &c2, person)).await {
            if !sv.is_null() {
                v["sample"] = sv;
            }
        }
        let c = std::sync::Arc::new(c);
        // While it waits: its evidence checked against the data now (F1). When the data cannot be
        // read, the page says so at each premise.
        if c.state == "pending" && !c.effect.premises.is_empty() {
            let (s, w, c2) = (state.clone(), id.clone(), c.clone());
            let premises = crate::http::blocking(move || {
                let mut list = c2.effect.premises.clone();
                let read = s.get(&w).and_then(|h| h.read_blocking(super::super::premises::read_for(&s), |r| Ok(super::super::premises::evaluate(&s, &w, r, &list))));
                let checks = read.unwrap_or_else(|e| super::super::premises::unchecked(&list, revision, &e));
                for (p, ch) in list.iter_mut().zip(checks) {
                    p.check = Some(ch);
                }
                Ok(super::super::premises::view_for_people(&list))
            });
            if let Ok(p) = premises.await {
                v["premises"] = p;
            }
        }
        // And what it does to its agent's exposure budgets now (F3). Needs no reader.
        if matches!(c.state.as_str(), "pending" | "applied") && c.proposer.starts_with("agent:") {
            let (s, w, c2) = (state.clone(), id.clone(), c.clone());
            let exposure = crate::http::blocking(move || {
                let owners = super::super::exposure::owners_of_proposer(&s.auth.store, &c2.proposer)?;
                Ok(json!(super::super::exposure::lines_all(&s.auth.store, &owners, &w, &c2.effect, &c2.id)?))
            });
            if let Ok(e) = exposure.await {
                v["exposure"] = e;
            }
        }
        Ok(Json(with_names(&state, v).await))
    }

    /// The sample of `c`, if it has one or needs one (null otherwise).
    pub(crate) fn sample_view(state: &Shared, space: &str, workbook: &str, c: &alephgrid_core::Changeset, person: bool) -> anyhow::Result<Value> {
        let decided = !matches!(c.state.as_str(), "pending" | "stale");
        if let Some(r) = super::super::sampling::load(&state.auth.store, workbook, &c.id)?.filter(|r| r.digest == c.effect.digest) {
            return Ok(super::super::sampling::view(&r, person || decided, decided));
        }
        if c.state == "pending" {
            let rules = super::policy::rules(&state.auth.store, space)?.rules;
            let f = super::policy::facts_for(&state.auth.store, space, workbook, c, &rules)?;
            if let Some(t) = super::super::sampling::required(&super::policy::route(&rules, &f), c) {
                return Ok(super::super::sampling::pending_view(&t));
            }
        }
        Ok(Value::Null)
    }

    /// The rule that applies to `c` now, the approvals so far, with approvers' names.
    pub(crate) fn policy_view(state: &Shared, space: &str, workbook: &str, c: &alephgrid_core::Changeset) -> anyhow::Result<Value> {
        let rules = super::policy::rules(&state.auth.store, space)?.rules;
        let route = super::policy::route(&rules, &super::facts_to_show(state, space, workbook, c, &rules)?);
        let approvals = super::policy::approvals(&state.auth.store, workbook, &c.id, &c.effect.digest)?;
        let mut v = route.view(&approvals);
        if let Some(list) = v["approvals"].as_array_mut() {
            for a in list.iter_mut() {
                let name = a["approver"].as_str().and_then(|x| x.strip_prefix("user:")).and_then(|u| state.auth.store.user(u).ok().flatten()).map(|u| u.name);
                a["name"] = json!(name);
            }
        }
        Ok(v)
    }

    /// Add the names reviewers read: the agent behind `proposer` and the person in
    /// `decided_by` (ids stay as they are, for receipts and links).
    async fn with_names(state: &Shared, mut v: Value) -> Value {
        let s = state.clone();
        let (proposer, decided) = (v["proposer"].as_str().unwrap_or("").to_string(), v["decided_by"].as_str().unwrap_or("").to_string());
        let authors: Vec<String> = serde_json::from_value(v["op"]["authors"].clone()).unwrap_or_default();
        let names = crate::http::blocking(move || -> anyhow::Result<(Option<String>, Option<String>, Vec<String>)> {
            let person = |actor: &str| -> anyhow::Result<Option<String>> {
                match actor.strip_prefix("user:") {
                    Some(u) => Ok(s.auth.store.user(u)?.map(|u| u.name)),
                    None => Ok(None),
                }
            };
            let by = match proposer.strip_prefix("agent:") {
                Some(c) => s.auth.store.agent(c)?.map(|(c, _)| c.name),
                None => person(&proposer)?,
            };
            let typed = authors.iter().filter(|a| **a != proposer).map(|a| Ok(person(a)?.unwrap_or_else(|| "someone else".into()))).collect::<anyhow::Result<_>>()?;
            Ok((by, person(&decided)?, typed))
        })
        .await;
        if let Ok((by, person, typed)) = names {
            v["proposer_name"] = json!(by);
            v["decided_by_name"] = json!(person);
            // People beside the proposer who typed some of it.
            if !typed.is_empty() {
                v["author_names"] = json!(typed);
            }
        }
        v
    }

    #[derive(Deserialize)]
    pub struct DecideBody {
        approve: bool,
        #[serde(default)]
        comment: Option<String>,
        /// The person checked every row (when a sampled check asks for that, G1).
        #[serde(default)]
        full_review: bool,
        /// A passkey assertion over the decision challenge (people with passkeys).
        #[serde(default)]
        assertion: Option<crate::auth::passkeys::Assertion>,
    }

    /// `POST /api/workbooks/{id}/changesets/{changeset}/decide {approve, comment}`
    pub async fn decide(State(state): State<Shared>, Extension(p): Extension<Principal>, headers: axum::http::HeaderMap, Path((id, cs)): Path<(String, String)>, Json(b): Json<DecideBody>) -> ApiResult<Json<Value>> {
        if b.comment.as_ref().is_some_and(|c| c.chars().count() > 4000) {
            return Err(crate::auth::bad_request("keep the comment under 4,000 characters").into());
        }
        let v = super::decide_signed(&state, &p, &headers, &id, &cs, b.approve, b.comment, b.assertion, b.full_review).await?;
        Ok(Json(with_names(&state, v).await))
    }

    #[derive(Deserialize)]
    pub struct BatchItem {
        workbook: String,
        changeset: String,
    }

    #[derive(Deserialize)]
    pub struct BatchBody {
        items: Vec<BatchItem>,
        /// A passkey assertion over the batch challenge (people with passkeys).
        #[serde(default)]
        assertion: Option<crate::auth::passkeys::Assertion>,
    }

    /// `POST /api/changesets/approve {items: [{workbook, changeset}], assertion?}`: approve
    /// several pending changesets in one sign-off (see [`super::approve_batch`]).
    pub async fn approve_batch(State(state): State<Shared>, Extension(p): Extension<Principal>, headers: axum::http::HeaderMap, Json(b): Json<BatchBody>) -> ApiResult<Json<Value>> {
        let items = b.items.into_iter().map(|i| (i.workbook, i.changeset)).collect();
        Ok(Json(super::approve_batch(&state, &p, &headers, items, b.assertion).await?))
    }

    #[derive(Deserialize, Default)]
    pub struct RevertBody {
        /// Revert by three-way merge: only the rows later work left untouched, exactly as in
        /// the plan with this digest (`GET …/revert-plan`).
        #[serde(default)]
        plan_digest: Option<String>,
    }

    /// `POST /api/workbooks/{id}/changesets/{changeset}/revert {plan_digest?}`
    pub async fn revert(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, cs)): Path<(String, String)>, body: Option<Json<RevertBody>>) -> ApiResult<Json<Value>> {
        let digest = body.and_then(|b| b.0.plan_digest).filter(|d| !d.is_empty());
        let v = super::revert_with(&state, &p, &id, &cs, digest).await?;
        Ok(Json(with_names(&state, v).await))
    }

    #[derive(Deserialize)]
    pub struct RunBody {
        connection: String,
        run: String,
        #[serde(default)]
        digest: Option<String>,
    }

    /// `POST /api/runs/revert/plan {connection, run}`: the applied changesets of an agent run,
    /// newest first, with what reverting each would conflict with.
    pub async fn run_plan(State(state): State<Shared>, Extension(p): Extension<Principal>, Json(b): Json<RunBody>) -> ApiResult<Json<Value>> {
        Ok(Json(super::run_plan(&state, &p, &b.connection, &b.run).await?))
    }

    /// `POST /api/runs/revert {connection, run, digest}`: revert the run as one reviewed
    /// operation, newest first, stopping at the first conflict.
    pub async fn revert_run(State(state): State<Shared>, Extension(p): Extension<Principal>, Json(b): Json<RunBody>) -> ApiResult<Json<Value>> {
        let digest = b.digest.unwrap_or_default();
        Ok(Json(super::revert_run(&state, &p, &b.connection, &b.run, &digest).await?))
    }

    /// `GET /api/workbooks/{id}/changesets/{changeset}/revert-plan`: what reverting it would
    /// take back now and the conflicts per cell (people who decide).
    pub async fn revert_plan(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, cs)): Path<(String, String)>) -> ApiResult<Json<Value>> {
        if !p.is_person() {
            return Err(crate::auth::forbidden("revert changesets: only a signed-in person can").into());
        }
        Ok(Json(super::revert_plan(&state, &p, &id, &cs).await?))
    }

    /// Changesets decided most recently, across the workbooks this person may open: what was
    /// applied, rejected, reverted, withdrawn or went stale, newest decision first.
    const DECIDED_LIMIT: usize = 100;

    fn decided(state: &Shared, p: &Principal) -> anyhow::Result<Value> {
        let mut out = Vec::new();
        for c in state.auth.store.agents()? {
            for prop in state.auth.store.proposals(&c.id)? {
                if prop.kind != "changeset" || matches!(prop.status.as_str(), "pending" | "unknown" | "deciding") {
                    continue;
                }
                if state.require_workbook(p, &prop.workbook, Cap::View).is_err() {
                    continue;
                }
                out.push(json!({
                    "changeset": prop.id, "workbook": prop.workbook, "title": prop.name, "connection": c.id, "agent": c.name,
                    "created_at": prop.created_at, "effect": prop.payload["effect"], "taint": prop.payload["taint"],
                    "state": prop.status, "decided_at": prop.decided_at,
                    "review_link": format!("/w/{}?changeset={}", prop.workbook, prop.id),
                }));
            }
        }
        out.sort_by_key(|v| std::cmp::Reverse(v["decided_at"].as_u64().or(v["created_at"].as_u64()).unwrap_or(0)));
        out.truncate(DECIDED_LIMIT);
        Ok(json!(out))
    }

    /// `GET /api/changesets`: pending changesets across the workbooks this person may decide
    /// on (the inbox, backlog E4.1). `?state=decided`: the changesets decided most recently
    /// across the workbooks this person may open (at most 100).
    pub async fn inbox(State(state): State<Shared>, Extension(p): Extension<Principal>, Query(q): Query<ListQuery>) -> ApiResult<Json<Value>> {
        if q.state.as_deref() == Some("decided") {
            return Ok(Json(crate::http::blocking(move || decided(&state, &p)).await?));
        }
        Ok(Json(
            crate::http::blocking(move || {
                let mut out = Vec::new();
                let mut keys = Vec::new();
                let mut pending = Vec::new();
                // Changes still waiting, and approvals whose outcome is unknown (they stay in
                // the inbox, marked, until the reconciler settles them).
                let in_flight = super::super::intents::open_keys(&state).unwrap_or_default();
                for c in state.auth.store.agents()? {
                    for prop in state.auth.store.proposals(&c.id)? {
                        if prop.kind == "changeset" && (prop.status == "pending" || prop.status == "unknown") {
                            pending.push((c.clone(), prop));
                        }
                    }
                }
                // A changeset a pending revision supersedes is withdrawn: list only the revision
                // (indexes written before revisions closed them, too), and each changeset once.
                let superseded: std::collections::HashSet<(String, String)> =
                    pending.iter().filter_map(|(_, x)| x.payload["supersedes"].as_str().map(|s| (x.workbook.clone(), s.to_string()))).collect();
                let mut seen = std::collections::HashSet::new();
                for (c, prop) in pending {
                    let key = (prop.workbook.clone(), prop.id.clone());
                    if superseded.contains(&key) || !seen.insert(key) {
                        continue;
                    }
                    if state.require_workbook(&p, &prop.workbook, Cap::Decide).is_err() {
                        continue;
                    }
                    keys.push((prop.workbook.clone(), prop.id.clone()));
                    out.push(json!({
                        "changeset": prop.id, "workbook": prop.workbook, "title": prop.name, "connection": c.id, "agent": c.name,
                        "created_at": prop.created_at, "effect": prop.payload["effect"], "taint": prop.payload["taint"],
                        "figures": prop.payload.get("figures").cloned().unwrap_or(json!([])),
                        "premise_tables": prop.payload.get("premise_tables").cloned().unwrap_or(json!([])),
                        "writes_to": prop.payload.get("writes_to").cloned().unwrap_or(Value::Null),
                        "review_link": format!("/w/{}?changeset={}", prop.workbook, prop.id),
                        "outcome_unknown": prop.status == "unknown" || in_flight.contains(&(prop.workbook.clone(), prop.id.clone())),
                    }));
                }
                // Premise links (F1): approving A moves the evidence of every other pending
                // changeset of the same workbook that read a table A writes.
                let writes: Vec<std::collections::BTreeSet<String>> = out
                    .iter()
                    .map(|v| v["effect"].as_array().into_iter().flatten().filter_map(|t| t["table"].as_str().map(str::to_lowercase)).collect())
                    .collect();
                let reads: Vec<std::collections::BTreeSet<String>> = out
                    .iter()
                    .map(|v| v["premise_tables"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_lowercase)).collect())
                    .collect();
                let links: Vec<Vec<String>> = (0..out.len())
                    .map(|a| (0..out.len()).filter(|&b| b != a && out[a]["workbook"] == out[b]["workbook"] && !writes[a].is_disjoint(&reads[b])).filter_map(|b| out[b]["changeset"].as_str().map(str::to_string)).collect())
                    .collect();
                for (v, l) in out.iter_mut().zip(links) {
                    v["moves_premises_of"] = json!(l);
                    if let Some(o) = v.as_object_mut() {
                        o.remove("premise_tables");
                    }
                }
                // Approvals so far, for changesets a rule asks several people to approve.
                let counts = super::policy::approval_counts(&state.auth.store, &keys)?;
                for (v, k) in out.iter_mut().zip(keys.iter()) {
                    v["approvals"] = json!(counts.get(k).copied().unwrap_or(0));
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
        let (h, _) = crate::governance::lake::query(&state, &conn, Some(source), None, pin, &p.actor(), subject, None).await.map_err(crate::http::ApiError::from)?;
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
