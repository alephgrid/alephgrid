//! Agent Change Assurance Report (docs/SECURITY.md, "Assurance report"): one signed document
//! of record, one to three printed pages, that says for a space and a period what agents
//! changed, who could decide, whether separation of duties held, which rules and controls were
//! in force, and whether the history is intact. It holds counts and ids, never table names,
//! column names or cell values.
//!
//! `GET /api/spaces/{id}/assurance?from=MS&to=MS` (owners and auditors of the space; anyone
//! else gets "not found") returns the HTML as an attachment. `alephgrid assurance report`
//! fetches it from a running server, or with `--data-dir` makes it from a stopped server's
//! data directory with the same code ([`report_offline`]); `alephgrid assurance verify`
//! checks it offline.
//!
//! Signing. The report's data is embedded as JSON in
//! `<script type="application/json" id="assurance-data">`. The digest is the SHA-256 (hex) of
//! exactly the bytes between that tag and its `</script>`. The evidence key signs the
//! statement `alephgrid-assurance\n` followed by the digest, with Ed25519 and ML-DSA-65
//! ([`ledger::Ledger::sign_evidence`]); the signatures, the key ids and the public keys are in
//! `<script type="application/json" id="assurance-signature">`. The visible page is a pure
//! function of those two blocks, so the verifier renders it again and compares byte for byte:
//! a changed number on the page fails as surely as a changed number in the data.
//!
//! Making a report is audited (`assurance_report_exported`) and leaves an `evidence` receipt
//! that names the digest.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anyhow::{anyhow, bail, Context, Result};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::auth::{Cap, MemberKind, OrgRole, Principal, Space, SpaceRole};
use crate::governance::ledger::{self, Receipt};
use crate::governance::policy::{RuleAction, SpacePolicy};
use crate::http::{blocking, ApiResult};
use crate::state::{Shared, Work};

/// What the data block says it is.
pub const REPORT: &str = "alephgrid-assurance";
/// The data layout this version writes.
pub const FORMAT: u32 = 1;
/// The prefix of the statement the evidence key signs.
pub const STATEMENT: &str = "alephgrid-assurance\n";
/// Receipts the report links to for verification.
pub const LINKS: usize = 5;
/// Most items listed per exception kind or violation list.
pub const LISTED: usize = 5;
const DATA_OPEN: &str = r#"<script type="application/json" id="assurance-data">"#;
const SIG_OPEN: &str = r#"<script type="application/json" id="assurance-signature">"#;
const CLOSE: &str = "</script>";
const DAY_MS: u64 = 86_400_000;
/// Default period when none is given: the last 90 days.
const DEFAULT_DAYS: u64 = 90;
/// Most receipts one report reads.
const MAX_RECEIPTS: i64 = 500_000;

// ---------------------------------------------------------------------------------------------
// The report's data (the signed block).

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReportData {
    pub report: String,
    pub format: u32,
    pub server_version: String,
    pub space: SpaceRef,
    pub period: Period,
    pub generated_at_ms: u64,
    pub evidence_kid: String,
    pub evidence_pq_kid: String,
    pub changes: ChangeCounts,
    /// The bars of the space's `auto_approve` rules.
    pub trust_bars: Vec<TrustRow>,
    pub deciders: Deciders,
    pub separation: Separation,
    pub rules: Rules,
    pub checks: Checks,
    pub exposure: Exposure,
    pub sampling: Sampling,
    pub integrity: Integrity,
    pub exceptions: Exceptions,
    pub verify: VerifyLinks,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SpaceRef {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Period {
    pub from_ms: u64,
    pub to_ms: u64,
}

/// Agent changes in the period. Changesets are counted once per outcome.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChangeCounts {
    /// Changesets agents proposed in the period (the workbooks' changeset records).
    pub proposed: u64,
    /// Changesets applied in the period (`change` receipts with state `applied`).
    pub applied: u64,
    /// Of those, applied on a person's approval.
    pub approved_by_people: u64,
    /// Of those, applied at proposal by an `auto_approve` rule.
    pub auto_approved: u64,
    pub rejected: u64,
    pub reverted: u64,
    /// Went stale (the workbook moved before approval).
    pub stale: u64,
    /// Approved, with the result at the source not known.
    pub outcome_unknown: u64,
    pub withdrawn: u64,
    /// Waiting for a decision when the report was made.
    pub pending_now: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TrustRow {
    pub rule: String,
    /// Absent: the rule has no bar and approves nothing.
    pub min_rate: Option<f64>,
    pub min_outcomes: Option<u64>,
    pub max_rows: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Deciders {
    /// The least role that decides on agent proposals.
    pub decide_role: String,
    pub allow_self_approval: bool,
    pub roles: Vec<RoleRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RoleRow {
    pub role: String,
    /// Distinct people whose highest role in the space is this one.
    pub people: u64,
    /// Identity-provider groups granted this role.
    pub groups: u64,
    pub decides: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Separation {
    pub held: bool,
    pub violations: u64,
    /// Changesets with at least one person's approval in the period.
    pub changesets_checked: u64,
    /// Approvals checked (final decisions and approvals under rules).
    pub approvals_checked: u64,
    /// Approvals made in single-user mode, where no second person exists.
    pub unattributed: u64,
    pub list: Vec<Violation>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Violation {
    pub workbook: String,
    pub changeset: String,
    /// `acts_for`, `proposer` or `twice`.
    pub kind: String,
    pub receipt: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Rules {
    pub digest: String,
    pub changed_in_period: u64,
    pub list: Vec<RuleRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RuleRow {
    pub id: String,
    pub action: String,
    /// What it matches, as counts and kinds (never table or column names).
    pub scope: String,
    pub terms: String,
    pub digest: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Checks {
    pub workbooks: u64,
    /// Workbooks that could not be read, by id.
    pub unread: Vec<String>,
    /// Proposals in the period that ran the workbook's checks.
    pub proposals_checked: u64,
    pub ran_at_proposal: u64,
    pub failed_at_proposal: u64,
    pub defined_now: u64,
    pub ran_now: u64,
    pub failed_now: u64,
    pub locks: Vec<LockRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LockRow {
    pub workbook: String,
    pub id: String,
    /// The last locked day.
    pub through: String,
    pub rows: u64,
    pub set_at_ms: u64,
    /// The locked rows still match the proof (None: could not be verified).
    pub intact: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Exposure {
    pub budgets: u64,
    pub refuse: u64,
    pub block_approval: u64,
    /// Changesets that drew on a budget in the period.
    pub changesets: u64,
    /// Of those, still counted (pending or applied).
    pub counted: u64,
    /// Of those, given back (rejected, withdrawn, stale, failed or reverted).
    pub given_back: u64,
    /// The highest use of any budget now, as a share of its limit.
    pub highest_use: Option<f64>,
    pub past_limit: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sampling {
    pub list: Vec<SampleRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SampleRow {
    pub workbook: String,
    pub changeset: String,
    pub population: u64,
    pub sampled: u64,
    pub marked: u64,
    pub wrong: u64,
    pub tolerable: f64,
    pub confidence: f64,
    /// `accept`, `full_review`, `reject` or `incomplete`.
    pub decision: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Integrity {
    /// Receipts written in the period, across the server.
    pub receipts_all: u64,
    /// Of those, receipts of this space.
    pub receipts_space: u64,
    pub checkpoints: u64,
    pub first: Option<CheckpointRef>,
    pub last: Option<CheckpointRef>,
    /// Checkpoints whose signature verified with the checkpoint key.
    pub signatures_ok: u64,
    /// Checkpoints whose root was rebuilt from the stored log.
    pub roots_rebuilt: u64,
    /// The consistency proof from the first to the last checkpoint verified (None: fewer than
    /// two checkpoints).
    pub consistent: Option<bool>,
    /// Receipts of this space after the last checkpoint of the period.
    pub uncovered: u64,
    /// Witness cosignatures on the period's checkpoints.
    pub cosignatures: u64,
    /// Distinct witnesses that gave them.
    pub witnesses: u64,
    /// Witnesses the server is set to ask (`--witness`); 0: not configured.
    #[serde(default)]
    pub witnesses_configured: u64,
    pub quorum: u64,
    /// The server sends sealed checkpoints to a public anchor (`--tsa-url`, `--ots-calendar`).
    #[serde(default)]
    pub anchors_configured: bool,
    pub anchors: Vec<AnchorRow>,
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CheckpointRef {
    pub size: u64,
    pub root: String,
    pub at_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AnchorRow {
    pub size: u64,
    pub kind: String,
    pub state: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Exceptions {
    pub stale: Vec<ExceptionRow>,
    pub stale_total: u64,
    pub unknown: Vec<ExceptionRow>,
    pub unknown_total: u64,
    pub drift: Vec<ExceptionRow>,
    pub drift_total: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExceptionRow {
    pub workbook: String,
    /// A changeset, write-back attempt or linked-table id.
    pub id: String,
    pub at_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VerifyLinks {
    pub origin: Option<String>,
    /// What the sample was drawn from: `checkpoint root`, `last receipt` or `none`.
    pub seed_from: String,
    pub seed: String,
    pub population: u64,
    pub links: Vec<LinkRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LinkRow {
    pub seq: u64,
    pub at_ms: u64,
    pub what: String,
    pub hash: String,
    pub url: String,
}

// ---------------------------------------------------------------------------------------------
// What the report is built from. The server gathers it (`gather`); tests write it by hand.

#[derive(Debug, Clone, Default)]
pub struct Inputs {
    pub space: SpaceRef,
    pub decide_role: Option<SpaceRole>,
    pub allow_self_approval: bool,
    pub from_ms: u64,
    pub to_ms: u64,
    pub generated_at_ms: u64,
    pub evidence_kid: String,
    pub evidence_pq_kid: String,
    /// `(kind, principal, role)`: grants, organization and instance admins (as owners).
    pub members: Vec<(MemberKind, String, SpaceRole)>,
    /// The approval rules in force now (None: none set).
    pub policy: Option<SpacePolicy>,
    /// The space's receipts written in the period, in order.
    pub receipts: Vec<Receipt>,
    /// Agent connection id → the user id it acts for.
    pub acts_for: BTreeMap<String, String>,
    /// Approvals recorded under `require` rules in the period.
    pub approvals: Vec<ApprovalRow>,
    pub workbooks: Vec<WorkbookFacts>,
    pub exposure: Exposure,
    pub samples: Vec<SampleRow>,
    pub integrity: Integrity,
    /// Write-backs whose outcome at the source is not known.
    pub writebacks: Vec<ExceptionRow>,
    /// Linked tables flagged for drift.
    pub drift: Vec<ExceptionRow>,
    pub origin: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ApprovalRow {
    pub workbook: String,
    pub changeset: String,
    pub approver: String,
    pub digest: String,
}

/// What one workbook says about itself.
#[derive(Debug, Clone, Default)]
pub struct WorkbookFacts {
    pub id: String,
    pub changesets: Vec<ChangesetFact>,
    pub locks: Vec<LockRow>,
    pub checks_defined: u64,
    pub checks_ran: u64,
    pub checks_failed: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ChangesetFact {
    pub id: String,
    pub state: String,
    pub proposer: String,
    pub created_at: u64,
    pub checks_ran: u64,
    pub checks_failed: u64,
}

// ---------------------------------------------------------------------------------------------
// Building the data.

fn role_name(r: SpaceRole) -> String {
    r.as_str().to_string()
}

/// The person a proposer acts for: `agent:<connection>` → `user:<id>`.
fn acts_for_of(proposer: &str, acts_for: &BTreeMap<String, String>) -> Option<String> {
    proposer.strip_prefix("agent:").and_then(|c| acts_for.get(c)).map(|u| format!("user:{u}"))
}

/// Separation of duties over the period's approvals. A violation is one of:
///
/// * `acts_for`: a person approved a change proposed by an agent that acts for that person
///   (a final approval, or one approval under a rule);
/// * `proposer`: the approver is the proposer itself;
/// * `twice`: one person gave two of the approvals a rule asked for on the same changeset and
///   effect digest (in `changeset_approvals`, or in the applying receipt's approval list).
///
/// Changes applied by an `auto_approve` rule have no person's approval and are not counted
/// here; approvals in single-user mode (`local`) cannot be attributed and are counted apart.
pub fn separation(receipts: &[Receipt], approvals: &[ApprovalRow], acts_for: &BTreeMap<String, String>) -> Separation {
    let mut out = Separation::default();
    let mut changesets = BTreeSet::new();
    let mut found = BTreeMap::new();
    type Found = BTreeMap<(String, String, String), Option<u64>>;
    fn flag(found: &mut Found, wb: &str, cs: &str, kind: &str, seq: Option<u64>) {
        found.entry((wb.to_string(), cs.to_string(), kind.to_string())).or_insert(seq);
    }
    let check = |found: &mut Found, out: &mut Separation, wb: &str, cs: &str, approver: &str, proposer: &str, seq: Option<u64>| {
        out.approvals_checked += 1;
        if approver == "local" || approver.is_empty() {
            out.unattributed += 1;
        } else if approver == proposer {
            flag(found, wb, cs, "proposer", seq);
        } else if acts_for_of(proposer, acts_for).as_deref() == Some(approver) {
            flag(found, wb, cs, "acts_for", seq);
        }
    };
    // The proposer of each changeset, from any receipt that names it.
    let mut proposers: BTreeMap<(String, String), String> = BTreeMap::new();
    let bodies: Vec<(&Receipt, Value)> = receipts.iter().map(|r| (r, serde_json::from_str(&r.body).unwrap_or(Value::Null))).collect();
    for (r, b) in &bodies {
        if let (Some(cs), Some(p)) = (b["changeset"].as_str(), b["proposer"].as_str()) {
            proposers.insert((r.workbook.clone().unwrap_or_default(), cs.to_string()), p.to_string());
        }
    }
    for (r, b) in &bodies {
        let Some(cs) = b["changeset"].as_str() else { continue };
        let wb = r.workbook.clone().unwrap_or_default();
        let proposer = b["proposer"].as_str().map(str::to_string).or_else(|| proposers.get(&(wb.clone(), cs.to_string())).cloned()).unwrap_or_default();
        let state = b["state"].as_str().unwrap_or("");
        let person_applied = r.kind == "change" && state == "applied" && b["auto_approved"] != json!(true) && !r.actor.starts_with("policy:");
        let rule_approval = r.kind == "decision" && state == "pending" && !b["approval"].is_null();
        if person_applied || rule_approval {
            changesets.insert((wb.clone(), cs.to_string()));
            check(&mut found, &mut out, &wb, cs, &r.actor, &proposer, Some(r.seq));
        }
        if person_applied {
            // The approvals a rule asked for, as the applying receipt lists them.
            let mut seen = BTreeSet::new();
            for a in b["approvals"].as_array().into_iter().flatten() {
                let who = a["approver"].as_str().unwrap_or("");
                if !who.is_empty() && who != "local" && !seen.insert(who.to_string()) {
                    flag(&mut found, &wb, cs, "twice", Some(r.seq));
                }
                if who != r.actor {
                    check(&mut found, &mut out, &wb, cs, who, &proposer, Some(r.seq));
                }
            }
        }
    }
    // Approvals stored under rules: one person, two approvals of one effect.
    let mut per: BTreeMap<(String, String, String, String), u64> = BTreeMap::new();
    for a in approvals {
        changesets.insert((a.workbook.clone(), a.changeset.clone()));
        *per.entry((a.workbook.clone(), a.changeset.clone(), a.digest.clone(), a.approver.clone())).or_default() += 1;
        let proposer = proposers.get(&(a.workbook.clone(), a.changeset.clone())).cloned().unwrap_or_default();
        if a.approver != "local" && (a.approver == proposer || acts_for_of(&proposer, acts_for).as_deref() == Some(a.approver.as_str())) {
            flag(&mut found, &a.workbook, &a.changeset, if a.approver == proposer { "proposer" } else { "acts_for" }, None);
        }
    }
    for ((wb, cs, _, who), n) in per {
        if n > 1 && who != "local" {
            flag(&mut found, &wb, &cs, "twice", None);
        }
    }
    out.changesets_checked = changesets.len() as u64;
    out.violations = found.len() as u64;
    out.held = out.violations == 0 && out.unattributed == 0;
    out.list = found.into_iter().take(LISTED).map(|((workbook, changeset, kind), receipt)| Violation { workbook, changeset, kind, receipt }).collect();
    out
}

/// A deterministic sample of `k` indexes below `n`, drawn from `seed`: index `i` comes from
/// the first 8 bytes of SHA-256(`seed:i`), taken modulo `n`, skipping repeats.
pub fn draw(seed: &str, n: usize, k: usize) -> Vec<usize> {
    let k = k.min(n);
    let mut picked = BTreeSet::new();
    let mut i = 0u64;
    while picked.len() < k && i < 10_000 {
        let h = Sha256::digest(format!("{seed}:{i}").as_bytes());
        let v = u64::from_be_bytes(h[..8].try_into().expect("8 bytes"));
        picked.insert((v % n as u64) as usize);
        i += 1;
    }
    picked.into_iter().collect()
}

fn rule_scope(r: &crate::governance::policy::PolicyRule) -> String {
    let w = &r.when;
    let mut parts = Vec::new();
    let n = |k: usize, one: &str, many: &str| format!("{k} {}", if k == 1 { one } else { many });
    if !w.tables.is_empty() {
        parts.push(n(w.tables.len(), "table", "tables"));
    }
    if !w.columns.is_empty() {
        parts.push(n(w.columns.len(), "column", "columns"));
    }
    if !w.kinds.is_empty() {
        parts.push(w.kinds.join(", "));
    }
    if !w.agents.is_empty() {
        parts.push(n(w.agents.len(), "agent", "agents"));
    }
    match (w.min_rows, w.max_rows) {
        (Some(a), Some(b)) => parts.push(format!("{a} to {b} rows")),
        (Some(a), None) => parts.push(format!("at least {a} rows")),
        (None, Some(b)) => parts.push(format!("at most {b} rows")),
        _ => {}
    }
    if w.tainted == Some(true) {
        parts.push("tainted runs".into());
    }
    if parts.is_empty() {
        "any change".into()
    } else {
        parts.join("; ")
    }
}

fn rule_terms(r: &crate::governance::policy::PolicyRule) -> String {
    match r.action {
        RuleAction::Block => "refused at proposal".into(),
        RuleAction::Require => {
            let mut t = format!("{} approval(s) by {} or above, none by the person the agent acts for", r.approvals.unwrap_or(1), r.role.map(role_name).unwrap_or_else(|| "the deciding role".into()));
            if let Some(s) = &r.sample {
                t.push_str(&format!("; sampled sign-off at {}% tolerable error, {}% confidence", pct(s.tolerable_rate), pct(s.confidence)));
            }
            t
        }
        RuleAction::AutoApprove => match &r.trust {
            Some(b) => format!(
                "applied at proposal for agents kept at {}% or more over at least {} outcomes; up to {} rows; never deletes, tainted runs or failing checks",
                pct(b.min_rate),
                b.min_outcomes,
                r.max_rows.unwrap_or(crate::governance::policy::AUTO_ROWS)
            ),
            None => "no trust bar: approves nothing".into(),
        },
    }
}

fn action_name(a: RuleAction) -> &'static str {
    match a {
        RuleAction::AutoApprove => "auto_approve",
        RuleAction::Require => "require",
        RuleAction::Block => "block",
    }
}

/// The report's data from what was gathered.
pub fn build(i: &Inputs) -> ReportData {
    let none = SpacePolicy { rules: Vec::new(), digest: String::new(), updated_by: None, updated_at: None };
    let policy = i.policy.as_ref().unwrap_or(&none);
    let in_period = |ms: u64| ms >= i.from_ms && ms <= i.to_ms;
    type Key = (String, String);
    let (mut applied, mut auto, mut rejected, mut reverted, mut stale, mut unknown, mut withdrawn) =
        (BTreeSet::<Key>::new(), BTreeSet::<Key>::new(), BTreeSet::<Key>::new(), BTreeSet::<Key>::new(), BTreeMap::<Key, u64>::new(), BTreeMap::<Key, u64>::new(), BTreeSet::<Key>::new());
    let mut policy_changes = 0;
    for r in &i.receipts {
        let b: Value = serde_json::from_str(&r.body).unwrap_or(Value::Null);
        if b["action"] == json!("policy_rules_changed") {
            policy_changes += 1;
        }
        let Some(cs) = b["changeset"].as_str() else { continue };
        let key = (r.workbook.clone().unwrap_or_default(), cs.to_string());
        match (r.kind.as_str(), b["state"].as_str().unwrap_or("")) {
            ("change", "applied") => {
                if b["auto_approved"] == json!(true) {
                    auto.insert(key.clone());
                }
                applied.insert(key);
            }
            (_, "rejected") => {
                rejected.insert(key);
            }
            (_, "reverted") => {
                reverted.insert(key);
            }
            (_, "stale") => {
                stale.entry(key).or_insert(r.at_ms);
            }
            (_, "unknown") => {
                unknown.entry(key).or_insert(r.at_ms);
            }
            (_, "withdrawn") => {
                withdrawn.insert(key);
            }
            _ => {}
        }
    }
    let mut changes = ChangeCounts::default();
    let mut checks = Checks { workbooks: i.workbooks.len() as u64, ..Default::default() };
    for w in &i.workbooks {
        if w.error.is_some() {
            checks.unread.push(w.id.clone());
        }
        for c in w.changesets.iter().filter(|c| c.proposer.starts_with("agent:")) {
            let key = (w.id.clone(), c.id.clone());
            if in_period(c.created_at) {
                changes.proposed += 1;
                if c.checks_ran > 0 {
                    checks.proposals_checked += 1;
                    checks.ran_at_proposal += c.checks_ran;
                    checks.failed_at_proposal += c.checks_failed;
                }
                if c.state == "stale" {
                    stale.entry(key.clone()).or_insert(c.created_at);
                }
            }
            if c.state == "pending" && c.created_at <= i.to_ms {
                changes.pending_now += 1;
            }
            if c.state == "unknown" {
                unknown.entry(key).or_insert(c.created_at);
            }
        }
        checks.defined_now += w.checks_defined;
        checks.ran_now += w.checks_ran;
        checks.failed_now += w.checks_failed;
        checks.locks.extend(w.locks.iter().cloned());
    }
    changes.applied = applied.len() as u64;
    changes.auto_approved = auto.len() as u64;
    changes.approved_by_people = changes.applied - changes.auto_approved;
    changes.rejected = rejected.len() as u64;
    changes.reverted = reverted.len() as u64;
    changes.stale = stale.len() as u64;
    changes.withdrawn = withdrawn.len() as u64;

    let trust_bars = policy
        .rules
        .iter()
        .filter(|r| r.action == RuleAction::AutoApprove)
        .map(|r| TrustRow { rule: r.id.clone(), min_rate: r.trust.as_ref().map(|t| t.min_rate), min_outcomes: r.trust.as_ref().map(|t| t.min_outcomes), max_rows: r.max_rows.unwrap_or(crate::governance::policy::AUTO_ROWS) })
        .collect();

    // Who could decide: each principal at its highest role.
    let decide = i.decide_role.unwrap_or(SpaceRole::Owner).max(SpaceRole::Editor);
    let mut best: BTreeMap<(bool, String), SpaceRole> = BTreeMap::new();
    for (kind, principal, role) in &i.members {
        let e = best.entry((matches!(kind, MemberKind::Group), principal.clone())).or_insert(*role);
        *e = (*e).max(*role);
    }
    let roles = [SpaceRole::Owner, SpaceRole::Editor, SpaceRole::Auditor, SpaceRole::Viewer]
        .into_iter()
        .map(|role| RoleRow {
            role: role_name(role),
            people: best.iter().filter(|((g, _), r)| !*g && **r == role).count() as u64,
            groups: best.iter().filter(|((g, _), r)| *g && **r == role).count() as u64,
            decides: role >= decide,
        })
        .collect();

    let separation = separation(&i.receipts, &i.approvals, &i.acts_for);
    let rules = Rules {
        digest: policy.digest.clone(),
        changed_in_period: policy_changes,
        list: policy.rules.iter().map(|r| RuleRow { id: r.id.clone(), action: action_name(r.action).into(), scope: rule_scope(r), terms: rule_terms(r), digest: r.digest() }).collect(),
    };

    // Exceptions, by id only.
    let rows = |m: &BTreeMap<Key, u64>| m.iter().map(|((w, c), at)| ExceptionRow { workbook: w.clone(), id: c.clone(), at_ms: Some(*at) }).collect::<Vec<_>>();
    let mut unknown_rows = rows(&unknown);
    for w in &i.writebacks {
        if !unknown_rows.iter().any(|u| u.workbook == w.workbook && u.id == w.id) {
            unknown_rows.push(w.clone());
        }
    }
    changes.outcome_unknown = unknown_rows.len() as u64;
    let stale_rows = rows(&stale);
    let exceptions = Exceptions {
        stale_total: stale_rows.len() as u64,
        stale: stale_rows.into_iter().take(LISTED).collect(),
        unknown_total: unknown_rows.len() as u64,
        unknown: unknown_rows.into_iter().take(LISTED).collect(),
        drift_total: i.drift.len() as u64,
        drift: i.drift.iter().take(LISTED).cloned().collect(),
    };

    // Receipts to verify: drawn from the root of the period's last checkpoint, among the
    // receipts the public page serves (changes and decisions; never reads, outcomes or
    // evidence downloads): those about a changeset that checkpoint covers, else any it covers,
    // else any of the period.
    let public: Vec<&Receipt> = i.receipts.iter().filter(|r| crate::governance::verify::PUBLIC_KINDS.contains(&r.kind.as_str())).collect();
    let covered = |r: &&&Receipt| i.integrity.last.as_ref().is_some_and(|c| r.seq <= c.size);
    let about_change = |r: &&&Receipt| serde_json::from_str::<Value>(&r.body).ok().is_some_and(|b| b["changeset"].is_string());
    let mut population: Vec<&Receipt> = public.iter().filter(covered).filter(about_change).copied().collect();
    if population.is_empty() {
        population = public.iter().filter(covered).copied().collect();
    }
    if population.is_empty() {
        population = public.clone();
    }
    let (seed_from, seed) = match (&i.integrity.last, i.receipts.last()) {
        (Some(c), _) => ("checkpoint root", c.root.clone()),
        (None, Some(r)) => ("last receipt", r.hash.clone()),
        (None, None) => ("none", String::new()),
    };
    let base = i.origin.as_deref().unwrap_or("").trim_end_matches('/').to_string();
    let links = draw(&seed, population.len(), LINKS)
        .into_iter()
        .map(|ix| {
            let r = population[ix];
            let b: Value = serde_json::from_str(&r.body).unwrap_or(Value::Null);
            let what = match (b["changeset"].as_str(), b["state"].as_str()) {
                (Some(cs), Some(st)) => format!("{} {st} {cs}", r.kind),
                (Some(cs), None) => format!("{} {cs}", r.kind),
                _ => r.kind.clone(),
            };
            LinkRow { seq: r.seq, at_ms: r.at_ms, what, hash: r.hash.clone(), url: format!("{base}/verify/r/{}", r.hash) }
        })
        .collect();

    ReportData {
        report: REPORT.into(),
        format: FORMAT,
        server_version: env!("CARGO_PKG_VERSION").into(),
        space: i.space.clone(),
        period: Period { from_ms: i.from_ms, to_ms: i.to_ms },
        generated_at_ms: i.generated_at_ms,
        evidence_kid: i.evidence_kid.clone(),
        evidence_pq_kid: i.evidence_pq_kid.clone(),
        changes,
        trust_bars,
        deciders: Deciders { decide_role: role_name(decide), allow_self_approval: i.allow_self_approval, roles },
        separation,
        rules,
        checks,
        exposure: i.exposure.clone(),
        sampling: Sampling { list: i.samples.clone() },
        integrity: Integrity { receipts_space: i.receipts.len() as u64, ..i.integrity.clone() },
        exceptions,
        verify: VerifyLinks { origin: i.origin.clone(), seed_from: seed_from.into(), seed, population: population.len() as u64, links },
    }
}

// ---------------------------------------------------------------------------------------------
// Signing, rendering and checking.

/// JSON safe inside a `<script>` element: `<`, `>` and `&` only occur in strings, and are
/// written as `\u` escapes, so the text parses to the same value.
fn script_json(v: &impl Serialize) -> Result<String> {
    Ok(serde_json::to_string(v)?.replace('<', "\\u003c").replace('>', "\\u003e").replace('&', "\\u0026"))
}

fn sha_hex(bytes: &[u8]) -> String {
    alephgrid_auth::hex(&Sha256::digest(bytes))
}

/// The signed page: the data block, its digest signed by the evidence key, the page drawn
/// from both. Returns the HTML and the digest.
pub fn sign_and_render(data: &ReportData, l: &ledger::Ledger) -> Result<(String, String)> {
    let data_text = script_json(data)?;
    let digest = sha_hex(data_text.as_bytes());
    let mut sig = l.sign_evidence(&format!("{STATEMENT}{digest}"))?;
    let public = l.evidence_public();
    sig["public_key"] = public["public_key"].clone();
    sig["pq_public_key"] = public["pq"]["public_key"].clone();
    let sig_text = script_json(&sig)?;
    Ok((render(data, &data_text, &sig_text)?, digest))
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c => o.push(c),
        }
    }
    o
}

fn num(n: u64) -> String {
    let s = n.to_string();
    let mut o = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            o.push(',');
        }
        o.push(c);
    }
    o
}

fn pct(x: f64) -> String {
    let v = x * 100.0;
    if (v - v.round()).abs() < 0.05 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

fn day(ms: u64) -> String {
    ledger::chrono_like(ms)[..10].to_string()
}

fn when(ms: u64) -> String {
    let t = ledger::chrono_like(ms);
    format!("{} {} UTC", &t[..10], &t[11..16])
}

fn mono(s: &str) -> String {
    format!("<span class=\"mono\">{}</span>", esc(s))
}

fn yes(b: bool) -> &'static str {
    if b {
        "Yes"
    } else {
        "No"
    }
}

/// A table: `head` cells (a leading `#` marks a number column), rows of ready HTML cells.
fn table(head: &[&str], rows: &[Vec<String>]) -> String {
    let numeric: Vec<bool> = head.iter().map(|h| h.starts_with('#')).collect();
    let mut o = String::from("<table><thead><tr>");
    for (h, n) in head.iter().zip(&numeric) {
        o.push_str(&format!("<th{}>{}</th>", if *n { " class=\"n\"" } else { "" }, esc(h.trim_start_matches('#'))));
    }
    o.push_str("</tr></thead><tbody>");
    for r in rows {
        o.push_str("<tr>");
        for (i, c) in r.iter().enumerate() {
            o.push_str(&format!("<td{}>{c}</td>", if numeric.get(i).copied().unwrap_or(false) { " class=\"n\"" } else { "" }));
        }
        o.push_str("</tr>");
    }
    o.push_str("</tbody></table>");
    o
}

const NONE: &str = "<p class=\"none\">None in this period.</p>";

const CSS: &str = r#"
@page { size: A4; margin: 15mm 15mm 16mm; }
:root { --paper: #FFFFFF; --canvas: #F6F5F1; --ink: #15171A; --muted: #5B5F66; --rule: #CFCCC4; --hair: #E4E2DC; --seal: #0F5F45;
  --serif: "Source Serif 4", Georgia, "Times New Roman", serif;
  --sans: "IBM Plex Sans", ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, sans-serif;
  --mono: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; color-scheme: light; }
* { box-sizing: border-box; }
html { background: var(--canvas); }
body { margin: 0; color: var(--ink); font: 9.5pt/1.45 var(--sans); }
.doc { max-width: 186mm; margin: 24px auto; background: var(--paper); padding: 16mm 15mm; border: 1px solid var(--hair); }
header { border-bottom: 2px solid var(--ink); padding-bottom: 10px; margin-bottom: 6px; }
.eyebrow { font: 600 7.5pt/1 var(--sans); letter-spacing: .08em; text-transform: uppercase; color: var(--muted); margin: 0 0 6px; }
h1 { font: 600 19pt/1.15 var(--serif); margin: 0 0 8px; }
h2 { font: 600 12pt/1.2 var(--serif); margin: 14px 0 4px; padding-top: 8px; border-top: 1px solid var(--rule); break-after: avoid; }
h3 { font: 600 9.5pt/1.3 var(--sans); margin: 8px 0 2px; }
p { margin: 3px 0; }
dl.meta { display: grid; grid-template-columns: max-content 1fr; gap: 1px 14px; margin: 0; font-size: 9pt; }
dl.meta dt { color: var(--muted); }
dl.meta dd { margin: 0; }
table { width: 100%; border-collapse: collapse; margin: 4px 0; font-size: 8.8pt; break-inside: avoid; }
th, td { text-align: left; padding: 2px 10px 2px 0; border-bottom: 1px solid var(--hair); vertical-align: top; }
th { font-weight: 600; color: var(--muted); border-bottom: 1px solid var(--rule); font-size: 7.5pt; text-transform: uppercase; letter-spacing: .04em; }
.n { text-align: right; font-variant-numeric: tabular-nums; }
.mono { font-family: var(--mono); font-size: 8pt; overflow-wrap: anywhere; }
.note { color: var(--muted); font-size: 8.3pt; }
.none { color: var(--muted); font-style: italic; }
.verdict { font-weight: 600; }
a { color: inherit; }
.signature { margin-top: 16px; border: 1px solid var(--seal); padding: 8px 12px 10px; break-inside: avoid; }
.signature h2 { color: var(--seal); border-top: 0; margin: 0 0 4px; padding: 0; display: flex; align-items: center; gap: 8px; }
.seal { width: 11px; height: 11px; border: 2px solid var(--seal); border-radius: 50%; display: inline-block; flex: none; }
@media print { html { background: none; } .doc { margin: 0; padding: 0; border: 0; max-width: none; } a { text-decoration: none; } }
@media (max-width: 640px) { .doc { margin: 0; padding: 16px; border: 0; } table { font-size: 8pt; } }
"#;

/// The witnesses in words. Not configured, configured with no cosignature yet, and the
/// count are three different answers: a bare zero would read as if witnesses existed.
pub fn witness_line(g: &Integrity) -> String {
    let set = match (g.witnesses_configured, g.quorum) {
        (0, _) => None,
        (n, 0) => Some(format!("{} configured, none required", num(n))),
        (n, q) => Some(format!("{} configured, {} required", num(n), num(q))),
    };
    match (set, g.cosignatures) {
        (None, 0) => "Witnesses: not configured. No outside witness cosigns this server's checkpoints.".into(),
        (Some(s), 0) if g.first.is_none() => format!("Witnesses: {s}. There is no checkpoint of the period to cosign."),
        (Some(s), 0) => format!("Witnesses: {s}. None cosigned a checkpoint of the period."),
        (set, c) => format!(
            "Witnesses: {} cosignature(s) from {} witness(es) on the period's checkpoints; {}.",
            num(c),
            num(g.witnesses),
            set.unwrap_or_else(|| "none configured now".into())
        ),
    }
}

/// The public anchors in words, the same way as [`witness_line`].
pub fn anchor_line(g: &Integrity) -> String {
    match (g.anchors_configured, g.anchors.len() as u64) {
        (false, 0) => "Anchors: not configured. This server does not stamp its checkpoints outside itself.".into(),
        (true, 0) if g.first.is_none() => "Anchors: configured. There is no checkpoint of the period to anchor.".into(),
        (true, 0) => "Anchors: configured, but no sealed checkpoint of the period is anchored yet.".into(),
        (configured, n) => format!("Anchors: {} public anchor(s) of the period's sealed checkpoints{}.", num(n), if configured { "" } else { "; none configured now" }),
    }
}

/// The page, drawn only from the data block and the signature block (both as embedded).
pub fn render(d: &ReportData, data_text: &str, sig_text: &str) -> Result<String> {
    let sig: Value = serde_json::from_str(sig_text).context("the signature block is not JSON")?;
    let digest = sha_hex(data_text.as_bytes());
    let mut h = String::new();
    let period = format!("{} to {}", day(d.period.from_ms), day(d.period.to_ms));
    h.push_str("<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">");
    h.push_str(&format!("<title>Agent Change Assurance Report: {} ({period})</title>", esc(&d.space.name)));
    h.push_str(&format!("<meta name=\"alephgrid-assurance-digest\" content=\"{digest}\"><style>{CSS}</style></head><body><main class=\"doc\">\n"));

    // 1. Who, when, signed by what.
    h.push_str("<header><p class=\"eyebrow\">Agent Change Assurance Report</p>");
    h.push_str(&format!("<h1>{}</h1><dl class=\"meta\">", esc(&d.space.name)));
    for (k, v) in [
        ("Period", format!("{period} (UTC, both days included)")),
        ("Space", mono(&d.space.id)),
        ("Generated", when(d.generated_at_ms)),
        ("Evidence key", format!("{} and {}", mono(&d.evidence_kid), mono(&d.evidence_pq_kid))),
        ("Server version", esc(&d.server_version)),
    ] {
        h.push_str(&format!("<dt>{k}</dt><dd>{v}</dd>"));
    }
    h.push_str("</dl></header>\n");
    h.push_str("<p class=\"note\">This report holds counts and ids only: no table names, column names or cell values. The evidence pack for the same period holds the detail behind every number.</p>\n");

    // 2. Agent changes.
    let c = &d.changes;
    h.push_str("<section><h2>Agent changes</h2>");
    let rows: Vec<Vec<String>> = [
        ("Proposed by agents", c.proposed),
        ("Applied", c.applied),
        ("&nbsp;&nbsp;approved by a person", c.approved_by_people),
        ("&nbsp;&nbsp;approved in advance by a rule (auto-approved)", c.auto_approved),
        ("Rejected", c.rejected),
        ("Reverted after being applied", c.reverted),
        ("Went stale before a decision", c.stale),
        ("Withdrawn by the agent", c.withdrawn),
        ("Outcome at the source unknown", c.outcome_unknown),
        ("Waiting for a decision when this report was made", c.pending_now),
    ]
    .into_iter()
    .map(|(k, v)| vec![k.to_string(), num(v)])
    .collect();
    h.push_str(&table(&["Changesets", "#Count"], &rows));
    h.push_str("<p class=\"note\">Proposed: changesets created in the period, from each workbook's records. Applied, rejected, reverted, stale and withdrawn: changesets with a signed receipt of that outcome in the period, each counted once.</p>");
    h.push_str("<h3>Trust bar for automatic approval</h3>");
    if d.trust_bars.is_empty() {
        h.push_str("<p>No rule approves changes in advance. Every change needs a person.</p>");
    } else {
        let rows: Vec<Vec<String>> = d
            .trust_bars
            .iter()
            .map(|t| match (t.min_rate, t.min_outcomes) {
                (Some(r), Some(n)) => vec![mono(&t.rule), format!("{}%", pct(r)), num(n), num(t.max_rows)],
                _ => vec![mono(&t.rule), "No bar: approves nothing".into(), String::new(), String::new()],
            })
            .collect();
        h.push_str(&table(&["Rule", "#Least kept rate", "#Least outcomes", "#Most rows"], &rows));
        h.push_str("<p class=\"note\">An agent qualifies only when its record on every column the change writes meets the bar. Deletes, tainted runs and failing checks are never approved in advance.</p>");
    }
    h.push_str("</section>\n");

    // 3. Who could decide.
    let s = &d.separation;
    h.push_str("<section><h2>Who could decide</h2>");
    let rows: Vec<Vec<String>> = d.deciders.roles.iter().map(|r| vec![esc(&r.role), num(r.people), num(r.groups), yes(r.decides).into()]).collect();
    h.push_str(&table(&["Role", "#People", "#Groups", "Decides on agent changes"], &rows));
    h.push_str(&format!(
        "<p>People decide from the role <b>{}</b> up. The space {} a person approve a change made by an agent that acts for them.</p>",
        esc(&d.deciders.decide_role),
        if d.deciders.allow_self_approval { "lets" } else { "does not let" }
    ));
    h.push_str(&format!(
        "<p class=\"verdict\">Separation of duties held: {}. Violations: {}.</p>",
        yes(s.held),
        num(s.violations)
    ));
    h.push_str(&format!(
        "<p class=\"note\">Checked {} approval(s) on {} changeset(s). A violation is an approval by the person the proposing agent acts for, an approval by the proposer itself, or one person giving two of the approvals a rule asks for on the same change. Automatic approvals involve no person and are not counted here.{}</p>",
        num(s.approvals_checked),
        num(s.changesets_checked),
        if s.unattributed > 0 { format!(" {} approval(s) were made in single-user mode, where no second person exists; separation cannot hold there.", num(s.unattributed)) } else { String::new() }
    ));
    if !s.list.is_empty() {
        let rows: Vec<Vec<String>> = s
            .list
            .iter()
            .map(|v| {
                let what = match v.kind.as_str() {
                    "acts_for" => "approved by the person the agent acts for",
                    "proposer" => "approved by its proposer",
                    _ => "one person gave two approvals",
                };
                vec![mono(&v.changeset), mono(&v.workbook), what.into(), v.receipt.map(|r| format!("#{r}")).unwrap_or_default()]
            })
            .collect();
        h.push_str(&table(&["Changeset", "Workbook", "Violation", "Receipt"], &rows));
    }
    h.push_str("</section>\n");

    // 4. Rules in force.
    h.push_str("<section><h2>Rules in force</h2>");
    if d.rules.list.is_empty() {
        h.push_str("<p>No approval rules. One person with the deciding role approves each change, with separation of duties.</p>");
    } else {
        let rows: Vec<Vec<String>> = d.rules.list.iter().map(|r| vec![mono(&r.id), esc(&r.action), esc(&r.scope), esc(&r.terms)]).collect();
        h.push_str(&table(&["Rule", "Action", "Matches", "Terms"], &rows));
        h.push_str("<p class=\"note\">The first matching rule decides; a change no rule matches needs one person. Rule names and the tables they name are in the evidence pack.</p>");
    }
    h.push_str(&format!(
        "<p>Rule set digest {}. Changed {} time(s) in the period.</p>",
        mono(if d.rules.digest.is_empty() { "none" } else { &d.rules.digest }),
        num(d.rules.changed_in_period)
    ));
    h.push_str("</section>\n");

    // 5. Checks and period locks.
    let k = &d.checks;
    h.push_str("<section><h2>Checks and period locks</h2>");
    h.push_str(&table(
        &["Checks", "#Ran", "#Passed", "#Failed"],
        &[
            vec![format!("With the {} proposal(s) of the period that ran checks", num(k.proposals_checked)), num(k.ran_at_proposal), num(k.ran_at_proposal - k.failed_at_proposal.min(k.ran_at_proposal)), num(k.failed_at_proposal)],
            vec![format!("Run again when this report was made ({} defined)", num(k.defined_now)), num(k.ran_now), num(k.ran_now - k.failed_now.min(k.ran_now)), num(k.failed_now)],
        ],
    ));
    h.push_str("<p class=\"note\">An agent change applies only when every check passes after it.</p>");
    h.push_str("<h3>Locked periods</h3>");
    if k.locks.is_empty() {
        h.push_str("<p class=\"none\">No locked periods.</p>");
    } else {
        let rows: Vec<Vec<String>> = k
            .locks
            .iter()
            .map(|l| vec![mono(&l.id), mono(&l.workbook), esc(&l.through), num(l.rows), day(l.set_at_ms), l.intact.map(|b| if b { "Yes" } else { "No: the rows changed" }).unwrap_or("Not verified").into()])
            .collect();
        h.push_str(&table(&["Lock", "Workbook", "Locked through", "#Rows", "Set on", "Intact now"], &rows));
        h.push_str("<p class=\"note\">Intact: the locked rows match the proof taken when the period was locked, recomputed when this report was made.</p>");
    }
    if !k.unread.is_empty() {
        h.push_str(&format!("<p>Could not be read for this report: {}.</p>", k.unread.iter().map(|w| mono(w)).collect::<Vec<_>>().join(", ")));
    }
    h.push_str("</section>\n");

    // 6. Exposure and sampling.
    let e = &d.exposure;
    h.push_str("<section><h2>Exposure and sampling</h2>");
    if e.budgets == 0 {
        h.push_str("<p>No exposure budgets are set for agents in this space.</p>");
    } else {
        h.push_str(&table(
            &["Exposure budgets", "#Count"],
            &[
                vec!["Budgets in force (refuse past the limit)".into(), num(e.refuse)],
                vec!["Budgets in force (block approval past the limit)".into(), num(e.block_approval)],
                vec!["Changesets that drew on a budget in the period".into(), num(e.changesets)],
                vec!["&nbsp;&nbsp;still counted (pending or applied)".into(), num(e.counted)],
                vec!["&nbsp;&nbsp;given back (rejected, withdrawn, stale or reverted)".into(), num(e.given_back)],
                vec!["Budgets past their limit now".into(), num(e.past_limit)],
            ],
        ));
        if let Some(u) = e.highest_use {
            h.push_str(&format!("<p>The most used budget stands at {}% of its limit now.</p>", pct(u)));
        }
    }
    h.push_str("<h3>Sampled sign-off</h3>");
    if d.sampling.list.is_empty() {
        h.push_str(NONE);
    } else {
        let rows: Vec<Vec<String>> = d
            .sampling
            .list
            .iter()
            .map(|r| {
                let decision = match r.decision.as_str() {
                    "accept" => "Supports approval",
                    "full_review" => "Every row to be checked",
                    "reject" => "Does not support approval",
                    _ => "Not every row marked",
                };
                vec![mono(&r.changeset), num(r.population), num(r.sampled), num(r.wrong), format!("{}% / {}%", pct(r.tolerable), pct(r.confidence)), decision.into()]
            })
            .collect();
        h.push_str(&table(&["Changeset", "#Rows changed", "#Sampled", "#Wrong", "Tolerable / confidence", "Result"], &rows));
        h.push_str("<p class=\"note\">The seed is committed in a receipt before rows are drawn; the decision receipt reveals it, so anyone can draw the same rows again.</p>");
    }
    h.push_str("</section>\n");

    // 7. History integrity.
    let g = &d.integrity;
    h.push_str("<section><h2>History integrity</h2>");
    h.push_str(&format!("<p>{} receipt(s) were written in the period across the server; {} of them are about this space.</p>", num(g.receipts_all), num(g.receipts_space)));
    match (&g.first, &g.last) {
        (Some(f), Some(l)) => {
            let rows = vec![
                vec!["Log checkpoints made in the period".into(), num(g.checkpoints)],
                vec!["Checkpoint signatures verified".into(), num(g.signatures_ok)],
                vec!["Checkpoint roots rebuilt from the stored log".into(), num(g.roots_rebuilt)],
            ];
            h.push_str(&table(&["Log", "#Count"], &rows));
            let consistency = match g.consistent {
                Some(true) => format!("The log at checkpoint {} (size {}) extends the log at checkpoint {} (size {}) without changing it: the consistency proof verified when this report was made.", day(l.at_ms), num(l.size), day(f.at_ms), num(f.size)),
                Some(false) => "The consistency proof between the first and last checkpoints of the period did not verify.".into(),
                None => "One checkpoint in the period, so there is no consistency proof to check.".into(),
            };
            h.push_str(&format!("<p class=\"verdict\">{consistency}</p>"));
            h.push_str(&format!("<p class=\"note\">First root {} · last root {}</p>", mono(&f.root), mono(&l.root)));
            if g.uncovered > 0 {
                h.push_str(&format!("<p>{} receipt(s) of this space came after the last checkpoint of the period; the next checkpoint covers them.</p>", num(g.uncovered)));
            }
        }
        _ => h.push_str("<p>No log checkpoint was made in the period, so there is no consistency proof for it.</p>"),
    }
    h.push_str(&format!("<p>{}</p>", esc(&witness_line(g))));
    h.push_str(&format!("<p>{}</p>", esc(&anchor_line(g))));
    if !g.anchors.is_empty() {
        let rows: Vec<Vec<String>> = g.anchors.iter().map(|a| vec![num(a.size), esc(&a.kind), esc(&a.state)]).collect();
        h.push_str(&table(&["#Checkpoint size", "Anchor", "State"], &rows));
    }
    for p in &g.problems {
        h.push_str(&format!("<p class=\"verdict\">Problem: {}</p>", esc(p)));
    }
    h.push_str("</section>\n");

    // 8. Notable exceptions.
    let x = &d.exceptions;
    h.push_str("<section><h2>Notable exceptions</h2>");
    let mut any = false;
    for (title, list, total, label) in [
        ("Stale changesets", &x.stale, x.stale_total, "Changeset"),
        ("Write-backs with an unknown outcome", &x.unknown, x.unknown_total, "Changeset or attempt"),
        ("Linked tables flagged for drift", &x.drift, x.drift_total, "Link"),
    ] {
        if list.is_empty() {
            continue;
        }
        any = true;
        h.push_str(&format!("<h3>{title} ({})</h3>", num(total)));
        let rows: Vec<Vec<String>> = list.iter().map(|r| vec![mono(&r.id), mono(&r.workbook), r.at_ms.map(day).unwrap_or_default()]).collect();
        h.push_str(&table(&[label, "Workbook", "Date"], &rows));
        if total > list.len() as u64 {
            h.push_str(&format!("<p class=\"note\">{} more in the evidence pack.</p>", num(total - list.len() as u64)));
        }
    }
    if !any {
        h.push_str(NONE);
    }
    h.push_str("</section>\n");

    // 9. Verify links.
    let v = &d.verify;
    h.push_str("<section><h2>Verify a sample of receipts</h2>");
    if v.links.is_empty() {
        h.push_str(NONE);
    } else {
        let rows: Vec<Vec<String>> = v.links.iter().map(|l| vec![format!("#{}", l.seq), day(l.at_ms), esc(&l.what), format!("<a class=\"mono\" href=\"{}\">{}</a>", esc(&l.url), esc(&l.url))]).collect();
        h.push_str(&table(&["Receipt", "Date", "What", "Verify at"], &rows));
        let how = match v.seed_from.as_str() {
            "checkpoint root" => "the root of the period's last log checkpoint",
            _ => "the hash of the period's last receipt (no checkpoint in the period)",
        };
        h.push_str(&format!(
            "<p class=\"note\">{} of {} receipt(s) of changes and decisions, the kinds the public receipt page shows, drawn from {how}: receipt i is number SHA-256(seed:i) modulo the count, in order of the log. The server cannot choose them. Seed {}.</p>",
            num(v.links.len() as u64),
            num(v.population),
            mono(&v.seed)
        ));
        if v.origin.is_none() {
            h.push_str("<p class=\"note\">This server has no public address configured; the links are relative to it.</p>");
        }
    }
    h.push_str("</section>\n");

    // Signature.
    h.push_str("<section class=\"signature\"><h2><span class=\"seal\" aria-hidden=\"true\"></span>Signed</h2><dl class=\"meta\">");
    let field = |k: &str| sig[k].as_str().unwrap_or("").to_string();
    for (k, val) in [
        ("Digest", mono(&format!("sha256:{digest}"))),
        ("Statement", format!("{} + digest", mono("alephgrid-assurance\\n"))),
        ("Ed25519", format!("{} {}", mono(&field("kid")), mono(&field("sig")))),
        ("ML-DSA-65", format!("{} {}…", mono(&field("pq_kid")), mono(&field("pq_sig").chars().take(64).collect::<String>()))),
    ] {
        h.push_str(&format!("<dt>{k}</dt><dd>{val}</dd>"));
    }
    h.push_str("</dl><p class=\"note\">The digest is the SHA-256 of the data block embedded in this file (the text inside the <span class=\"mono\">assurance-data</span> script element). Check the file with <span class=\"mono\">alephgrid assurance verify report.html --key evidence.pub</span>, using the key the server publishes at <span class=\"mono\">/.well-known/alephgrid/evidence.pub</span>. The check also draws this page again from the data and compares it, so an edited number fails.</p></section>\n");

    h.push_str(DATA_OPEN);
    h.push_str(data_text);
    h.push_str(CLOSE);
    h.push('\n');
    h.push_str(SIG_OPEN);
    h.push_str(sig_text);
    h.push_str(CLOSE);
    h.push_str("\n</main></body></html>\n");
    Ok(h)
}

/// What checking a report found.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Checked {
    pub digest: String,
    pub kid: String,
    pub pq_kid: String,
    /// Signatures that verified (Ed25519, ML-DSA-65).
    pub signatures: u32,
    /// The key came from the file itself, not from `--key`.
    pub self_keyed: bool,
    pub space: String,
    pub from: String,
    pub to: String,
    pub notes: Vec<String>,
    pub problems: Vec<String>,
}

fn block<'a>(html: &'a str, open: &str) -> Result<&'a str> {
    let start = html.find(open).ok_or_else(|| anyhow!("no {open} block: not an assurance report"))? + open.len();
    let len = html[start..].find(CLOSE).ok_or_else(|| anyhow!("the block {open} is not closed"))?;
    Ok(&html[start..start + len])
}

/// Check a report: the digest of its data block, the evidence key's signatures over it (with
/// `key`, the evidence.pub document or its hex, else the key the file carries), and that the
/// page is exactly what the data draws.
pub fn verify_html(html: &str, key: Option<&Value>) -> Result<Checked> {
    let data_text = block(html, DATA_OPEN)?;
    let sig_text = block(html, SIG_OPEN)?;
    let sig: Value = serde_json::from_str(sig_text).context("the signature block is not JSON")?;
    let mut out = Checked { digest: sha_hex(data_text.as_bytes()), kid: sig["kid"].as_str().unwrap_or("").into(), pq_kid: sig["pq_kid"].as_str().unwrap_or("").into(), ..Default::default() };
    let statement = format!("{STATEMENT}{}", out.digest);
    if sig["statement"].as_str() != Some(statement.as_str()) {
        out.problems.push("the signature is over another digest: the data block changed after signing".into());
    }
    let (ed, pq) = match key {
        Some(k) => {
            let ed = k["public_key"].as_str().or(k.as_str()).map(str::to_string);
            (ed, k["pq"]["public_key"].as_str().map(str::to_string))
        }
        None => {
            out.self_keyed = true;
            (sig["public_key"].as_str().map(str::to_string), sig["pq_public_key"].as_str().map(str::to_string))
        }
    };
    match ed.as_deref().and_then(alephgrid_auth::unhex) {
        Some(pk) => {
            if ledger::kid_for("evid", &pk) != out.kid {
                out.problems.push(format!("signed by key {} but checked against key {}", out.kid, ledger::kid_for("evid", &pk)));
            }
            match ledger::verify_statement(&alephgrid_auth::hex(&pk), statement.as_bytes(), sig["sig"].as_str().unwrap_or("")) {
                Ok(()) => out.signatures += 1,
                Err(e) => out.problems.push(format!("the Ed25519 signature: {e:#}")),
            }
        }
        None => out.problems.push("no Ed25519 public key to check the signature with".into()),
    }
    match (pq.as_deref().and_then(alephgrid_auth::unhex), sig["pq_sig"].as_str().and_then(alephgrid_auth::unhex)) {
        (Some(pk), Some(s)) => {
            if alephgrid_auth::pq::verify(&pk, ledger::EVIDENCE_CONTEXT, statement.as_bytes(), &s) {
                out.signatures += 1;
            } else {
                out.problems.push("the ML-DSA-65 signature does not verify".into());
            }
        }
        _ => out.notes.push("the ML-DSA-65 signature was not checked (no key or no signature)".into()),
    }
    match serde_json::from_str::<ReportData>(data_text) {
        Ok(d) => {
            out.space = d.space.id.clone();
            out.from = day(d.period.from_ms);
            out.to = day(d.period.to_ms);
            if d.report != REPORT {
                out.problems.push(format!("the data block is a {:?}, not an assurance report", d.report));
            }
            match render(&d, data_text, sig_text) {
                Ok(page) if page == html || page.trim_end() == html.trim_end() => {}
                Ok(_) if d.server_version != env!("CARGO_PKG_VERSION") || d.format != FORMAT => out.notes.push(format!(
                    "the page was not compared with its data: it was made by version {} (format {}), and this is version {}",
                    d.server_version,
                    d.format,
                    env!("CARGO_PKG_VERSION")
                )),
                Ok(_) => out.problems.push("the visible page differs from what its signed data draws: the page was edited".into()),
                Err(e) => out.problems.push(format!("the page could not be drawn again: {e:#}")),
            }
        }
        Err(e) => out.problems.push(format!("the data block does not parse: {e}")),
    }
    if out.self_keyed {
        out.notes.push("checked against the key the file carries; pass --key with the server's evidence.pub to check it against a key you trust".into());
    } else if let (Some(k), Some(given)) = (sig["public_key"].as_str(), ed.as_deref()) {
        if !k.eq_ignore_ascii_case(given) {
            out.notes.push("the file names another public key than the one given; the given key decided".into());
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Gathering on the server.

/// A workbook's own facts: its changesets (state, proposer, checks run with them), its period
/// locks each verified now, and its checks run now. Never a row value.
fn workbook_facts(wb: &mut alephgrid_core::Workbook, id: &str) -> WorkbookFacts {
    let mut f = WorkbookFacts { id: id.to_string(), ..Default::default() };
    let mut errors = Vec::new();
    match wb.changesets(None, None) {
        Ok(list) => {
            for c in list {
                f.changesets.push(ChangesetFact {
                    checks_ran: c.effect.checks.len() as u64,
                    checks_failed: c.effect.checks.iter().filter(|r| !r.ok).count() as u64,
                    id: c.id,
                    state: c.state,
                    proposer: c.proposer,
                    created_at: c.created_at,
                });
            }
        }
        Err(e) => errors.push(format!("changesets: {e:#}")),
    }
    match wb.period_locks() {
        Ok(locks) => {
            for l in locks {
                let intact = match wb.verify_period_lock(&l.id) {
                    Ok(Some(v)) => Some(v.intact),
                    _ => None,
                };
                f.locks.push(LockRow { workbook: id.to_string(), id: l.id, through: l.through, rows: l.rows, set_at_ms: l.created_at, intact });
            }
        }
        Err(e) => errors.push(format!("locks: {e:#}")),
    }
    match wb.checks() {
        Ok(c) => f.checks_defined = c.len() as u64,
        Err(e) => errors.push(format!("checks: {e:#}")),
    }
    if f.checks_defined > 0 {
        match wb.run_checks() {
            Ok(r) => {
                f.checks_ran = r.len() as u64;
                f.checks_failed = r.iter().filter(|x| !x.ok).count() as u64;
            }
            Err(e) => errors.push(format!("running checks: {e:#}")),
        }
    }
    if !errors.is_empty() {
        f.error = Some(errors.join("; "));
    }
    f
}

fn hash32(hex: &str) -> Option<alephgrid_auth::merkle::Hash> {
    alephgrid_auth::unhex(hex).and_then(|v| v.try_into().ok())
}

/// The log over the period: each checkpoint's signature and root checked, the consistency
/// proof from the first to the last verified now, cosignatures and public anchors counted.
fn integrity(state: &Shared, l: &ledger::Ledger, from: u64, to: u64, space_last_seq: Option<u64>) -> Result<Integrity> {
    use crate::governance::tlog;
    let store = &state.auth.store;
    let mut g = Integrity {
        quorum: state.config.witness_quorum as u64,
        witnesses_configured: state.config.witnesses.len() as u64,
        anchors_configured: crate::governance::anchors::configured(&state.config),
        ..Default::default()
    };
    g.receipts_all = store.txn(|c| Ok(c.query_row("SELECT count(*) FROM receipts WHERE at_ms BETWEEN ? AND ?", duckdb::params![from as i64, to as i64], |r| r.get::<_, i64>(0))? as u64))?;
    let cps = tlog::between(store, from, to, 100_000)?;
    g.checkpoints = cps.len() as u64;
    let verifier = alephgrid_auth::note::NoteVerifier::parse(&l.log_verifier_key()).ok();
    let mut witnesses = BTreeSet::new();
    for cp in &cps {
        let parsed = alephgrid_auth::note::Note::parse(&cp.note).ok();
        match (&parsed, &verifier) {
            (Some(n), Some(v)) if v.verify_note(n).is_some() => g.signatures_ok += 1,
            _ => g.problems.push(format!("the signature of checkpoint {} did not verify with the current checkpoint key", cp.size)),
        }
        let signed = parsed.as_ref().and_then(|n| alephgrid_auth::note::Checkpoint::parse(&n.text).ok());
        let stored = hash32(&cp.root);
        let rebuilt = store.txn(|c| tlog::root_at(c, cp.size)).ok();
        if signed.as_ref().is_some_and(|s| s.size == cp.size && Some(s.root) == stored) && rebuilt.is_some() && rebuilt == stored {
            g.roots_rebuilt += 1;
        } else {
            g.problems.push(format!("checkpoint {}: the signed root, the stored root and the root rebuilt from the log do not all agree", cp.size));
        }
        for co in tlog::cosignatures(store, cp.size).unwrap_or_default() {
            g.cosignatures += 1;
            witnesses.insert(co.witness);
        }
        if cp.sealed {
            for a in crate::governance::anchors::list(state, Some(cp.size), 20).unwrap_or_default() {
                g.anchors.push(AnchorRow { size: a.size, kind: a.kind, state: a.state });
            }
        }
    }
    g.witnesses = witnesses.len() as u64;
    if let (Some(f), Some(last)) = (cps.first(), cps.last()) {
        g.first = Some(CheckpointRef { size: f.size, root: f.root.clone(), at_ms: f.at_ms });
        g.last = Some(CheckpointRef { size: last.size, root: last.root.clone(), at_ms: last.at_ms });
        if cps.len() > 1 {
            let ok = match (hash32(&f.root), hash32(&last.root)) {
                (Some(a), Some(b)) => {
                    let proof = store.txn(|c| tlog::consistency(c, f.size, last.size))?;
                    alephgrid_auth::merkle::verify_consistency(f.size, last.size, &a, &b, &proof)
                }
                _ => false,
            };
            g.consistent = Some(ok);
            if !ok {
                g.problems.push(format!("the consistency proof from checkpoint {} to {} did not verify", f.size, last.size));
            }
        }
        if let Some(seq) = space_last_seq {
            if seq > last.size {
                g.uncovered = seq - last.size;
            }
        }
    }
    Ok(g)
}

/// Exposure budgets of the space and what changesets drew on them.
fn exposure(store: &crate::auth::Store, space: &str, from: u64, to: u64, now: u64) -> Result<Exposure> {
    use crate::governance::exposure as ex;
    let owners: Vec<String> = store.txn(|c| {
        let mut s = c.prepare("SELECT DISTINCT connection_id FROM exposure_budgets WHERE space_id = ? ORDER BY 1")?;
        let rows = s.query_map(duckdb::params![space], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })?;
    let mut out = Exposure::default();
    let mut changesets: BTreeMap<String, String> = BTreeMap::new();
    for b in ex::budgets_of(store, &owners)? {
        out.budgets += 1;
        match b.action {
            ex::ExposureAction::Refuse => out.refuse += 1,
            ex::ExposureAction::BlockApproval => out.block_approval += 1,
        }
        let usage: Vec<(String, String, f64, u64, Option<String>)> = store.txn(|c| {
            let mut s = c.prepare(
                "SELECT changeset, state, amount, at_ms, NULL FROM exposure_usage WHERE budget_id = ?
                 UNION ALL SELECT changeset, state, amount, at_ms, key_value FROM exposure_keys WHERE budget_id = ?",
            )?;
            let rows = s.query_map(duckdb::params![b.id, b.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? as u64, r.get(4)?)))?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        })?;
        let since = now.saturating_sub(b.window_days as u64 * DAY_MS);
        let mut used: BTreeMap<Option<String>, f64> = BTreeMap::new();
        for (cs, st, amount, at, key) in usage {
            let counted = matches!(st.as_str(), "pending" | "applied");
            if at >= from && at <= to {
                let e = changesets.entry(cs).or_default();
                if counted || e.is_empty() {
                    *e = st.clone();
                }
            }
            if counted && at >= since && (b.kind == ex::ExposureKind::PerKey) == key.is_some() {
                *used.entry(key).or_default() += ex::counted(b.direction, amount);
            }
        }
        if b.limit > 0.0 {
            let top = used.values().fold(0.0f64, |m, v| m.max(*v)) / b.limit;
            out.highest_use = Some(out.highest_use.unwrap_or(0.0).max(top));
            if top > 1.0 {
                out.past_limit += 1;
            }
        }
    }
    out.changesets = changesets.len() as u64;
    out.counted = changesets.values().filter(|s| matches!(s.as_str(), "pending" | "applied")).count() as u64;
    out.given_back = out.changesets - out.counted;
    Ok(out)
}

/// Everything the report needs from the control database, the receipt log and the
/// workbooks' facts (gathered before, on the workbooks' own threads).
fn gather(state: &Shared, space: &Space, from: u64, to: u64, workbooks: Vec<WorkbookFacts>, origin: Option<String>) -> Result<Inputs> {
    let store = &state.auth.store;
    let l = state.auth.ledger.as_ref().ok_or_else(|| anyhow!("this server has no evidence key, so it cannot sign a report"))?;
    let now = crate::auth::now_ms();
    let ids: BTreeSet<String> = workbooks.iter().map(|w| w.id.clone()).collect();

    // Members: grants, organization admins and instance admins (owners of every space).
    let mut members = store.space_grants(&space.id)?;
    for m in store.org_members(&space.org_id)? {
        if m.role == OrgRole::Admin {
            members.push((MemberKind::User, m.user.id.clone(), SpaceRole::Owner));
        }
    }
    let admins: Vec<String> = store.txn(|c| {
        let mut s = c.prepare("SELECT id FROM users WHERE realm_id = 'default' AND instance_admin")?;
        let rows = s.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })?;
    members.extend(admins.into_iter().map(|id| (MemberKind::User, id, SpaceRole::Owner)));

    // The space's receipts of the period.
    let receipts: Vec<Receipt> = store.txn(|c| {
        let mut s = c.prepare(
            "SELECT seq, at_ms, kind, space_id, workbook, actor, body, prev, hash, alg, kid, sig, pq_alg, pq_kid, pq_sig, id_salt FROM receipts
             WHERE at_ms BETWEEN ? AND ? ORDER BY seq LIMIT ?",
        )?;
        let rows = s.query_map(duckdb::params![from as i64, to as i64, MAX_RECEIPTS], |r| {
            Ok(Receipt {
                seq: r.get::<_, i64>(0)? as u64,
                at_ms: r.get::<_, i64>(1)? as u64,
                kind: r.get(2)?,
                space_id: r.get(3)?,
                workbook: r.get(4)?,
                actor: r.get(5)?,
                body: r.get(6)?,
                prev: r.get(7)?,
                hash: r.get(8)?,
                alg: r.get(9)?,
                kid: r.get(10)?,
                sig: r.get(11)?,
                pq_alg: r.get(12)?,
                pq_kid: r.get(13)?,
                pq_sig: r.get(14)?,
                id_salt: r.get(15)?,
            })
        })?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })?;
    let receipts: Vec<Receipt> = receipts.into_iter().filter(|r| r.space_id.as_deref() == Some(space.id.as_str()) || r.workbook.as_ref().is_some_and(|w| ids.contains(w))).collect();

    // The people agents act for, for every proposer named.
    let mut conns = BTreeSet::new();
    for r in &receipts {
        if let Ok(b) = serde_json::from_str::<Value>(&r.body) {
            if let Some(c) = b["proposer"].as_str().and_then(|p| p.strip_prefix("agent:")) {
                conns.insert(c.to_string());
            }
        }
    }
    for w in &workbooks {
        conns.extend(w.changesets.iter().filter_map(|c| c.proposer.strip_prefix("agent:").map(str::to_string)));
    }
    let mut acts_for = BTreeMap::new();
    for c in conns {
        if let Some((conn, _)) = store.agent(&c)? {
            if let Some(u) = conn.on_behalf_of {
                acts_for.insert(c, u);
            }
        }
    }

    let approvals: Vec<ApprovalRow> = store.txn(|c| {
        let mut s = c.prepare("SELECT workbook, changeset, approver, digest FROM changeset_approvals WHERE at_ms BETWEEN ? AND ? ORDER BY at_ms")?;
        let rows = s.query_map(duckdb::params![from as i64, to as i64], |r| Ok(ApprovalRow { workbook: r.get(0)?, changeset: r.get(1)?, approver: r.get(2)?, digest: r.get(3)? }))?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })?;
    let approvals = approvals.into_iter().filter(|a| ids.contains(&a.workbook)).collect();

    // Sampled sign-offs drawn in the period.
    let drawn: Vec<(String, String)> = store.txn(|c| {
        let mut s = c.prepare("SELECT workbook, changeset FROM changeset_samples WHERE created_at BETWEEN ? AND ? ORDER BY created_at")?;
        let rows = s.query_map(duckdb::params![from as i64, to as i64], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })?;
    let mut samples = Vec::new();
    for (w, cs) in drawn.into_iter().filter(|(w, _)| ids.contains(w)) {
        if let Some(rec) = crate::governance::sampling::load(store, &w, &cs)? {
            let ev = crate::governance::sampling::evaluation(&rec);
            samples.push(SampleRow {
                workbook: w,
                changeset: cs,
                population: ev.population,
                sampled: ev.sampled,
                marked: ev.marked,
                wrong: ev.wrong,
                tolerable: ev.tolerable,
                confidence: ev.confidence,
                decision: serde_json::to_value(ev.decision).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default(),
            });
        }
    }

    // Write-backs whose outcome is not known, and drift flags still up.
    let writebacks: Vec<ExceptionRow> = store.txn(|c| {
        let mut s = c.prepare("SELECT workbook, changeset, started_at FROM source_writebacks WHERE space_id = ? AND status IN ('unknown', 'unreconciled') AND started_at <= ? ORDER BY started_at")?;
        let rows = s.query_map(duckdb::params![space.id, to as i64], |r| Ok(ExceptionRow { workbook: r.get(0)?, id: r.get(1)?, at_ms: Some(r.get::<_, i64>(2)? as u64) }))?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })?;
    let drift: Vec<ExceptionRow> = store.txn(|c| {
        let mut s = c.prepare("SELECT workbook, link_id, last_refresh_at FROM source_links WHERE space_id = ? AND drift IS NOT NULL ORDER BY workbook, link_id")?;
        let rows = s.query_map(duckdb::params![space.id], |r| Ok(ExceptionRow { workbook: r.get(0)?, id: r.get(1)?, at_ms: r.get::<_, Option<i64>>(2)?.map(|v| v as u64) }))?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })?;

    let integrity = integrity(state, l, from, to, receipts.last().map(|r| r.seq))?;
    Ok(Inputs {
        space: SpaceRef { id: space.id.clone(), name: space.name.clone() },
        decide_role: Some(space.decide_role),
        allow_self_approval: space.allow_self_approval,
        from_ms: from,
        to_ms: to,
        generated_at_ms: now,
        evidence_kid: l.evidence_kid().to_string(),
        evidence_pq_kid: l.evidence_public()["pq"]["kid"].as_str().unwrap_or("").to_string(),
        members,
        policy: Some(crate::governance::policy::rules(store, &space.id)?),
        receipts,
        acts_for,
        approvals,
        workbooks,
        exposure: exposure(store, &space.id, from, to, now)?,
        samples,
        integrity,
        writebacks,
        drift,
        origin,
    })
}

/// A finished report.
pub struct Made {
    pub html: String,
    pub digest: String,
    pub filename: String,
    pub receipt: Option<u64>,
}

/// Make, sign and record the report of `space` over `from..=to`. `offline`: made from a
/// stopped server's data directory ([`report_offline`]), which the audit event and the
/// receipt say.
pub async fn make(state: &Shared, p: &Principal, space: Space, from: u64, to: u64, origin: Option<String>, offline: bool) -> Result<Made> {
    let ids: Vec<String> = {
        let (s, sp) = (state.clone(), space.id.clone());
        tokio::task::spawn_blocking(move || -> Result<Vec<String>> { Ok(s.list()?.into_iter().filter(|l| l.meta.space == sp).map(|l| l.meta.id).collect()) }).await??
    };
    let mut facts = Vec::new();
    for id in ids {
        let read = async {
            let h = {
                let (s, w) = (state.clone(), id.clone());
                tokio::task::spawn_blocking(move || s.get(&w)).await??
            };
            let w = id.clone();
            h.run(crate::http::http_job(crate::sched::Class::Bulk, state), None, None, Work::Write(Box::new(move |wb: &mut alephgrid_core::Workbook| Ok(workbook_facts(wb, &w))))).await
        };
        facts.push(match read.await {
            Ok(f) => f,
            Err(e) => WorkbookFacts { id: id.clone(), error: Some(format!("{e:#}")), ..Default::default() },
        });
    }
    let (s, pp) = (state.clone(), p.clone());
    tokio::task::spawn_blocking(move || -> Result<Made> {
        let inputs = gather(&s, &space, from, to, facts, origin)?;
        let data = build(&inputs);
        let l = s.auth.ledger.as_ref().ok_or_else(|| anyhow!("this server has no evidence key"))?;
        let (html, digest) = sign_and_render(&data, l)?;
        let mut detail = json!({ "from_ms": from, "to_ms": to, "sha256": digest, "changesets_applied": data.changes.applied, "violations": data.separation.violations });
        let mut body = json!({ "report": "assurance", "sha256": digest, "from_ms": from, "to_ms": to });
        if offline {
            detail["from_data_directory"] = json!(true);
            body["from_data_directory"] = json!(true);
        }
        s.auth.audit(&pp, "assurance_report_exported", Some(&space.org_id), Some(&space.id), None, detail);
        let receipt = s.auth.receipt("evidence", Some(&space.id), None, &pp.actor(), body).map(|r| r.seq);
        let filename = format!("alephgrid-assurance-{}-{}-to-{}.html", space.id, day(from), day(to));
        Ok(Made { html, digest, filename, receipt })
    })
    .await?
}

#[derive(Debug, Deserialize)]
pub struct ReportQuery {
    /// Start of the period (ms, inclusive). Default: 90 days before `to`.
    #[serde(default)]
    pub from: Option<u64>,
    /// End of the period (ms, inclusive). Default: now.
    #[serde(default)]
    pub to: Option<u64>,
    /// The public origin for verify links, when the server has none configured.
    #[serde(default)]
    pub origin: Option<String>,
}

/// An `http(s)://host[:port][/path]` origin without a trailing slash, or None.
pub fn clean_origin(s: &str) -> Option<String> {
    let s = s.trim().trim_end_matches('/');
    let rest = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://"))?;
    let ok = !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric() || "-._~:/[]%".contains(c)) && !rest.starts_with('/');
    ok.then(|| s.to_string())
}

/// `GET /api/spaces/{id}/assurance?from=&to=[&origin=]` (owners and auditors of the space;
/// anyone else, members included, gets "not found").
pub async fn space_report(State(state): State<Shared>, Extension(p): Extension<Principal>, UrlPath(id): UrlPath<String>, Query(q): Query<ReportQuery>) -> ApiResult<Response> {
    let to = q.to.unwrap_or_else(crate::auth::now_ms);
    let from = q.from.unwrap_or_else(|| to.saturating_sub(DEFAULT_DAYS * DAY_MS));
    if from > to {
        return Err(crate::auth::bad_request("the period starts after it ends").into());
    }
    let (s, pp) = (state.clone(), p.clone());
    let space = blocking(move || {
        let space = s.auth.store.space(&id)?.ok_or_else(|| crate::auth::not_found("space not found"))?;
        match s.auth.space_role(&pp, &space)? {
            Some(r) if space.allows(r, Cap::Audit) => Ok(space),
            _ => Err(crate::auth::not_found("space not found")),
        }
    })
    .await?;
    let configured = state.auth.config.public_url.as_deref().and_then(clean_origin);
    let origin = configured.or_else(|| q.origin.as_deref().and_then(clean_origin));
    let made = make(&state, &p, space, from, to, origin, false).await.map_err(crate::http::ApiError::from)?;
    let mut res = (StatusCode::OK, made.html).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{}\"", made.filename)) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    if let Ok(v) = HeaderValue::from_str(&made.digest) {
        h.insert("x-alephgrid-digest", v);
    }
    if let Some(seq) = made.receipt {
        if let Ok(v) = HeaderValue::from_str(&seq.to_string()) {
            h.insert("x-alephgrid-receipt", v);
        }
    }
    Ok(res)
}

// ---------------------------------------------------------------------------------------------
// From a stopped server's data directory.

/// What `alephgrid assurance report --data-dir` was asked for (main.rs parses it, with the
/// server's own flags).
#[derive(Debug, Clone)]
pub struct Offline {
    pub space: String,
    /// The first and last day, `YYYY-MM-DD` (UTC), both included.
    pub from: String,
    pub to: String,
    pub out: PathBuf,
    pub origin: Option<String>,
    /// The server's port, for the default address of verify links.
    pub port: u16,
}

/// Where an offline report's verify links point, and why: `--origin`, else the configured
/// public URL, else this machine's address on the server's port.
pub fn offline_origin(given: Option<&str>, public_url: Option<&str>, port: u16) -> Result<(String, &'static str)> {
    if let Some(o) = given {
        return Ok((clean_origin(o).ok_or_else(|| anyhow!("--origin must be an http(s) address"))?, "given with --origin"));
    }
    Ok(match public_url.and_then(clean_origin) {
        Some(u) => (u, "the server's public URL (--public-url)"),
        None => (format!("http://127.0.0.1:{port}"), "no public URL is configured, so this machine's address on the server's port; pass --origin to change it"),
    })
}

/// Whether a server holds the data directory's lock (state.rs takes it at start). Waits a
/// moment, as a starting server does, for one that is still exiting.
fn server_running(control: &std::path::Path) -> Result<bool> {
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(control.join("controller.lock"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match f.try_lock() {
            // Closing the file on return lets the lock go again.
            Ok(()) => return Ok(false),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(std::fs::TryLockError::WouldBlock) => return Ok(true),
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}

/// The report of `space` over `from..=to` from a stopped server's data directory. It opens the
/// directory as the server does at start ([`crate::state::AppState::new`]: the control
/// database, the keys in `.control/keys/`, the workbooks), makes, signs and records the report
/// with the same code as the route, then drains and closes everything. Refused while a server
/// uses the directory, and for a control database in PostgreSQL, which other nodes may use.
pub async fn report_offline(config: crate::state::Config, space: &str, from: u64, to: u64, origin: Option<String>) -> Result<Made> {
    let data = config.data_dir.clone();
    let control = data.join(".control");
    if config.control_db.is_some() {
        bail!("this server keeps its control database in PostgreSQL (--control-db), which other nodes may be using; ask a running server instead (--url)");
    }
    if !control.join("control.duckdb").is_file() {
        bail!("{} is not an Alephgrid data directory: it has no .control/control.duckdb", data.display());
    }
    let c = control.clone();
    if tokio::task::spawn_blocking(move || server_running(&c)).await?? {
        bail!("a server is running on {}; stop it first, or ask it for the report with --url (and ALEPHGRID_SESSION)", data.display());
    }
    let state = tokio::task::spawn_blocking(move || crate::state::AppState::new(config)).await??;
    let made = async {
        let (s, id) = (state.clone(), space.to_string());
        let found = tokio::task::spawn_blocking(move || s.auth.store.space(&id)).await??;
        let sp = found.ok_or_else(|| anyhow!("space {space} not found in {}", data.display()))?;
        make(&state, &Principal::Local, sp, from, to, origin, true).await
    }
    .await;
    // Drain and close every workbook and the audit log, as the server does when it stops.
    let s = state.clone();
    tokio::task::spawn_blocking(move || s.checkpoint_all()).await?;
    made
}

/// `alephgrid assurance report --data-dir DIR …`: main.rs builds `config` from the server's
/// flags and environment, as `alephgrid diagnose` does.
pub async fn offline_command(config: crate::state::Config, o: Offline) -> Result<()> {
    let from = day_start(&o.from)?;
    let to = day_start(&o.to)? + DAY_MS - 1;
    if from > to {
        bail!("the period starts after it ends");
    }
    let (origin, why) = offline_origin(o.origin.as_deref(), config.auth.public_url.as_deref(), o.port)?;
    let data = config.data_dir.clone();
    let made = report_offline(config, &o.space, from, to, Some(origin.clone())).await?;
    let checked = verify_html(&made.html, None)?;
    if !checked.problems.is_empty() {
        bail!("the report does not check: {}", checked.problems.join("; "));
    }
    std::fs::write(&o.out, &made.html).with_context(|| format!("writing {}", o.out.display()))?;
    println!("wrote {} ({} bytes) from the data directory {}", o.out.display(), made.html.len(), data.display());
    println!("verify links point to {origin}: {why}");
    println!("digest sha256:{}", made.digest);
    println!("signed by {} and {}", checked.kid, checked.pq_kid);
    if let Some(r) = made.receipt {
        println!("recorded as receipt #{r}");
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The command line.

/// Days from 1970-01-01 to a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The start of a `YYYY-MM-DD` day in UTC, in ms.
pub fn day_start(s: &str) -> Result<u64> {
    let parts: Vec<&str> = s.split('-').collect();
    let bad = || anyhow!("{s:?} is not a date like 2026-10-01");
    if parts.len() != 3 || parts[0].len() != 4 || parts[1].len() != 2 || parts[2].len() != 2 {
        bail!(bad());
    }
    let (y, m, d): (i64, i64, i64) = (parts[0].parse().map_err(|_| bad())?, parts[1].parse().map_err(|_| bad())?, parts[2].parse().map_err(|_| bad())?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || y < 1970 {
        bail!(bad());
    }
    let days = days_from_civil(y, m, d);
    if day((days as u64) * DAY_MS) != s {
        bail!(bad());
    }
    Ok(days as u64 * DAY_MS)
}

const USAGE: &str = "usage: alephgrid assurance report --space ID --from YYYY-MM-DD --to YYYY-MM-DD --out FILE [--url URL] [--origin URL]
       alephgrid assurance report --data-dir DIR --space ID --from YYYY-MM-DD --to YYYY-MM-DD --out FILE [--origin URL] [server flags]
       alephgrid assurance verify FILE [--key EVIDENCE_PUB] [--json]

report: makes the signed Agent Change Assurance Report of a space for a period. Days are UTC and
both are included. Making one is recorded as a receipt. There are two ways to make it.

  From a running server (--url, default $ALEPHGRID_URL or http://127.0.0.1:7878).
    You must be an owner or auditor of the space. Sign in with a browser and put the session
    cookie's value in $ALEPHGRID_SESSION. In single-user mode, use $ALEPHGRID_LOCAL_SECRET, or
    nothing on this machine. --origin: the public address for verify links, when the server
    has none configured.

  From a stopped server's data directory (--data-dir DIR).
    It reads the control database and the workbooks on this machine, and signs with the
    evidence key in DIR/.control/keys/. Give it the flags or environment the server runs with
    (witnesses, anchors, --public-url, the master key). It refuses while a server uses DIR.
    Verify links go to --origin, else the server's public URL, else http://127.0.0.1:<port>;
    it prints which.

verify: checks the digest, the evidence key's signatures, and that the page is what its data
draws. --key: the server's /.well-known/alephgrid/evidence.pub (the JSON document or its hex
key). Without it, the key inside the file is used.";

pub async fn command(args: Vec<String>) -> Result<()> {
    let mut it = args.into_iter();
    let sub = it.next().ok_or_else(|| anyhow!(USAGE))?;
    let rest: Vec<String> = it.collect();
    if matches!(sub.as_str(), "help" | "--help" | "-h") || rest.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    let flag = |name: &str| rest.iter().position(|a| a == name).and_then(|i| rest.get(i + 1)).cloned();
    match sub.as_str() {
        "report" => {
            let space = flag("--space").ok_or_else(|| anyhow!("--space is required\n{USAGE}"))?;
            let from = day_start(&flag("--from").ok_or_else(|| anyhow!("--from is required\n{USAGE}"))?)?;
            let to = day_start(&flag("--to").ok_or_else(|| anyhow!("--to is required\n{USAGE}"))?)? + DAY_MS - 1;
            if from > to {
                bail!("the period starts after it ends");
            }
            let out = PathBuf::from(flag("--out").ok_or_else(|| anyhow!("--out is required\n{USAGE}"))?);
            let base = flag("--url").or_else(|| std::env::var("ALEPHGRID_URL").ok()).unwrap_or_else(|| "http://127.0.0.1:7878".into());
            let base = base.trim_end_matches('/');
            let mut url = reqwest::Url::parse(&format!("{base}/api/spaces/{}/assurance", space)).with_context(|| format!("{base} is not a URL"))?;
            url.query_pairs_mut().append_pair("from", &from.to_string()).append_pair("to", &to.to_string());
            if let Some(o) = flag("--origin") {
                let o = clean_origin(&o).ok_or_else(|| anyhow!("--origin must be an http(s) address"))?;
                url.query_pairs_mut().append_pair("origin", &o);
            }
            let mut req = reqwest::Client::builder().timeout(std::time::Duration::from_secs(600)).build()?.get(url);
            if let Ok(s) = std::env::var("ALEPHGRID_SESSION") {
                req = req.header(reqwest::header::COOKIE, format!("{}={}", crate::auth::SESSION_COOKIE, s.trim()));
            }
            if let Ok(s) = std::env::var("ALEPHGRID_LOCAL_SECRET") {
                req = req.header(crate::auth::local::HEADER, s.trim());
            }
            let res = req.send().await.with_context(|| format!("could not reach {base}"))?;
            let status = res.status();
            let digest = res.headers().get("x-alephgrid-digest").and_then(|v| v.to_str().ok()).map(str::to_string);
            let receipt = res.headers().get("x-alephgrid-receipt").and_then(|v| v.to_str().ok()).map(str::to_string);
            let body = res.text().await?;
            match status.as_u16() {
                200 => {}
                401 => bail!("not signed in: set ALEPHGRID_SESSION to your session cookie's value"),
                404 => bail!("space {space} not found, or you are not an owner or auditor of it"),
                _ => bail!("the server said {status}: {}", body.chars().take(400).collect::<String>()),
            }
            let checked = verify_html(&body, None)?;
            if !checked.problems.is_empty() {
                bail!("the server's report does not check: {}", checked.problems.join("; "));
            }
            std::fs::write(&out, &body).with_context(|| format!("writing {}", out.display()))?;
            println!("wrote {} ({} bytes)", out.display(), body.len());
            println!("digest sha256:{}", digest.unwrap_or(checked.digest));
            println!("signed by {} and {}", checked.kid, checked.pq_kid);
            if let Some(r) = receipt {
                println!("recorded as receipt #{r}");
            }
            Ok(())
        }
        "verify" => {
            let key = flag("--key")
                .map(|k| -> Result<Value> {
                    let text = if std::path::Path::new(&k).exists() { std::fs::read_to_string(&k).with_context(|| format!("reading {k}"))? } else { k.clone() };
                    Ok(serde_json::from_str(&text).unwrap_or_else(|_| Value::String(text.trim().to_string())))
                })
                .transpose()?;
            let values: Vec<String> = ["--key"].iter().filter_map(|f| flag(f)).collect();
            let file = rest.iter().find(|a| !a.starts_with("--") && !values.contains(a)).ok_or_else(|| anyhow!(USAGE))?;
            let html = std::fs::read_to_string(file).with_context(|| format!("reading {file}"))?;
            let c = verify_html(&html, key.as_ref())?;
            if rest.iter().any(|a| a == "--json") {
                println!("{}", serde_json::to_string_pretty(&c)?);
            } else {
                println!("space {}, {} to {}", c.space, c.from, c.to);
                println!("digest sha256:{} (of the embedded data block)", c.digest);
                println!("{} signature(s) verified, key {} and {}", c.signatures, c.kid, c.pq_kid);
                for n in &c.notes {
                    println!("note: {n}");
                }
                for p in &c.problems {
                    println!("PROBLEM: {p}");
                }
            }
            if !c.problems.is_empty() {
                bail!("the assurance report failed verification ({} problem(s))", c.problems.len());
            }
            println!("the assurance report is unchanged and signed by the evidence key");
            Ok(())
        }
        _ => bail!(USAGE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::governance::policy::{PolicyRule, RuleMatch, TrustBar};

    const DAY: u64 = DAY_MS;
    const FROM: u64 = 1_790_000_000_000;

    fn receipt(seq: u64, kind: &str, wb: &str, actor: &str, body: Value) -> Receipt {
        Receipt {
            seq,
            at_ms: FROM + seq * 1000,
            kind: kind.into(),
            space_id: Some("sp_1".into()),
            workbook: Some(wb.into()),
            actor: actor.into(),
            body: body.to_string(),
            prev: String::new(),
            hash: format!("{seq:064x}"),
            alg: "ed25519".into(),
            kid: "k".into(),
            sig: String::new(),
            pq_alg: None,
            pq_kid: None,
            pq_sig: None,
            id_salt: None,
        }
    }

    fn cs(id: &str, state: &str, created: u64, ran: u64, failed: u64) -> ChangesetFact {
        ChangesetFact { id: id.into(), state: state.into(), proposer: "agent:ac_1".into(), created_at: created, checks_ran: ran, checks_failed: failed }
    }

    /// A small space: four agent changesets touching a table `invoices_secret` with a cell
    /// value `ACME-4711`, one applied by a person, one auto-approved, one rejected, one
    /// reverted after its approval, one pending.
    fn fixture() -> Inputs {
        let secret = json!({ "table": "invoices_secret", "inserted": 1, "sample": [{ "customer": "ACME-4711", "amount": 98765.43 }] });
        let receipts = vec![
            receipt(1, "change", "wb_1", "user:bob", json!({ "changeset": "cs_a", "state": "applied", "proposer": "agent:ac_1", "tables": secret, "op": { "sql": "UPDATE invoices_secret SET customer = 'ACME-4711'" } })),
            receipt(2, "change", "wb_1", "policy:r_auto", json!({ "changeset": "cs_b", "state": "applied", "proposer": "agent:ac_1", "auto_approved": true, "tables": secret })),
            receipt(3, "decision", "wb_1", "user:bob", json!({ "changeset": "cs_c", "state": "rejected", "proposer": "agent:ac_1" })),
            receipt(4, "change", "wb_1", "user:carol", json!({ "changeset": "cs_d", "state": "applied", "proposer": "agent:ac_1" })),
            receipt(5, "decision", "wb_1", "user:carol", json!({ "changeset": "cs_d", "state": "reverted", "reverted_by": "user:carol" })),
        ];
        let rule = PolicyRule {
            id: "r_auto".into(),
            name: "Small invoices_secret fixes".into(),
            when: RuleMatch { tables: vec!["invoices_secret".into()], ..Default::default() },
            action: RuleAction::AutoApprove,
            approvals: None,
            role: None,
            max_rows: Some(50),
            sample: None,
            trust: Some(TrustBar { min_rate: 0.95, min_outcomes: 20 }),
            require_read: None,
        };
        Inputs {
            space: SpaceRef { id: "sp_1".into(), name: "Finance close".into() },
            decide_role: Some(SpaceRole::Owner),
            from_ms: FROM,
            to_ms: FROM + 90 * DAY,
            generated_at_ms: FROM + 91 * DAY,
            evidence_kid: "evid-000000000000".into(),
            evidence_pq_kid: "evid-pq-000000000000".into(),
            members: vec![
                (MemberKind::User, "alice".into(), SpaceRole::Owner),
                (MemberKind::User, "bob".into(), SpaceRole::Owner),
                (MemberKind::User, "carol".into(), SpaceRole::Editor),
                (MemberKind::User, "carol".into(), SpaceRole::Owner),
                (MemberKind::User, "dan".into(), SpaceRole::Auditor),
                (MemberKind::Group, "finance".into(), SpaceRole::Viewer),
            ],
            policy: Some(SpacePolicy { digest: "d".repeat(64), rules: vec![rule], updated_by: None, updated_at: None }),
            receipts,
            acts_for: BTreeMap::from([("ac_1".to_string(), "alice".to_string())]),
            workbooks: vec![WorkbookFacts {
                id: "wb_1".into(),
                changesets: vec![cs("cs_a", "applied", FROM + DAY, 2, 0), cs("cs_b", "applied", FROM + DAY, 2, 0), cs("cs_c", "rejected", FROM + 2 * DAY, 2, 1), cs("cs_d", "reverted", FROM + 3 * DAY, 0, 0), cs("cs_e", "pending", FROM + 4 * DAY, 0, 0), cs("cs_old", "applied", FROM - DAY, 0, 0)],
                locks: vec![LockRow { workbook: "wb_1".into(), id: "lk_1".into(), through: "2026-09-30".into(), rows: 120, set_at_ms: FROM + DAY, intact: Some(true) }],
                checks_defined: 2,
                checks_ran: 2,
                checks_failed: 0,
                error: None,
            }],
            integrity: Integrity { checkpoints: 2, first: Some(CheckpointRef { size: 2, root: "ab".repeat(32), at_ms: FROM }), last: Some(CheckpointRef { size: 5, root: "cd".repeat(32), at_ms: FROM + 2 * DAY }), consistent: Some(true), ..Default::default() },
            origin: Some("https://grid.example.com".into()),
            ..Default::default()
        }
    }

    #[test]
    fn counts_come_from_receipts_and_changesets() {
        let d = build(&fixture());
        let c = &d.changes;
        assert_eq!(c.proposed, 5, "cs_old was proposed before the period");
        assert_eq!((c.applied, c.approved_by_people, c.auto_approved), (3, 2, 1));
        assert_eq!((c.rejected, c.reverted, c.stale, c.pending_now), (1, 1, 0, 1));
        assert_eq!(d.trust_bars, vec![TrustRow { rule: "r_auto".into(), min_rate: Some(0.95), min_outcomes: Some(20), max_rows: 50 }]);
        let owners = d.deciders.roles.iter().find(|r| r.role == "owner").unwrap();
        assert_eq!((owners.people, owners.decides), (3, true), "carol counts once, at her highest role");
        let editors = d.deciders.roles.iter().find(|r| r.role == "editor").unwrap();
        assert_eq!((editors.people, editors.decides), (0, false));
        assert_eq!(d.deciders.roles.iter().find(|r| r.role == "viewer").unwrap().groups, 1);
        assert_eq!((d.checks.proposals_checked, d.checks.ran_at_proposal, d.checks.failed_at_proposal), (3, 6, 1));
        assert_eq!(d.rules.list[0].scope, "1 table");
        assert_eq!(d.integrity.receipts_space, 5);
        // The verify links are drawn from the last checkpoint's root, among covered receipts.
        assert_eq!(d.verify.seed, "cd".repeat(32));
        assert_eq!(d.verify.links.len(), LINKS);
        assert!(d.verify.links.iter().all(|l| l.url == format!("https://grid.example.com/verify/r/{}", l.hash) && l.seq <= 5));
        assert_eq!(build(&fixture()).verify, d.verify, "the sample is deterministic");
    }

    /// The links point only at receipts the public page serves: an agent's read, an outcome
    /// label or an evidence download would answer "not found" there.
    #[test]
    fn verify_links_name_only_receipts_the_public_page_serves() {
        let mut i = fixture();
        i.receipts = (1..=12)
            .map(|seq| match seq % 4 {
                0 => receipt(seq, "decision", "wb_1", "user:bob", json!({ "changeset": format!("cs_{seq}"), "state": "rejected" })),
                1 => receipt(seq, "outcome", "wb_1", "server", json!({ "action": "outcomes_labelled", "changeset": format!("cs_{seq}") })),
                2 => receipt(seq, "read", "wb_1", "agent:ac_1", json!({ "handle": "h", "rows": 3 })),
                _ => receipt(seq, "evidence", "wb_1", "user:dan", json!({ "report": "assurance" })),
            })
            .collect();
        i.integrity.last = Some(CheckpointRef { size: 12, root: "cd".repeat(32), at_ms: FROM });
        let v = build(&i).verify;
        assert_eq!((v.population, v.links.len()), (3, 3));
        assert!(v.links.iter().all(|l| l.seq % 4 == 0 && l.url == format!("https://grid.example.com/verify/r/{}", l.hash)), "{:?}", v.links);
        // With no change or decision at all, there is nothing to link.
        i.receipts.retain(|r| r.kind != "decision");
        assert!(build(&i).verify.links.is_empty());
    }

    #[test]
    fn separation_holds_and_a_planted_violation_is_found() {
        let d = build(&fixture());
        assert!(d.separation.held);
        assert_eq!(d.separation.violations, 0);
        assert_eq!((d.separation.approvals_checked, d.separation.changesets_checked), (2, 2));

        // Alice approves a change her own agent proposed.
        let mut i = fixture();
        i.receipts.push(receipt(6, "change", "wb_1", "user:alice", json!({ "changeset": "cs_e", "state": "applied", "proposer": "agent:ac_1" })));
        let s = build(&i).separation;
        assert!(!s.held);
        assert_eq!(s.violations, 1);
        assert_eq!(s.list[0], Violation { workbook: "wb_1".into(), changeset: "cs_e".into(), kind: "acts_for".into(), receipt: Some(6) });

        // Under a two-person rule, Bob gives both approvals.
        let mut i = fixture();
        for _ in 0..2 {
            i.approvals.push(ApprovalRow { workbook: "wb_1".into(), changeset: "cs_e".into(), approver: "user:bob".into(), digest: "e1".into() });
        }
        let s = build(&i).separation;
        assert_eq!(s.violations, 1);
        assert_eq!(s.list[0].kind, "twice");

        // Approvals in single-user mode cannot show separation.
        let mut i = fixture();
        i.receipts.push(receipt(6, "change", "wb_1", "local", json!({ "changeset": "cs_e", "state": "applied", "proposer": "agent:ac_1" })));
        let s = build(&i).separation;
        assert_eq!((s.violations, s.unattributed, s.held), (0, 1, false));
    }

    #[test]
    fn signature_verifies_and_digest_matches_the_embedded_data() {
        let dir = tempfile::tempdir().unwrap();
        let l = ledger::Ledger::open(dir.path()).unwrap();
        let mut i = fixture();
        i.evidence_kid = l.evidence_kid().to_string();
        let d = build(&i);
        let (html, digest) = sign_and_render(&d, &l).unwrap();
        let data_text = block(&html, DATA_OPEN).unwrap();
        assert_eq!(sha_hex(data_text.as_bytes()), digest);
        assert_eq!(serde_json::from_str::<ReportData>(data_text).unwrap(), d);
        assert!(html.contains(&format!("sha256:{digest}")));

        let key = l.evidence_public();
        let c = verify_html(&html, Some(&key)).unwrap();
        assert!(c.problems.is_empty(), "{:?}", c.problems);
        assert_eq!((c.signatures, c.digest.as_str(), c.self_keyed), (2, digest.as_str(), false));
        assert!(verify_html(&html, None).unwrap().problems.is_empty());

        // A changed number on the page, or in the data, fails.
        let edited = html.replacen("<td class=\"n\">3</td>", "<td class=\"n\">2</td>", 1);
        assert_ne!(edited, html);
        assert!(!verify_html(&edited, Some(&key)).unwrap().problems.is_empty());
        let edited = html.replacen("\"rejected\":1", "\"rejected\":0", 1);
        assert_ne!(edited, html);
        assert!(!verify_html(&edited, Some(&key)).unwrap().problems.is_empty());
        // Another key does not verify it.
        let other = tempfile::tempdir().unwrap();
        let k2 = ledger::Ledger::open(other.path()).unwrap().evidence_public();
        assert!(!verify_html(&html, Some(&k2)).unwrap().problems.is_empty());
    }

    #[test]
    fn the_report_holds_no_table_names_or_cell_values() {
        let dir = tempfile::tempdir().unwrap();
        let l = ledger::Ledger::open(dir.path()).unwrap();
        let (html, _) = sign_and_render(&build(&fixture()), &l).unwrap();
        for secret in ["invoices_secret", "ACME-4711", "98765", "customer", "Small invoices"] {
            assert!(!html.contains(secret), "the report shows {secret:?}");
        }
        assert!(html.contains("cs_a") || html.contains("cs_b"), "ids are fine");
        assert!(!html.contains("<link") && !html.contains("src=\""), "self-contained");
    }

    #[test]
    fn empty_sections_say_so() {
        let dir = tempfile::tempdir().unwrap();
        let l = ledger::Ledger::open(dir.path()).unwrap();
        let i = Inputs { space: SpaceRef { id: "sp_2".into(), name: "Empty".into() }, from_ms: FROM, to_ms: FROM + DAY, ..Default::default() };
        let (html, _) = sign_and_render(&build(&i), &l).unwrap();
        assert!(html.contains("None in this period."));
        assert!(html.contains("No log checkpoint was made in the period"));
        assert!(verify_html(&html, None).unwrap().problems.is_empty());
    }

    /// Witnesses and anchors that are not configured say so; configured ones with nothing yet
    /// say that instead; the page never shows a bare zero count for them.
    #[test]
    fn witnesses_and_anchors_say_when_they_are_not_configured() {
        let dir = tempfile::tempdir().unwrap();
        let l = ledger::Ledger::open(dir.path()).unwrap();
        let mut i = fixture();
        let (html, _) = sign_and_render(&build(&i), &l).unwrap();
        assert!(html.contains("Witnesses: not configured."), "{html}");
        assert!(html.contains("Anchors: not configured."));
        assert!(!html.contains("0 from 0 witness") && !html.contains("Public time anchors"));

        i.integrity.witnesses_configured = 2;
        i.integrity.quorum = 1;
        i.integrity.anchors_configured = true;
        let d = build(&i);
        assert_eq!(witness_line(&d.integrity), "Witnesses: 2 configured, 1 required. None cosigned a checkpoint of the period.");
        assert_eq!(anchor_line(&d.integrity), "Anchors: configured, but no sealed checkpoint of the period is anchored yet.");
        let (html, _) = sign_and_render(&d, &l).unwrap();
        assert!(html.contains("None cosigned a checkpoint of the period."));
        assert!(verify_html(&html, None).unwrap().problems.is_empty());

        i.integrity.cosignatures = 4;
        i.integrity.witnesses = 2;
        i.integrity.anchors = vec![AnchorRow { size: 5, kind: "rfc3161".into(), state: "stamped".into() }];
        let d = build(&i);
        assert_eq!(witness_line(&d.integrity), "Witnesses: 4 cosignature(s) from 2 witness(es) on the period's checkpoints; 2 configured, 1 required.");
        assert_eq!(anchor_line(&d.integrity), "Anchors: 1 public anchor(s) of the period's sealed checkpoints.");

        // No checkpoint in the period at all.
        let empty = Integrity { witnesses_configured: 1, quorum: 1, anchors_configured: true, ..Default::default() };
        assert!(witness_line(&empty).ends_with("There is no checkpoint of the period to cosign."));
        assert!(anchor_line(&empty).ends_with("There is no checkpoint of the period to anchor."));
        assert_eq!(witness_line(&Integrity::default()), "Witnesses: not configured. No outside witness cosigns this server's checkpoints.");
    }

    #[test]
    fn days_and_origins() {
        assert_eq!(day_start("1970-01-02").unwrap(), DAY);
        assert_eq!(day(day_start("2026-10-01").unwrap()), "2026-10-01");
        assert!(day_start("2026-02-30").is_err());
        assert!(day_start("26-10-01").is_err());
        assert_eq!(clean_origin("https://grid.example.com/").as_deref(), Some("https://grid.example.com"));
        assert_eq!(clean_origin("javascript:alert(1)"), None);
        assert_eq!(clean_origin("https://a.example/\"><script>"), None);
        assert_eq!(offline_origin(Some("https://a.example/"), Some("https://b.example"), 7878).unwrap().0, "https://a.example");
        assert_eq!(offline_origin(None, Some("https://b.example"), 7878).unwrap().0, "https://b.example");
        assert_eq!(offline_origin(None, None, 9000).unwrap().0, "http://127.0.0.1:9000");
        assert!(offline_origin(Some("ftp://x"), None, 7878).is_err());
        assert_eq!(draw("seed", 3, 5).len(), 3);
        assert_eq!(draw("seed", 0, 5), Vec::<usize>::new());
    }
}
