//! Approval policy of a space (docs/GOVERNED_SCALE_PLAN.md B3): an ordered list of rules in
//! the control database (shared by every node of a cluster), matched against facts a changeset
//! already carries. Evaluating them costs O(rules) on metadata, never a read of rows.
//!
//! Each rule has one action:
//! * `auto_approve`: the change applies at proposal, decided by the rule. Bounded: never a
//!   change that deletes rows, a tainted run, a failing check, or more rows than the rule's
//!   ceiling (default [`AUTO_ROWS`], at most [`AUTO_ROWS_MAX`]). Period locks refuse such a
//!   change before any rule is asked. The receipt names the rule and its digest; people revert
//!   it as usual. When a bound fails, the rule does not apply and the next rule is asked.
//! * `require`: N distinct people with at least a role approve; none may be the person the
//!   agent acts for (whatever the space's self-approval setting). Approvals are stored here,
//!   bound to the effect digest, and the change applies on the Nth.
//! * `block`: the change is refused at proposal (and approval is refused while it matches).
//!
//! First match wins; no match keeps the default: one person decides, with separation of
//! duties. Rules are changed only by owners, after a recent sign-in, and every change leaves a
//! receipt with the digest of each rule and of the whole list.

use std::collections::BTreeSet;

use anyhow::{bail, Result};
use duckdb::{params, OptionalExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use ts_rs::TS;

use crate::auth::{SpaceRole, Store};
use alephgrid_core::{ChangeOp, Changeset};

/// Default row ceiling of an `auto_approve` rule.
pub const AUTO_ROWS: u64 = 1_000;
/// Highest row ceiling an `auto_approve` rule may have.
pub const AUTO_ROWS_MAX: u64 = 100_000;
/// Rules one space may keep.
pub const MAX_RULES: usize = 50;
/// Most approvers a `require` rule may ask for.
pub const MAX_APPROVALS: u32 = 5;

/// Kinds of change a rule may match.
pub const KINDS: &[&str] = &["insert", "update", "delete", "create", "descriptions"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RuleAction {
    AutoApprove,
    Require,
    Block,
}

/// What a rule matches. Every condition given must hold; an empty list or an absent bound
/// matches anything.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct RuleMatch {
    /// The change touches one of these tables (letter case ignored).
    #[serde(default)]
    pub tables: Vec<String>,
    /// The change does one of these: `insert`, `update`, `delete`, `create` (a new table),
    /// `descriptions`.
    #[serde(default)]
    pub kinds: Vec<String>,
    /// It touches at least this many rows (inserted + updated + deleted).
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_rows: Option<u64>,
    /// It touches at most this many rows.
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rows: Option<u64>,
    /// It changes the values of one of these columns (letter case ignored).
    #[serde(default)]
    pub columns: Vec<String>,
    /// Only changes from a tainted run (`true`), or only from an untainted one (`false`).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tainted: Option<bool>,
    /// Proposed by one of these agent connections (ids).
    #[serde(default)]
    pub agents: Vec<String>,
}

/// One rule of a space's approval policy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct PolicyRule {
    /// Given by the server when the rule is first saved.
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default, rename = "match")]
    #[ts(rename = "match")]
    pub when: RuleMatch,
    pub action: RuleAction,
    /// `require`: how many different people approve (1 to 5).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvals: Option<u32>,
    /// `require`: the least role of each approver (`editor` or `owner`); default the space's
    /// deciding role.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<SpaceRole>,
    /// `auto_approve`: most rows the change may touch (default 1,000, at most 100,000).
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rows: Option<u64>,
    /// `require`: sampled sign-off. Above a row count, a person checks a random sample of the
    /// changed rows before approving ([`super::sampling`]).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample: Option<SampleRule>,
}

/// How a `require` rule samples large changes (docs/GOVERNED_SCALE_PLAN.md F1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SampleRule {
    /// The error rate a reviewer can live with, as a fraction (0.02 is 2%; 0.001 to 0.2).
    pub tolerable_rate: f64,
    /// How sure the result must be, as a fraction (0.95 is 95%; 0.8 to 0.999).
    pub confidence: f64,
    /// Sample changes of at least this many rows (default 1,000); smaller ones are reviewed
    /// as usual.
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_rows: Option<u64>,
    /// A column the sample is stratified on: bands of a numeric column (amounts), or the
    /// common values of a text column.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strata_column: Option<String>,
    /// Bands of a numeric strata column (2 to 10, default 4).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bands: Option<u32>,
}

/// Default row count above which a sampling rule samples.
pub const SAMPLE_MIN_ROWS: u64 = 1_000;

impl SampleRule {
    pub fn min_rows(&self) -> u64 {
        self.min_rows.unwrap_or(SAMPLE_MIN_ROWS).max(1)
    }

    pub fn bands(&self) -> u32 {
        self.bands.unwrap_or(4).clamp(2, 10)
    }

    /// Rows the plan asks for (see `alephgrid_core::sampling::sample_size`).
    pub fn planned(&self) -> u64 {
        alephgrid_core::sampling::sample_size(self.tolerable_rate, self.confidence)
    }
}

impl PolicyRule {
    /// SHA-256 of the rule's canonical JSON (what receipts name).
    pub fn digest(&self) -> String {
        alephgrid_auth::hex(&Sha256::digest(serde_json::to_vec(self).unwrap_or_default()))
    }

    pub fn auto_ceiling(&self) -> u64 {
        self.max_rows.unwrap_or(AUTO_ROWS).min(AUTO_ROWS_MAX)
    }
}

/// A space's rules as read back, with digests.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct SpacePolicy {
    pub rules: Vec<PolicyRule>,
    /// SHA-256 over the rules' digests in order: the policy in force.
    pub digest: String,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_by: Option<String>,
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
}

/// One person's approval of a changeset under a `require` rule.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct Approval {
    /// `user:<id>` or `local`.
    pub approver: String,
    pub role: SpaceRole,
    /// The effect digest the person approved.
    pub digest: String,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    #[ts(type = "number")]
    pub at_ms: u64,
}

/// The facts of a changeset rules match on (already computed when it was proposed).
#[derive(Debug, Clone)]
pub struct Facts {
    pub tables: Vec<String>,
    pub kinds: BTreeSet<&'static str>,
    pub rows: u64,
    pub columns: BTreeSet<String>,
    pub tainted: bool,
    /// The agent connection that proposed it.
    pub agent: String,
    pub checks_ok: bool,
}

impl Facts {
    pub fn of(cs: &Changeset) -> Facts {
        let mut kinds = BTreeSet::new();
        let mut columns = BTreeSet::new();
        let mut tables = Vec::new();
        let mut rows = 0;
        for t in &cs.effect.tables {
            rows += t.inserted + t.updated + t.deleted;
            if t.table.starts_with("_rf_") {
                continue;
            }
            tables.push(t.table.clone());
            if t.created {
                kinds.insert("create");
            }
            if t.inserted > 0 && !t.created {
                kinds.insert("insert");
            }
            if t.updated > 0 {
                kinds.insert("update");
            }
            if t.deleted > 0 {
                kinds.insert("delete");
            }
            columns.extend(t.changed_columns.iter().map(|c| c.to_lowercase()));
        }
        if matches!(cs.op, ChangeOp::SetDescriptions { .. }) {
            kinds.insert("descriptions");
        }
        Facts {
            tables,
            kinds,
            rows,
            columns,
            tainted: !cs.taint.is_empty(),
            agent: cs.proposer.strip_prefix("agent:").unwrap_or(&cs.proposer).to_string(),
            checks_ok: cs.effect.failed_checks().next().is_none(),
        }
    }

    pub fn deletes(&self) -> bool {
        self.kinds.contains("delete")
    }
}

/// An empty list matches anything; otherwise one of `have` is on it (letter case ignored).
fn any_of<'a>(list: &[String], have: impl IntoIterator<Item = &'a str>) -> bool {
    list.is_empty() || have.into_iter().any(|h| list.iter().any(|x| x.eq_ignore_ascii_case(h)))
}

fn matches(m: &RuleMatch, f: &Facts) -> bool {
    any_of(&m.tables, f.tables.iter().map(String::as_str))
        && any_of(&m.kinds, f.kinds.iter().copied())
        && m.min_rows.is_none_or(|n| f.rows >= n)
        && m.max_rows.is_none_or(|n| f.rows <= n)
        && any_of(&m.columns, f.columns.iter().map(String::as_str))
        && m.tainted.is_none_or(|t| t == f.tainted)
        && (m.agents.is_empty() || m.agents.iter().any(|a| a == &f.agent))
}

/// Why an `auto_approve` rule cannot approve a changeset with these facts.
pub fn auto_bound(rule: &PolicyRule, f: &Facts) -> Option<String> {
    if f.deletes() {
        Some("it deletes rows".into())
    } else if f.tainted {
        Some("the agent read text that could carry instructions".into())
    } else if !f.checks_ok {
        Some("a tie-out check fails".into())
    } else if f.rows > rule.auto_ceiling() {
        Some(format!("it touches {} rows, more than the rule's {}", f.rows, rule.auto_ceiling()))
    } else {
        None
    }
}

/// What the policy says about one changeset.
#[derive(Debug, Clone)]
pub struct Route {
    /// The rule that applies; None: the default (one person decides).
    pub rule: Option<PolicyRule>,
    /// Rules that matched but did not apply, and why (auto-approval bounds).
    pub skipped: Vec<String>,
}

impl Route {
    pub fn action(&self) -> Option<RuleAction> {
        self.rule.as_ref().map(|r| r.action)
    }

    /// Approvals needed before the change applies.
    pub fn needed(&self) -> u32 {
        match &self.rule {
            Some(r) if r.action == RuleAction::Require => r.approvals.unwrap_or(1).clamp(1, MAX_APPROVALS),
            _ => 1,
        }
    }

    /// As the review page and agents read it.
    pub fn view(&self, approvals: &[Approval]) -> Value {
        json!({
            "rule": self.rule.as_ref().map(|r| json!({ "id": r.id, "name": r.name, "action": r.action, "approvals": r.approvals, "role": r.role, "max_rows": r.max_rows, "sample": r.sample, "digest": r.digest() })),
            "needed": self.needed(),
            "approvals": approvals,
            "skipped": self.skipped,
        })
    }
}

/// First matching rule that applies (see the module docs).
pub fn route(rules: &[PolicyRule], f: &Facts) -> Route {
    let mut skipped = Vec::new();
    for r in rules {
        if !matches(&r.when, f) {
            continue;
        }
        if r.action == RuleAction::AutoApprove {
            if let Some(why) = auto_bound(r, f) {
                skipped.push(format!("{:?} would approve it automatically, but {why}", r.name));
                continue;
            }
        }
        return Route { rule: Some(r.clone()), skipped };
    }
    Route { rule: None, skipped }
}

/// Check rules before saving: names, actions and bounds. Gives new rules an id.
pub fn validate(rules: &mut [PolicyRule]) -> Result<()> {
    if rules.len() > MAX_RULES {
        bail!(crate::auth::bad_request(format!("a space keeps at most {MAX_RULES} rules")));
    }
    let mut ids = BTreeSet::new();
    for (i, r) in rules.iter_mut().enumerate() {
        let n = i + 1;
        r.name = r.name.trim().to_string();
        if r.name.is_empty() || r.name.chars().count() > 100 {
            bail!(crate::auth::bad_request(format!("rule {n}: give it a name of 1 to 100 characters")));
        }
        if let Some(k) = r.when.kinds.iter().find(|k| !KINDS.contains(&k.as_str())) {
            bail!(crate::auth::bad_request(format!("rule {n}: {k:?} is not a kind of change ({})", KINDS.join(", "))));
        }
        if let (Some(lo), Some(hi)) = (r.when.min_rows, r.when.max_rows) {
            if lo > hi {
                bail!(crate::auth::bad_request(format!("rule {n}: its least rows are more than its most rows")));
            }
        }
        for list in [&mut r.when.tables, &mut r.when.columns, &mut r.when.agents] {
            list.iter_mut().for_each(|s| *s = s.trim().to_string());
            list.retain(|s| !s.is_empty());
            if list.len() > 50 {
                bail!(crate::auth::bad_request(format!("rule {n}: list at most 50 names in a condition")));
            }
        }
        match r.action {
            RuleAction::Require => {
                if let Some(sm) = &mut r.sample {
                    if !(0.001..=0.2).contains(&sm.tolerable_rate) {
                        bail!(crate::auth::bad_request(format!("rule {n}: a tolerable error rate is between 0.1% and 20%")));
                    }
                    if !(0.8..=0.999).contains(&sm.confidence) {
                        bail!(crate::auth::bad_request(format!("rule {n}: a confidence is between 80% and 99.9%")));
                    }
                    if sm.min_rows == Some(0) {
                        bail!(crate::auth::bad_request(format!("rule {n}: sample changes of at least 1 row")));
                    }
                    if sm.bands.is_some_and(|b| !(2..=10).contains(&b)) {
                        bail!(crate::auth::bad_request(format!("rule {n}: a numeric column is split into 2 to 10 bands")));
                    }
                    sm.strata_column = sm.strata_column.take().map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
                    if sm.strata_column.as_ref().is_some_and(|c| c.chars().count() > 100) {
                        bail!(crate::auth::bad_request(format!("rule {n}: name a strata column of at most 100 characters")));
                    }
                }
                let k = r.approvals.unwrap_or(1);
                if !(1..=MAX_APPROVALS).contains(&k) {
                    bail!(crate::auth::bad_request(format!("rule {n}: ask for 1 to {MAX_APPROVALS} approvals")));
                }
                if r.role.is_some_and(SpaceRole::read_only) {
                    bail!(crate::auth::bad_request(format!("rule {n}: approvers are at least editors")));
                }
                r.max_rows = None;
            }
            RuleAction::AutoApprove => {
                if r.max_rows.is_some_and(|m| m == 0 || m > AUTO_ROWS_MAX) {
                    bail!(crate::auth::bad_request(format!("rule {n}: an automatic approval covers 1 to {AUTO_ROWS_MAX} rows")));
                }
                if r.when.kinds.iter().any(|k| k == "delete") {
                    bail!(crate::auth::bad_request(format!("rule {n}: deletes are never approved automatically")));
                }
                r.approvals = None;
                r.role = None;
                r.sample = None;
            }
            RuleAction::Block => {
                r.approvals = None;
                r.role = None;
                r.max_rows = None;
                r.sample = None;
            }
        }
        if r.id.is_empty() || !r.id.bytes().all(|b| b.is_ascii_alphanumeric()) || r.id.len() > 32 {
            r.id = crate::auth::random_id().chars().filter(|c| c.is_ascii_alphanumeric()).take(12).collect();
        }
        if !ids.insert(r.id.clone()) {
            bail!(crate::auth::bad_request(format!("rule {n}: two rules have the id {}", r.id)));
        }
    }
    Ok(())
}

/// SHA-256 over the rules' digests, in order.
pub fn policy_digest(rules: &[PolicyRule]) -> String {
    let joined = rules.iter().map(|r| r.digest()).collect::<Vec<_>>().join("\n");
    alephgrid_auth::hex(&Sha256::digest(joined.as_bytes()))
}

// ------------------------------------------------------------------ control database

/// The rules of `space`, in order.
pub fn rules(store: &Store, space: &str) -> Result<SpacePolicy> {
    store.txn(|c| {
        let mut s = c.prepare("SELECT rule, updated_by, updated_at FROM policy_rules WHERE space_id = ? ORDER BY position")?;
        let rows: Vec<(String, String, i64)> = s.query_map(params![space], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<duckdb::Result<_>>()?;
        let mut rules = Vec::with_capacity(rows.len());
        for (json, _, _) in &rows {
            rules.push(serde_json::from_str::<PolicyRule>(json)?);
        }
        let digest = policy_digest(&rules);
        Ok(SpacePolicy { rules, digest, updated_by: rows.first().map(|r| r.1.clone()), updated_at: rows.first().map(|r| r.2 as u64) })
    })
}

/// Replace the rules of `space` (already validated).
pub fn set_rules(store: &Store, space: &str, rules: &[PolicyRule], by: &str) -> Result<()> {
    let now = crate::auth::now_ms() as i64;
    store.txn(|c| {
        c.execute("DELETE FROM policy_rules WHERE space_id = ?", params![space])?;
        for (i, r) in rules.iter().enumerate() {
            c.execute(
                "INSERT INTO policy_rules (space_id, position, id, rule, updated_by, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
                params![space, i as i64, r.id, serde_json::to_string(r)?, by, now],
            )?;
        }
        Ok(())
    })
}

/// Record `approver`'s approval of a changeset's effect. False when they already approved it.
pub fn approve(store: &Store, workbook: &str, changeset: &str, a: &Approval) -> Result<bool> {
    store.txn(|c| {
        let found: Option<String> = c
            .query_row("SELECT approver FROM changeset_approvals WHERE workbook = ? AND changeset = ? AND approver = ? AND digest = ?", params![workbook, changeset, a.approver, a.digest], |r| r.get(0))
            .optional()?;
        if found.is_some() {
            return Ok(false);
        }
        c.execute(
            "INSERT INTO changeset_approvals (workbook, changeset, approver, role, digest, rule_id, at_ms) VALUES (?, ?, ?, ?, ?, ?, ?)",
            params![workbook, changeset, a.approver, a.role.as_str(), a.digest, a.rule, a.at_ms as i64],
        )?;
        Ok(true)
    })
}

/// How many people approved each of `changesets` (`(workbook, changeset)`), for the inbox.
pub fn approval_counts(store: &Store, changesets: &[(String, String)]) -> Result<std::collections::HashMap<(String, String), usize>> {
    store.txn(|c| {
        let mut out = std::collections::HashMap::new();
        let mut s = c.prepare("SELECT count(DISTINCT approver) FROM changeset_approvals WHERE workbook = ? AND changeset = ?")?;
        for (w, cs) in changesets {
            let n: i64 = s.query_row(params![w, cs], |r| r.get(0))?;
            if n > 0 {
                out.insert((w.clone(), cs.clone()), n as usize);
            }
        }
        Ok(out)
    })
}

/// Approvals of a changeset's effect `digest`, oldest first.
pub fn approvals(store: &Store, workbook: &str, changeset: &str, digest: &str) -> Result<Vec<Approval>> {
    store.txn(|c| {
        let mut s = c.prepare("SELECT approver, role, digest, rule_id, at_ms FROM changeset_approvals WHERE workbook = ? AND changeset = ? AND digest = ? ORDER BY at_ms, approver")?;
        let r = s.query_map(params![workbook, changeset, digest], |r| {
            let role: String = r.get(1)?;
            Ok(Approval { approver: r.get(0)?, role: SpaceRole::parse(&role).unwrap_or(SpaceRole::Editor), digest: r.get(2)?, rule: r.get(3)?, at_ms: r.get::<_, i64>(4)? as u64 })
        })?;
        Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
    })
}

// ------------------------------------------------------------------ HTTP (people)

pub mod routes {
    use axum::extract::{Path, State};
    use axum::{Extension, Json};
    use serde::Deserialize;
    use serde_json::{json, Value};

    use super::PolicyRule;
    use crate::auth::{Cap, Principal};
    use crate::http::ApiResult;
    use crate::ops::{Mode, Risk};
    use crate::state::Shared;

    #[derive(Deserialize)]
    pub struct PolicyBody {
        rules: Vec<PolicyRule>,
    }

    /// `GET /api/spaces/{id}/policy`: the space's approval rules, in order, with digests.
    pub async fn get(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
        Ok(Json(
            crate::http::blocking(move || {
                state.auth.require_space(&p, &id, Cap::View)?;
                let policy = super::rules(&state.auth.store, &id)?;
                let mut v = json!(policy);
                v["digests"] = json!(policy.rules.iter().map(|r| r.digest()).collect::<Vec<_>>());
                Ok(v)
            })
            .await?,
        ))
    }

    /// `PUT /api/spaces/{id}/policy {rules}`: replace the rules (owners, people only, recent
    /// sign-in). Leaves a receipt with the digest of each rule and of the list.
    pub async fn put(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<PolicyBody>) -> ApiResult<Json<Value>> {
        Ok(Json(
            crate::http::blocking(move || {
                let (space, _) = state.auth.require_space(&p, &id, Cap::ManageSpace)?;
                crate::ops::authorize_risk(&p, Risk::Write, Mode::Commit)?;
                if !p.is_person() {
                    anyhow::bail!(crate::auth::forbidden("change approval rules: only a signed-in person can"));
                }
                state.auth.require_recent_auth(&p, "change the space's approval rules")?;
                let mut rules = b.rules;
                super::validate(&mut rules)?;
                let before = super::rules(&state.auth.store, &id)?;
                super::set_rules(&state.auth.store, &id, &rules, &p.actor())?;
                let after = super::rules(&state.auth.store, &id)?;
                let body = json!({
                    "action": "policy_rules_changed", "space": id, "digest": after.digest, "previous_digest": before.digest,
                    "rules": after.rules.iter().map(|r| json!({ "id": r.id, "name": r.name, "action": r.action, "digest": r.digest(), "rule": r })).collect::<Vec<_>>(),
                });
                state.auth.audit(&p, "policy_rules_changed", Some(&space.org_id), Some(&id), None, json!({ "digest": after.digest, "previous_digest": before.digest, "rules": after.rules.len() }));
                let mut v = json!(after);
                v["digests"] = json!(after.rules.iter().map(|r| r.digest()).collect::<Vec<_>>());
                if let Some(r) = state.auth.receipt("decision", Some(&id), None, &p.actor(), body) {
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

    fn facts(kinds: &[&'static str], rows: u64, tainted: bool) -> Facts {
        Facts { tables: vec!["Ledger".into()], kinds: kinds.iter().copied().collect(), rows, columns: ["amount".to_string()].into(), tainted, agent: "c1".into(), checks_ok: true }
    }

    fn rule(name: &str, action: RuleAction, when: RuleMatch) -> PolicyRule {
        PolicyRule { id: name.into(), name: name.into(), when, action, approvals: None, role: None, max_rows: None, sample: None }
    }

    #[test]
    fn first_applicable_rule_wins_and_auto_approval_is_bounded() {
        let auto = rule("small inserts", RuleAction::AutoApprove, RuleMatch { tables: vec!["ledger".into()], ..Default::default() });
        let two = PolicyRule { approvals: Some(2), ..rule("two people", RuleAction::Require, RuleMatch { columns: vec!["AMOUNT".into()], ..Default::default() }) };
        let rules = vec![auto.clone(), two.clone()];
        assert_eq!(route(&rules, &facts(&["insert"], 10, false)).rule.map(|r| r.name), Some("small inserts".into()));
        // Deletes, taint and size fall through to the next rule, saying why.
        for f in [facts(&["delete"], 1, false), facts(&["insert"], 1, true), facts(&["insert"], 5_000, false)] {
            let r = route(&rules, &f);
            assert_eq!(r.rule.map(|r| r.name), Some("two people".into()));
            assert_eq!(r.skipped.len(), 1);
        }
        assert!(route(&[], &facts(&["update"], 1, false)).rule.is_none());
        assert_eq!(route(&rules, &facts(&["update"], 5_000, false)).needed(), 2);
    }

    #[test]
    fn rules_are_checked_before_saving() {
        let mut bad = vec![PolicyRule { approvals: Some(9), ..rule("x", RuleAction::Require, RuleMatch::default()) }];
        assert!(validate(&mut bad).is_err());
        let mut del = vec![rule("x", RuleAction::AutoApprove, RuleMatch { kinds: vec!["delete".into()], ..Default::default() })];
        assert!(validate(&mut del).is_err());
        let mut ok = vec![PolicyRule { id: String::new(), ..rule("block big", RuleAction::Block, RuleMatch { min_rows: Some(10_000), ..Default::default() }) }];
        validate(&mut ok).unwrap();
        assert!(!ok[0].id.is_empty());
        assert_eq!(ok[0].digest(), ok[0].clone().digest());
    }
}
