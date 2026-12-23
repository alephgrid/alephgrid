//! Approval policy of a space (docs/GOVERNED_SCALE_PLAN.md B3): an ordered list of rules in
//! the control database (shared by every node of a cluster), matched against facts a changeset
//! already carries. Evaluating them costs O(rules) on metadata, never a read of rows.
//!
//! Each rule has one action:
//! * `auto_approve`: the owner approves in advance, within limits, for agents that earned it.
//!   The change applies at proposal, decided by the rule. Bounded: never a change that deletes
//!   rows, a tainted run, a failing check, or more rows than the rule's ceiling (default
//!   [`AUTO_ROWS`], at most [`AUTO_ROWS_MAX`]); and only from an agent whose earned record
//!   ([`super::trust`]) on every column the change writes meets the rule's bar ([`TrustBar`]:
//!   a kept rate from a least number of outcomes). A rule without a bar approves nothing. Period
//!   locks refuse such a change before any rule is asked. The receipt names the rule, its digest
//!   and the records it relied on; people revert it as usual. When a bound fails, the rule does
//!   not apply and the next rule is asked.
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
    /// Only changes whose evidence moved since the agent read it (`true`: a premise no longer
    /// holds, or the tables under it changed even where its rows or numbers still hold), or
    /// only changes whose evidence did not move (`false`). Checked against the data at the time
    /// of the decision (docs/GOVERNED_SCALE_PLAN.md F1).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub premise_moved: Option<bool>,
    /// Only changes that touch rows the agent never read in its run (`true`), or only changes
    /// to rows it read (`false`), by its read proof (`readproof.rs`). Rows it adds do not count.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread_rows: Option<bool>,
    /// The size of what it touches: the largest amount in a column among the rows it adds,
    /// changes or deletes ([`AmountMatch`]).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<AmountMatch>,
}

/// A condition on amounts: the largest absolute value of `column` among the rows of `table`
/// the change adds, changes (before or after) or deletes. It is valued at proposal on exactly
/// the rows the reviewed digest covers, like an exposure budget, so it costs no read of rows
/// when rules are asked. A change that touches no row of `table` has amount 0. When the amount
/// could not be valued (the column is missing or not a number, or the rule came after the
/// proposal), a lower bound holds and an upper bound does not: a stricter rule still applies, a
/// looser one does not.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct AmountMatch {
    pub table: String,
    pub column: String,
    /// It holds when the largest amount is at least this.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_least: Option<f64>,
    /// It holds when the largest amount is at most this.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_most: Option<f64>,
}

/// The id of amount valuations in a changeset's effect: `amount:<table>:<column>`.
pub const AMOUNT_PREFIX: &str = "amount:";

impl AmountMatch {
    pub fn valuation_id(&self) -> String {
        format!("{AMOUNT_PREFIX}{}:{}", self.table.to_lowercase(), self.column.to_lowercase())
    }

    /// The valuation the preview runs for it: the column is quoted, never read as SQL.
    pub fn valuation(&self) -> alephgrid_core::Valuation {
        let c = format!("\"{}\"", self.column.replace('"', "\"\""));
        let side = |t: &str| format!("coalesce(abs(CAST(\"{t}\".{c} AS DOUBLE)), 0)");
        alephgrid_core::Valuation { id: self.valuation_id(), table: self.table.clone(), expr: format!("max(greatest({}, {}))", side("old"), side("new")), key: None }
    }

    /// Whether it holds for the valued amount (None: not valued).
    pub fn holds(&self, amount: Option<f64>) -> bool {
        match amount {
            Some(v) => self.at_least.is_none_or(|lo| v >= lo) && self.at_most.is_none_or(|hi| v <= hi),
            None => self.at_most.is_none(),
        }
    }
}

/// The amount valuations a preview runs for a space's rules, one per table and column.
pub fn amount_valuations(rules: &[PolicyRule]) -> Vec<alephgrid_core::Valuation> {
    let mut seen = BTreeSet::new();
    rules.iter().filter_map(|r| r.when.amount.as_ref()).filter(|a| seen.insert(a.valuation_id())).map(AmountMatch::valuation).collect()
}

/// The track record an `auto_approve` rule asks of the proposing agent, on every column the
/// change writes (rows added or deleted count as the column `*`), computed from earned trust.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct TrustBar {
    /// The least kept rate, as a fraction (0.95 is 95%; 0.5 to 1).
    pub min_rate: f64,
    /// The least number of decided outcomes on the column (1 to 1,000).
    #[ts(type = "number")]
    pub min_outcomes: u64,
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
    /// `auto_approve`: the record an agent must have earned on each column the change writes
    /// (required: without it the rule approves nothing).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust: Option<TrustBar>,
    /// `require`: refuse approval of a change that touches rows the agent never read in its
    /// run (read proof, `readproof.rs`). Rows it adds do not count.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_read: Option<bool>,
}

/// How a `require` rule samples large changes (docs/GOVERNED_SCALE_PLAN.md G1).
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
    /// `rows` (default): every changed row is as likely to be drawn. `amount`: monetary-unit
    /// sampling, a row is drawn in proportion to the size of an amount column
    /// (`amount_column`), and the tolerable rate is a share of the total amount.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<SampleMethod>,
    /// The amount column of monetary-unit sampling (its absolute value after the change;
    /// before it for deletes).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount_column: Option<String>,
    /// Sequential sampling: when the rows marked wrong leave the result open, a person may
    /// draw more rows, in at most this many stages in all (1 to 4; default 1, no expansion).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stages: Option<u32>,
}

/// How a sampled check draws rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SampleMethod {
    Rows,
    Amount,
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

    pub fn stages(&self) -> u32 {
        self.stages.unwrap_or(1).clamp(1, 4)
    }

    pub fn by_amount(&self) -> bool {
        self.method == Some(SampleMethod::Amount)
    }

    /// Rows the plan asks for in its first stage (see `alephgrid_core::sampling::sample_size`,
    /// and `mus_sample_size` for monetary-unit sampling).
    pub fn planned(&self) -> u64 {
        if self.by_amount() {
            alephgrid_core::sampling::mus_sample_size(self.tolerable_rate, self.confidence)
        } else {
            alephgrid_core::sampling::sample_size(self.tolerable_rate, self.confidence)
        }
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
    /// The evidence it relied on moved (see [`RuleMatch::premise_moved`]).
    pub premise_moved: bool,
    /// It touches rows the agent never read in its run (read proof); None: not known.
    pub unread_rows: Option<bool>,
    /// Amounts valued at proposal (`amount:<table>:<column>`); None: the valuation failed.
    pub amounts: Vec<(String, Option<f64>)>,
    /// The proposer's record on each column the change writes, as `auto_approve` rules read
    /// it; None until [`load_records`] read them.
    pub records: Option<Vec<super::trust::Trust>>,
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
            premise_moved: premise_moved(&cs.effect.premises),
            unread_rows: cs.effect.reads.as_ref().and_then(|r| r.unread_rows()),
            amounts: cs.effect.valuations.iter().filter(|v| v.id.starts_with(AMOUNT_PREFIX)).map(|v| (v.id.clone(), v.amount.filter(|_| v.error.is_none()))).collect(),
            records: None,
        }
    }

    /// The amount valued for `a` at proposal, if it was.
    pub fn amount(&self, a: &AmountMatch) -> Option<f64> {
        let id = a.valuation_id();
        self.amounts.iter().find(|(i, _)| *i == id).and_then(|(_, v)| *v)
    }

    /// The facts with the evidence checked again now (`checks`, one per premise).
    pub fn with_premise_checks(mut self, checks: &[alephgrid_core::PremiseCheck]) -> Facts {
        self.premise_moved = self.premise_moved || checks.iter().any(check_moved);
        self
    }

    pub fn deletes(&self) -> bool {
        self.kinds.contains("delete")
    }
}

/// Whether a check says the evidence moved: it no longer holds, or its tables changed or its
/// numbers moved even where it still holds.
fn check_moved(c: &alephgrid_core::PremiseCheck) -> bool {
    !c.holds() || !c.changes.is_empty() || c.change.is_some_and(|x| x != 0.0)
}

/// Whether any premise's latest check says its evidence moved.
pub fn premise_moved(premises: &[alephgrid_core::Premise]) -> bool {
    premises.iter().filter_map(|p| p.check.as_ref()).any(check_moved)
}

/// Read the proposer's record on every column `cs` writes into `f`, with the space's trust
/// settings (decay included), when some `auto_approve` rule needs it. One counter lookup per
/// column.
pub fn load_records(store: &Store, space: &str, workbook: &str, cs: &Changeset, rules: &[PolicyRule], f: &mut Facts) -> Result<()> {
    if !rules.iter().any(|r| r.action == RuleAction::AutoApprove && r.trust.is_some()) {
        return Ok(());
    }
    let pol = super::trust::policy(store, space)?;
    let mut out = Vec::new();
    for (table, column) in super::trust::columns_of(cs) {
        out.push(super::trust::record(store, workbook, &table, &column, &cs.proposer, &pol)?);
    }
    f.records = Some(out);
    Ok(())
}

/// The facts of `cs` as rules read them: [`Facts::of`] with the proposer's records loaded.
pub fn facts_for(store: &Store, space: &str, workbook: &str, cs: &Changeset, rules: &[PolicyRule]) -> Result<Facts> {
    let mut f = Facts::of(cs);
    load_records(store, space, workbook, cs, rules, &mut f)?;
    Ok(f)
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
        && m.premise_moved.is_none_or(|p| p == f.premise_moved)
        // Unknown (no read proof) matches neither: a rule about read rows cannot hold.
        && m.unread_rows.is_none_or(|u| f.unread_rows == Some(u))
        && m.amount.as_ref().is_none_or(|a| a.holds(f.amount(a)))
}

fn pct(x: f64) -> String {
    let p = x * 100.0;
    if (p - p.round()).abs() < 0.05 { format!("{p:.0}%") } else { format!("{p:.1}%") }
}

/// Why the proposer's records do not meet a rule's bar (None: they do).
fn below_bar(bar: Option<&TrustBar>, f: &Facts) -> Option<String> {
    let Some(bar) = bar else {
        return Some("the rule names no track record an agent must have earned (an owner sets one)".into());
    };
    let Some(records) = &f.records else {
        return Some("the agent's track record could not be read".into());
    };
    if records.is_empty() && !f.kinds.iter().all(|k| *k == "descriptions") {
        return Some("the change writes no column a record is kept for".into());
    }
    for r in records {
        let col = if r.column == "*" { format!("rows added to or deleted from {}", r.table) } else { format!("{}.{}", r.table, r.column) };
        if r.decided < bar.min_outcomes {
            return Some(format!("the agent has {} decided outcome{} on {col}, fewer than the rule's {}", r.decided, if r.decided == 1 { "" } else { "s" }, bar.min_outcomes));
        }
        let rate = r.effective_rate().unwrap_or(0.0);
        if rate < bar.min_rate {
            return Some(format!("the agent's changes to {col} were kept {} of the time, below the rule's {}", pct(rate), pct(bar.min_rate)));
        }
    }
    None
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
        below_bar(rule.trust.as_ref(), f)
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
            "rule": self.rule.as_ref().map(|r| json!({ "id": r.id, "name": r.name, "action": r.action, "approvals": r.approvals, "role": r.role, "max_rows": r.max_rows, "sample": r.sample, "trust": r.trust, "require_read": r.require_read, "digest": r.digest() })),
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
        if let Some(a) = &mut r.when.amount {
            a.table = a.table.trim().to_string();
            a.column = a.column.trim().to_string();
            if a.table.is_empty() || a.column.is_empty() || a.table.chars().count() > 100 || a.column.chars().count() > 100 {
                bail!(crate::auth::bad_request(format!("rule {n}: an amount condition names a table and a column (at most 100 characters each)")));
            }
            if a.at_least.is_none() && a.at_most.is_none() {
                bail!(crate::auth::bad_request(format!("rule {n}: an amount condition gives a least or a most amount")));
            }
            if [a.at_least, a.at_most].iter().flatten().any(|v| !v.is_finite() || *v < 0.0) {
                bail!(crate::auth::bad_request(format!("rule {n}: amounts are sizes: zero or more")));
            }
            if let (Some(lo), Some(hi)) = (a.at_least, a.at_most) {
                if lo > hi {
                    bail!(crate::auth::bad_request(format!("rule {n}: its least amount is more than its most amount")));
                }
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
                    sm.amount_column = sm.amount_column.take().map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
                    if sm.by_amount() && sm.amount_column.is_none() {
                        bail!(crate::auth::bad_request(format!("rule {n}: sampling by amount needs the amount column")));
                    }
                    if sm.amount_column.as_ref().is_some_and(|c| c.chars().count() > 100) {
                        bail!(crate::auth::bad_request(format!("rule {n}: name an amount column of at most 100 characters")));
                    }
                    if sm.stages.is_some_and(|s| !(1..=4).contains(&s)) {
                        bail!(crate::auth::bad_request(format!("rule {n}: a sample is drawn in 1 to 4 stages")));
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
                r.trust = None;
            }
            RuleAction::AutoApprove => {
                if r.max_rows.is_some_and(|m| m == 0 || m > AUTO_ROWS_MAX) {
                    bail!(crate::auth::bad_request(format!("rule {n}: an automatic approval covers 1 to {AUTO_ROWS_MAX} rows")));
                }
                if r.when.kinds.iter().any(|k| k == "delete") {
                    bail!(crate::auth::bad_request(format!("rule {n}: deletes are never approved automatically")));
                }
                // Approval in advance only for agents that earned it (the owner's decision).
                match &r.trust {
                    None => bail!(crate::auth::bad_request(format!(
                        "rule {n}: an automatic approval names the track record an agent must have earned on each column it changes (a kept rate and a least number of outcomes)"
                    ))),
                    Some(b) if !(0.5..=1.0).contains(&b.min_rate) => bail!(crate::auth::bad_request(format!("rule {n}: the least kept rate is between 50% and 100%"))),
                    Some(b) if !(1..=1000).contains(&b.min_outcomes) => bail!(crate::auth::bad_request(format!("rule {n}: the least number of outcomes is 1 to 1,000"))),
                    Some(_) => {}
                }
                r.approvals = None;
                r.role = None;
                r.sample = None;
                r.require_read = None;
            }
            RuleAction::Block => {
                r.approvals = None;
                r.role = None;
                r.max_rows = None;
                r.sample = None;
                r.trust = None;
                r.require_read = None;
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

    fn record(column: &str, kept: u64, decided: u64) -> super::super::trust::Trust {
        super::super::trust::Trust { table: "Ledger".into(), column: column.into(), writes: decided, kept, decided, rate: Some(kept as f64 / decided.max(1) as f64), established: true, ..Default::default() }
    }

    fn facts(kinds: &[&'static str], rows: u64, tainted: bool) -> Facts {
        Facts {
            tables: vec!["Ledger".into()], kinds: kinds.iter().copied().collect(), rows, columns: ["amount".to_string()].into(), tainted, agent: "c1".into(), checks_ok: true,
            premise_moved: false, unread_rows: None, amounts: Vec::new(), records: Some(vec![record("amount", 49, 50)]),
        }
    }

    fn rule(name: &str, action: RuleAction, when: RuleMatch) -> PolicyRule {
        let trust = (action == RuleAction::AutoApprove).then_some(TrustBar { min_rate: 0.95, min_outcomes: 20 });
        PolicyRule { id: name.into(), name: name.into(), when, action, approvals: None, role: None, max_rows: None, sample: None, trust, require_read: None }
    }

    #[test]
    fn automatic_approval_needs_an_earned_record_on_every_column() {
        let auto = rule("trusted", RuleAction::AutoApprove, RuleMatch::default());
        let people = rule("people", RuleAction::Require, RuleMatch::default());
        let rules = vec![auto.clone(), people];
        assert_eq!(route(&rules, &facts(&["update"], 10, false)).rule.map(|r| r.name), Some("trusted".into()));
        // Too few outcomes, a rate below the bar, no record read: the next rule decides.
        for recs in [Some(vec![record("amount", 10, 10)]), Some(vec![record("amount", 40, 50)]), None] {
            let f = Facts { records: recs, ..facts(&["update"], 10, false) };
            let r = route(&rules, &f);
            assert_eq!(r.rule.map(|r| r.name), Some("people".into()));
            assert_eq!(r.skipped.len(), 1, "{:?}", r.skipped);
        }
        // A stored rule without a bar approves nothing.
        let bare = PolicyRule { trust: None, ..auto };
        assert!(route(&[bare], &facts(&["update"], 10, false)).rule.is_none());
        // And a rule cannot be saved without one.
        let mut bad = vec![PolicyRule { trust: None, ..rule("x", RuleAction::AutoApprove, RuleMatch::default()) }];
        assert!(validate(&mut bad).is_err());
    }

    #[test]
    fn rules_can_match_amounts_and_fail_safe_when_not_valued() {
        let big = AmountMatch { table: "Payments".into(), column: "amount".into(), at_least: Some(10_000.0), at_most: None };
        let small = AmountMatch { table: "payments".into(), column: "Amount".into(), at_least: None, at_most: Some(1_000.0) };
        assert_eq!(big.valuation_id(), small.valuation_id(), "one valuation per table and column, whatever the case");
        let two = PolicyRule { approvals: Some(2), ..rule("two over 10k", RuleAction::Require, RuleMatch { amount: Some(big.clone()), ..Default::default() }) };
        let auto = rule("small, automatic", RuleAction::AutoApprove, RuleMatch { amount: Some(small.clone()), ..Default::default() });
        let rules = vec![two.clone(), auto.clone()];
        let with = |v: Option<f64>| Facts { amounts: vec![(big.valuation_id(), v)], ..facts(&["insert"], 1, false) };
        let name = |f: &Facts| route(&rules, f).rule.map(|r| r.name);
        assert_eq!(name(&with(Some(25_000.0))), Some("two over 10k".into()));
        assert_eq!(name(&with(Some(10_000.0))), Some("two over 10k".into()), "at least is inclusive");
        assert_eq!(name(&with(Some(400.0))), Some("small, automatic".into()));
        assert_eq!(name(&with(Some(5_000.0))), None, "between the two: the default");
        // Not valued (the valuation failed, or the rule is newer than the proposal): the
        // stricter rule applies, the looser one does not.
        for f in [with(None), facts(&["insert"], 1, false)] {
            assert_eq!(name(&f), Some("two over 10k".into()));
            assert!(route(std::slice::from_ref(&auto), &f).rule.is_none());
        }
        // One valuation for both rules; the column is quoted, not read as SQL.
        let v = amount_valuations(&rules);
        assert_eq!(v.len(), 1);
        let odd = AmountMatch { column: "a\"b".into(), ..big.clone() }.valuation();
        assert!(odd.expr.contains("\"a\"\"b\""), "{}", odd.expr);
        // Checked before saving.
        for bad in [
            AmountMatch { at_least: None, ..big.clone() },
            AmountMatch { at_least: Some(-1.0), ..big.clone() },
            AmountMatch { at_least: Some(f64::NAN), ..big.clone() },
            AmountMatch { at_most: Some(5.0), ..big.clone() },
            AmountMatch { column: " ".into(), ..big.clone() },
        ] {
            let mut list = vec![rule("x", RuleAction::Require, RuleMatch { amount: Some(bad.clone()), ..Default::default() })];
            assert!(validate(&mut list).is_err(), "{bad:?}");
        }
        let mut ok = vec![two];
        validate(&mut ok).unwrap();
        // Rules without an amount keep their digest.
        let plain = rule("plain", RuleAction::Block, RuleMatch { min_rows: Some(5), ..Default::default() });
        assert!(!serde_json::to_string(&plain).unwrap().contains("amount"));
    }

    #[test]
    fn rules_can_match_evidence_that_moved() {
        let moved = rule("moved", RuleAction::Require, RuleMatch { premise_moved: Some(true), ..Default::default() });
        assert!(route(std::slice::from_ref(&moved), &facts(&["update"], 1, false)).rule.is_none());
        let f = Facts { premise_moved: true, ..facts(&["update"], 1, false) };
        assert_eq!(route(&[moved], &f).rule.map(|r| r.name), Some("moved".into()));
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
