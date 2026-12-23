//! Sampled sign-off (docs/GOVERNED_SCALE_PLAN.md G1).
//!
//! A large change is approved after a person checked a random sample of its rows. The server
//! makes a random seed only once the proposal's effect digest is fixed, commits to it in the
//! receipt ledger, and then this module draws the sample: the change runs again inside a
//! transaction that is rolled back (the same capture a preview uses), its changed rows form
//! the population, and every row gets the key `sha256(seed ":" kind ":" _rf_id)`. In each
//! stratum the rows with the smallest keys are the sample. Anyone holding the seed and the
//! population can draw the same rows again.
//!
//! * Population: rows the change updates, inserts or deletes, identified by `_rf_id` (new rows
//!   by the id they get in the preview). The kind (`update`, `insert`, `delete`) is part of
//!   every stratum.
//! * Strata: with a numeric column, `bands` bands of equal row counts per kind (`ntile` over
//!   the column, rows ordered by value then id; empty values form their own band). With a text
//!   column, its 7 most common values per kind and `other`. Without a column, one per kind.
//!   For updated and new rows the band uses the value after the change, for deleted rows the
//!   value before it.
//! * Allocation: stratum h with N_h of N rows takes `min(N_h, ceil(n · N_h / N))` rows, so
//!   every row had at least an n/N chance to be picked. With N ≤ n every row is checked.
//!
//! The math is attribute (acceptance) sampling with a zero-acceptance plan: the sample size is
//! the smallest n with `(1 − p)^n ≤ 1 − c` for a tolerable error rate p and confidence c, and
//! the result is the exact one-sided Clopper-Pearson bound on the error rate for k wrong rows
//! in n. Because every stratum is sampled at least at the plan's rate, the bound for a simple
//! random sample of n rows holds for the whole change (it is slightly conservative).
//!
//! Monetary-unit sampling (`amount_column`): a row is drawn in proportion to the size of its
//! amount (absolute value; after the change, before it for deletes), so large amounts are
//! checked more often and the tolerable rate is a share of the total amount. Rows whose amount
//! is at least the sampling interval (total / n) are always checked (`certain`); among the
//! rest, row i gets the key `-ln(u_i) / amount_i` with `u_i` from `sha256(seed:kind:id)`, and
//! the smallest keys are drawn (weighted sampling without replacement). Rows without an amount
//! are never drawn and are counted apart. A wrong row counts its whole amount (100% taint).
//! The upper bound on the misstated share is the exact amount of wrong certain rows plus the
//! Poisson upper limit `λ_u(k, c) / n` times the rest's share, where `λ_u` is the mean whose
//! P(X ≤ k) is 1 − c; the plan size is the smallest n with `-ln(1 − c) / n ≤ p`.
//!
//! Sequential sampling: when the marks leave the result open, a person may draw more rows (up
//! to the rule's stages). The same seed and keys extend the sample, so every earlier row stays
//! in it. Each look spends part of the risk: stage s is evaluated at confidence
//! `1 − (1 − c) / s` (Bonferroni), which keeps the overall risk at most `1 − c`.

use anyhow::{anyhow, bail, Result};
use duckdb::params;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::sql::{ident, lit};
use crate::storage::ID;
use crate::workbook::{Mutation, Workbook};

/// Most rows one sample may hold.
pub const MAX_SAMPLE: u64 = 2_000;
/// Most text values that get a stratum of their own (the rest are `other`).
const TOP_VALUES: u64 = 7;

/// What to draw.
#[derive(Debug, Clone)]
pub struct SamplePlan {
    /// Rows the plan asks for (n).
    pub size: u64,
    /// The committed seed (hex).
    pub seed: String,
    /// The column strata follow, if any (ignored when the table has no such column).
    pub strata_column: Option<String>,
    /// Bands of a numeric column (2 to 10).
    pub bands: u32,
    /// Monetary-unit sampling: draw rows in proportion to this column's absolute value.
    pub amount_column: Option<String>,
    /// Monetary-unit sampling: rows with at least this amount are always checked (an expanded
    /// sample keeps the first stage's threshold, so its rows stay in it). None: total / size.
    pub certain_above: Option<f64>,
}

/// One stratum of the population and how many of its rows were drawn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct Stratum {
    /// `update`, `insert` or `delete`.
    pub kind: String,
    /// The band (`01`…`10`, `empty`), the text value, `other` or `all`.
    pub band: String,
    #[ts(type = "number")]
    pub rows: u64,
    #[ts(type = "number")]
    pub take: u64,
    /// Smallest and largest value of a numeric strata column in the band.
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low: Option<Value>,
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub high: Option<Value>,
}

/// One drawn row with what the change does to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SampledRow {
    pub kind: String,
    pub band: String,
    #[ts(type = "number")]
    pub id: i64,
    /// The row before the change (updates and deletes).
    #[ts(optional, type = "Record<string, unknown>")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Value>,
    /// The row after the change (updates and new rows).
    #[ts(optional, type = "Record<string, unknown>")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Value>,
    /// Monetary-unit sampling: the row's amount (absolute value).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
    /// Monetary-unit sampling: drawn for certain (its amount is at least the interval).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub certain: bool,
}

/// A drawn sample.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SampleDraw {
    pub table: String,
    /// Changed rows (N).
    #[ts(type = "number")]
    pub population: u64,
    pub strata: Vec<Stratum>,
    pub rows: Vec<SampledRow>,
    /// SHA-256 over `kind:id:band` of every population row, sorted by kind then id and joined
    /// by commas: an auditor who rebuilds the population checks it against this.
    pub population_digest: String,
    /// The strata column used (none when the table has no such column).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strata_column: Option<String>,
    /// The effect digest of the change the sample was drawn from.
    pub effect_digest: String,
    /// `rows` (attribute sampling) or `amount` (monetary-unit sampling).
    #[serde(default = "rows_method")]
    pub method: String,
    /// Monetary-unit sampling: the total amount of the changed rows.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount_total: Option<f64>,
    /// Monetary-unit sampling: the amount of the rows drawn for certain.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certain_total: Option<f64>,
    /// Monetary-unit sampling: the threshold for certain rows.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certain_above: Option<f64>,
    /// Monetary-unit sampling: changed rows without an amount (never drawn).
    #[serde(default)]
    #[ts(type = "number")]
    pub zero_amount_rows: u64,
    /// Which look this is (1 for the first draw; more after expansions).
    #[serde(default = "first_stage")]
    pub stage: u32,
}

fn rows_method() -> String {
    "rows".into()
}

fn first_stage() -> u32 {
    1
}

/// While a capture draws a sample: what to draw and, after it ran, the draw.
pub(crate) struct SampleHook {
    plan: SamplePlan,
    out: Option<SampleDraw>,
}

/// The sample size of a zero-acceptance attribute plan: the smallest n with
/// `(1 − tolerable)^n ≤ 1 − confidence`.
pub fn sample_size(tolerable: f64, confidence: f64) -> u64 {
    if !(tolerable > 0.0 && tolerable < 1.0 && confidence > 0.0 && confidence < 1.0) {
        return MAX_SAMPLE;
    }
    let n = ((1.0 - confidence).ln() / (1.0 - tolerable).ln()).ceil();
    (n.max(1.0) as u64).min(MAX_SAMPLE)
}

/// The sample size of a zero-error monetary-unit plan: the smallest n with
/// `-ln(1 − confidence) / n ≤ tolerable` (150 for 2% at 95%).
pub fn mus_sample_size(tolerable: f64, confidence: f64) -> u64 {
    if !(tolerable > 0.0 && tolerable < 1.0 && confidence > 0.0 && confidence < 1.0) {
        return MAX_SAMPLE;
    }
    let n = (-(1.0 - confidence).ln() / tolerable).ceil();
    (n.max(1.0) as u64).min(MAX_SAMPLE)
}

/// P(X ≤ k) for X ~ Poisson(λ).
fn poisson_cdf(k: u64, lambda: f64) -> f64 {
    if lambda <= 0.0 {
        return 1.0;
    }
    let mut term = (-lambda).exp();
    let mut acc = term;
    for i in 1..=k {
        term *= lambda / i as f64;
        acc += term;
    }
    acc.min(1.0)
}

/// The mean λ where the decreasing `f` crosses `target`, on [0, hi] (bisection).
fn solve_mean(f: impl Fn(f64) -> f64, target: f64, hi: f64) -> f64 {
    let (mut lo, mut hi) = (0.0_f64, hi);
    for _ in 0..200 {
        let mid = (lo + hi) / 2.0;
        if f(mid) > target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    (lo + hi) / 2.0
}

/// The Poisson upper limit: λ with P(X ≤ k | λ) = 1 − confidence (2.996 for k = 0 at 95%).
pub fn poisson_upper(k: u64, confidence: f64) -> f64 {
    solve_mean(|l| poisson_cdf(k, l), 1.0 - confidence, 10.0 * (k as f64 + 10.0))
}

/// The Poisson lower limit: λ with P(X ≥ k | λ) = 1 − confidence (0 for k = 0).
pub fn poisson_lower(k: u64, confidence: f64) -> f64 {
    if k == 0 {
        return 0.0;
    }
    solve_mean(|l| poisson_cdf(k - 1, l), confidence, 10.0 * (k as f64 + 10.0))
}

/// The confidence one look of a sequential sample is evaluated at: `1 − (1 − c) / stage`.
pub fn stage_confidence(confidence: f64, stage: u32) -> f64 {
    1.0 - (1.0 - confidence) / stage.max(1) as f64
}

/// The size a sample would need, with `wrong` rows marked wrong so far, for its bound to come
/// within the tolerable rate at the next look (`stage`): the smallest n whose upper bound with
/// that many wrong rows is at most `tolerable`. None: no sample of at most [`MAX_SAMPLE`] can.
pub fn next_size(wrong: u64, tolerable: f64, confidence: f64, stage: u32, by_amount: bool) -> Option<u64> {
    let c = stage_confidence(confidence, stage);
    if by_amount {
        let n = (poisson_upper(wrong, c) / tolerable).ceil() as u64;
        return (n <= MAX_SAMPLE).then_some(n.max(1));
    }
    (wrong.max(1)..=MAX_SAMPLE).find(|&n| upper_bound(wrong, n, c) <= tolerable)
}

/// Evaluate a monetary-unit sample: `total` is the changed rows' total amount, of which
/// `certain_total` was drawn for certain; `sampled_rest` rows were drawn from the rest by
/// weight, `wrong_rest` of them wrong; `wrong_certain` is the amount of wrong certain rows.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_amount(population: u64, planned: u64, sampled: u64, marked: u64, total: f64, certain_total: f64, sampled_rest: u64, wrong_rest: u64, wrong_certain: f64, tolerable: f64, confidence: f64) -> SampleEvaluation {
    let rest = (total - certain_total).max(0.0);
    let census = sampled >= population;
    let share = |x: f64| if total > 0.0 { x / total } else { 0.0 };
    let known = share(wrong_certain);
    let (upper, lower) = if census || rest <= 0.0 {
        (known, known)
    } else {
        let n = sampled_rest.max(1) as f64;
        (known + share(rest) * (poisson_upper(wrong_rest, confidence) / n).min(1.0), known + share(rest) * (poisson_lower(wrong_rest, confidence) / n).min(1.0))
    };
    let wrong = wrong_rest + u64::from(wrong_certain > 0.0);
    let decision = if marked < sampled {
        SampleDecision::Incomplete
    } else if census {
        if known == 0.0 { SampleDecision::Accept } else { SampleDecision::Reject }
    } else if upper <= tolerable {
        SampleDecision::Accept
    } else if lower > tolerable {
        SampleDecision::Reject
    } else {
        SampleDecision::FullReview
    };
    let c = pct(confidence);
    let method = format!(
        "Monetary-unit sampling: rows were drawn in proportion to their amount, by the committed seed. Rows with an amount of at least the interval were all checked ({} of the total); the misstated share is their wrong amount plus the Poisson upper limit for {wrong_rest} wrong row(s) in {sampled_rest}, divided by {sampled_rest}, times the rest's share, at {c} confidence (100% taint for a wrong row). Plan: n = {planned}, the smallest n with -ln(1 - {confidence}) / n <= {tolerable}.",
        pct(share(certain_total))
    );
    let statement = match decision {
        SampleDecision::Incomplete => format!("{marked} of {sampled} sampled rows are checked. Check every one to get a result."),
        SampleDecision::Accept => format!("With {c} confidence at most {} of the changed amount is misstated, within the tolerable {}. The sample supports approval.", pct(upper), pct(tolerable)),
        SampleDecision::Reject => format!("With {c} confidence at least {} of the changed amount is misstated, more than the tolerable {}. Reject it.", pct(lower), pct(tolerable)),
        SampleDecision::FullReview => format!(
            "With {c} confidence at most {} of the changed amount is misstated, above the tolerable {}, but the sample cannot show it is above it either. Draw more rows if the rule allows, approve only after checking every row, or reject it.",
            pct(upper),
            pct(tolerable)
        ),
    };
    SampleEvaluation { decision, population, planned, sampled, marked, wrong, tolerable, confidence, upper, lower, census, method, statement }
}

/// P(X ≤ k) for X ~ Binomial(n, p), summed in log space.
fn binom_cdf(k: u64, n: u64, p: f64) -> f64 {
    if p <= 0.0 {
        return 1.0;
    }
    if p >= 1.0 {
        return if k >= n { 1.0 } else { 0.0 };
    }
    let (lp, lq) = (p.ln(), (1.0 - p).ln());
    let mut log_choose = 0.0;
    let mut acc = 0.0;
    for i in 0..=k.min(n) {
        if i > 0 {
            log_choose += ((n - i + 1) as f64).ln() - (i as f64).ln();
        }
        acc += (log_choose + i as f64 * lp + (n - i) as f64 * lq).exp();
    }
    acc.min(1.0)
}

/// The p in [0, 1] where the decreasing function `f` crosses `target` (bisection).
fn solve(f: impl Fn(f64) -> f64, target: f64) -> f64 {
    let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
    for _ in 0..200 {
        let mid = (lo + hi) / 2.0;
        if f(mid) > target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    (lo + hi) / 2.0
}

/// The exact one-sided upper bound (Clopper-Pearson) on the error rate at `confidence`, for
/// `k` wrong rows in `n`: the rate p with P(X ≤ k | n, p) = 1 − confidence.
pub fn upper_bound(k: u64, n: u64, confidence: f64) -> f64 {
    if n == 0 {
        return 1.0;
    }
    if k >= n {
        return 1.0;
    }
    solve(|p| binom_cdf(k, n, p), 1.0 - confidence)
}

/// The exact one-sided lower bound: the rate p with P(X ≥ k | n, p) = 1 − confidence.
pub fn lower_bound(k: u64, n: u64, confidence: f64) -> f64 {
    if k == 0 || n == 0 {
        return 0.0;
    }
    // P(X ≥ k) = 1 − P(X ≤ k − 1) increases with p; P(X ≤ k − 1) decreases.
    solve(|p| binom_cdf(k - 1, n, p), confidence)
}

/// What the marks say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SampleDecision {
    /// Not every sampled row is marked yet.
    Incomplete,
    /// The bound is within the tolerable rate: the sample supports approval.
    Accept,
    /// The sample cannot support approval and cannot rule it out: approve only after checking
    /// every row.
    FullReview,
    /// Even the lower bound is above the tolerable rate (or, with every row checked, some are
    /// wrong): reject it.
    Reject,
}

/// The evaluation of a marked sample, with the math stated so an auditor can redo it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SampleEvaluation {
    pub decision: SampleDecision,
    /// Changed rows (N).
    #[ts(type = "number")]
    pub population: u64,
    /// Rows the plan asks for (n); the bound uses it.
    #[ts(type = "number")]
    pub planned: u64,
    /// Rows drawn (at least `planned`, or N when every row is checked).
    #[ts(type = "number")]
    pub sampled: u64,
    #[ts(type = "number")]
    pub marked: u64,
    /// Rows marked wrong (k).
    #[ts(type = "number")]
    pub wrong: u64,
    pub tolerable: f64,
    pub confidence: f64,
    /// One-sided upper and lower bounds on the error rate (exact binomial, Clopper-Pearson);
    /// with every row checked, both are the exact rate k/N.
    pub upper: f64,
    pub lower: f64,
    /// Every changed row was in the sample.
    pub census: bool,
    /// The math in words.
    pub method: String,
    /// What it means, in one or two sentences.
    pub statement: String,
}

fn pct(x: f64) -> String {
    let v = x * 100.0;
    if v >= 10.0 || v == v.round() {
        format!("{v:.1}%").replace(".0%", "%")
    } else {
        format!("{v:.2}%")
    }
}

/// Evaluate `wrong` of `marked` rows of a sample of `sampled` (plan `planned`) from a change
/// of `population` rows.
pub fn evaluate(population: u64, planned: u64, sampled: u64, marked: u64, wrong: u64, tolerable: f64, confidence: f64) -> SampleEvaluation {
    let census = sampled >= population;
    let n = if census { population } else { planned.min(sampled).max(1) };
    let (upper, lower) = if census {
        let r = if population == 0 { 0.0 } else { wrong as f64 / population as f64 };
        (r, r)
    } else {
        (upper_bound(wrong, n, confidence), lower_bound(wrong, n, confidence))
    };
    let decision = if marked < sampled {
        SampleDecision::Incomplete
    } else if census {
        if wrong == 0 { SampleDecision::Accept } else { SampleDecision::Reject }
    } else if upper <= tolerable {
        SampleDecision::Accept
    } else if lower > tolerable {
        SampleDecision::Reject
    } else {
        SampleDecision::FullReview
    };
    let c = pct(confidence);
    let method = if census {
        format!("Every one of the {population} changed rows was drawn, so the error rate is exact: wrong rows divided by {population}.")
    } else {
        format!(
            "Attribute sampling with a zero-acceptance plan: n = {planned} is the smallest n with (1 - {t})^n <= 1 - {cf}. Rows were drawn by the committed seed, in strata, each stratum at least at the rate n/N = {planned}/{population}. Bounds are exact one-sided binomial (Clopper-Pearson) bounds at {c} confidence for k wrong rows in n = {n}.",
            t = tolerable,
            cf = confidence,
        )
    };
    let statement = match decision {
        SampleDecision::Incomplete => format!("{marked} of {sampled} sampled rows are checked. Check every one to get a result."),
        SampleDecision::Accept if census => "Every changed row was checked and none is wrong.".to_string(),
        SampleDecision::Accept => format!(
            "{wrong} of {n} sampled rows {} wrong. With {c} confidence at most {} of all {population} rows are wrong, within the tolerable {}. The sample supports approval.",
            if wrong == 1 { "is" } else { "are" },
            pct(upper),
            pct(tolerable)
        ),
        SampleDecision::Reject if census => format!("Every changed row was checked and {wrong} {} wrong. Reject it and ask for a corrected change.", if wrong == 1 { "is" } else { "are" }),
        SampleDecision::Reject => format!(
            "{wrong} of {n} sampled rows are wrong. With {c} confidence at least {} of all rows are wrong, more than the tolerable {}. Reject it.",
            pct(lower),
            pct(tolerable)
        ),
        SampleDecision::FullReview => format!(
            "{wrong} of {n} sampled rows {} wrong. With {c} confidence the error rate is at most {}, above the tolerable {}, but the sample cannot show it is above it either. Approve only after checking every row, or reject it.",
            if wrong == 1 { "is" } else { "are" },
            pct(upper),
            pct(tolerable)
        ),
    };
    SampleEvaluation { decision, population, planned, sampled, marked, wrong, tolerable, confidence, upper, lower, census, method, statement }
}

impl Workbook {
    /// Draw the sample of pending changeset `id` with `plan`: its operation runs again inside a
    /// transaction that is rolled back, and the sample is drawn from the rows it changes. Fails
    /// when the change no longer has the effect that was proposed (it would go stale).
    pub fn draw_sample(&mut self, id: &str, plan: &SamplePlan) -> Result<SampleDraw> {
        let cs = self.changeset(id)?.ok_or_else(|| anyhow!("changeset {id} not found"))?;
        if cs.state != "pending" {
            bail!("this changeset is {}; only a pending one is sampled", cs.state);
        }
        if plan.size == 0 || plan.size > MAX_SAMPLE {
            bail!("a sample has 1 to {MAX_SAMPLE} rows");
        }
        self.sample_hook = Some(SampleHook { plan: plan.clone(), out: None });
        // The proposal's digest covers its read proof's root (readproof.rs).
        self.read_scope = cs.effect.reads.as_ref().map(|r| crate::readproof::ReadScope { root: r.root.clone(), coverage: None });
        let m = Mutation { id: None, op: "preview_change", actor: Some(&cs.proposer), summary: "sample".into() };
        let ran = self.capture_change(m, &cs.op, 0, |_| false, |_, _, _| Ok(()));
        self.read_scope = None;
        let hook = self.sample_hook.take();
        let (effect, _) = ran?;
        if effect.digest != cs.effect.digest {
            bail!("the data changed since this change was proposed, so it would not apply as reviewed; ask the agent to propose it again");
        }
        let mut draw = hook.and_then(|h| h.out).ok_or_else(|| anyhow!("this change touches no table rows to sample"))?;
        draw.effect_digest = effect.digest;
        Ok(draw)
    }
}

/// Inside a capture that draws a sample: draw it from one table's changed rows. `ins`,
/// `upd_a`, `upd_b` and `del` are queries of the inserted rows, the updated rows after and
/// before, and the deleted rows, each with `_rf_id`.
pub(crate) fn sample_in_capture(conn: &duckdb::Connection, slot: &mut Option<SampleHook>, table: &str, ins: &str, upd_a: &str, upd_b: &str, del: &str) -> Result<()> {
    let Some(hook) = slot.as_mut() else { return Ok(()) };
    if table.starts_with("_rf_") || hook.out.is_some() {
        return Ok(());
    }
    hook.out = Some(draw_from(conn, table, &hook.plan, ins, upd_a, upd_b, del)?);
    Ok(())
}

/// A uniform number in (0, 1) from `sha256(seed:kind:id)`: its first 8 bytes over 2^64.
pub fn unit_key(seed: &str, kind: &str, id: i64) -> f64 {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(format!("{seed}:{kind}:{id}").as_bytes());
    let mut b = [0u8; 8];
    b.copy_from_slice(&h[..8]);
    ((u64::from_be_bytes(b) as f64) + 0.5) / 18_446_744_073_709_551_616.0
}

/// Monetary-unit sampling over one table's changed rows (see the module docs).
#[allow(clippy::too_many_arguments)]
fn draw_by_amount(conn: &duckdb::Connection, table: &str, plan: &SamplePlan, column: &str, ins: &str, upd_a: &str, upd_b: &str, del: &str) -> Result<SampleDraw> {
    let c = ident(column);
    let amount = |alias: &str| format!("abs(TRY_CAST({alias}.{c} AS DOUBLE))");
    let pop = format!(
        "SELECT 'update' AS kind, a.{ID} AS id, {} AS amt FROM ({upd_a}) a
         UNION ALL SELECT 'insert', i.{ID}, {} FROM ({ins}) i
         UNION ALL SELECT 'delete', d.{ID}, {} FROM ({del}) d",
        amount("a"),
        amount("i"),
        amount("d")
    );
    let mut rows: Vec<(String, i64, f64)> = Vec::new();
    let mut zero = 0u64;
    {
        let mut s = conn.prepare(&format!("SELECT kind, id, amt FROM ({pop}) ORDER BY kind, id"))?;
        let it = s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<f64>>(2)?)))?;
        for r in it {
            let (kind, id, amt) = r?;
            match amt.filter(|a| a.is_finite() && *a > 0.0) {
                Some(a) => rows.push((kind, id, a)),
                None => zero += 1,
            }
        }
    }
    let population = rows.len() as u64 + zero;
    if rows.is_empty() {
        bail!("no changed row has an amount in {column:?} to sample by");
    }
    let total: f64 = rows.iter().map(|r| r.2).sum();
    let n = plan.size.max(1);
    let interval = plan.certain_above.unwrap_or(total / n as f64);
    #[allow(clippy::type_complexity)]
    let (certain, rest): (Vec<&(String, i64, f64)>, Vec<&(String, i64, f64)>) = rows.iter().partition(|r| r.2 >= interval);
    let certain_total: f64 = certain.iter().map(|r| r.2).sum();
    let quota = (n as usize).saturating_sub(certain.len());
    let mut keyed: Vec<(f64, &(String, i64, f64))> = rest.iter().map(|r| (-unit_key(&plan.seed, &r.0, r.1).ln() / r.2, *r)).collect();
    keyed.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1 .1.cmp(&b.1 .1)));
    let mut picked: Vec<(String, String, i64, f64, bool)> = certain.iter().map(|r| (r.0.clone(), "certain".to_string(), r.1, r.2, true)).collect();
    picked.extend(keyed.into_iter().take(quota).map(|(_, r)| (r.0.clone(), "weighted".to_string(), r.1, r.2, false)));
    picked.sort_by(|a, b| (&a.0, a.1 != "certain", a.2).cmp(&(&b.0, b.1 != "certain", b.2)));
    let population_digest: String = {
        use sha2::{Digest, Sha256};
        let mut all: Vec<String> = rows.iter().map(|r| format!("{}:{}:{}", r.0, r.1, r.2)).collect();
        all.sort();
        crate::readproof::hex(&Sha256::digest(all.join(",").as_bytes()))
    };
    let mut strata = Vec::new();
    for kind in ["delete", "insert", "update"] {
        for (band, is_certain) in [("certain", true), ("weighted", false)] {
            let here = rows.iter().filter(|r| r.0 == kind && (r.2 >= interval) == is_certain).count() as u64;
            let take = picked.iter().filter(|p| p.0 == kind && p.4 == is_certain).count() as u64;
            if here > 0 {
                strata.push(Stratum { kind: kind.into(), band: band.into(), rows: here, take, low: None, high: None });
            }
        }
    }
    let fetch = |q: &str, ids: &[i64]| -> Result<std::collections::HashMap<i64, Value>> {
        let mut out = std::collections::HashMap::new();
        if ids.is_empty() {
            return Ok(out);
        }
        let list = crate::sql::id_list(ids);
        let mut s = conn.prepare(&format!("SELECT x.{ID}, CAST(to_json(x) AS VARCHAR) FROM ({q}) x WHERE x.{ID} IN ({list})"))?;
        let it = s.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        for r in it {
            let (id, j) = r?;
            out.insert(id, serde_json::from_str(&j)?);
        }
        Ok(out)
    };
    let ids_of = |k: &str| picked.iter().filter(|p| p.0 == k).map(|p| p.2).collect::<Vec<_>>();
    let (upd_ids, ins_ids, del_ids) = (ids_of("update"), ids_of("insert"), ids_of("delete"));
    let (before_u, after_u, after_i, before_d) = (fetch(upd_b, &upd_ids)?, fetch(upd_a, &upd_ids)?, fetch(ins, &ins_ids)?, fetch(del, &del_ids)?);
    let out = picked
        .into_iter()
        .map(|(kind, band, id, amt, certain)| {
            let (before, after) = match kind.as_str() {
                "update" => (before_u.get(&id).cloned(), after_u.get(&id).cloned()),
                "insert" => (None, after_i.get(&id).cloned()),
                _ => (before_d.get(&id).cloned(), None),
            };
            SampledRow { kind, band, id, before, after, amount: Some(amt), certain }
        })
        .collect();
    Ok(SampleDraw {
        table: table.to_string(),
        population,
        strata,
        rows: out,
        population_digest,
        strata_column: None,
        effect_digest: String::new(),
        method: "amount".into(),
        amount_total: Some(total),
        certain_total: Some(certain_total),
        certain_above: Some(interval),
        zero_amount_rows: zero,
        stage: 1,
    })
}

fn draw_from(conn: &duckdb::Connection, table: &str, plan: &SamplePlan, ins: &str, upd_a: &str, upd_b: &str, del: &str) -> Result<SampleDraw> {
    // Monetary-unit sampling when the plan names an amount column the table has.
    if let Some(c) = plan.amount_column.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        let found: Option<String> = conn
            .prepare("SELECT column_name FROM duckdb_columns() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = ? AND lower(column_name) = lower(?)")?
            .query_map(params![table, c], |r| r.get(0))?
            .next()
            .transpose()?;
        let column = found.ok_or_else(|| anyhow!("{table:?} has no column {c:?} to sample by amount"))?;
        return draw_by_amount(conn, table, plan, &column, ins, upd_a, upd_b, del);
    }
    // The strata column, if the table has it: numeric or text.
    let column: Option<(String, bool)> = match &plan.strata_column {
        Some(c) if !c.trim().is_empty() => {
            let found: Option<(String, String)> = conn
                .prepare(
                    "SELECT column_name, data_type FROM duckdb_columns() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = ? AND lower(column_name) = lower(?)",
                )?
                .query_map(params![table, c.trim()], |r| Ok((r.get(0)?, r.get(1)?)))?
                .next()
                .transpose()?;
            found.map(|(name, ty)| {
                let numeric = ["TINYINT", "SMALLINT", "INTEGER", "BIGINT", "HUGEINT", "UTINYINT", "USMALLINT", "UINTEGER", "UBIGINT", "FLOAT", "DOUBLE", "REAL"].contains(&ty.as_str()) || ty.starts_with("DECIMAL");
                (name, numeric)
            })
        }
        _ => None,
    };
    let sv = |alias: &str| match &column {
        Some((c, true)) => format!("TRY_CAST({alias}.{} AS DOUBLE)", ident(c)),
        Some((c, false)) => format!("CAST({alias}.{} AS VARCHAR)", ident(c)),
        None => "NULL".to_string(),
    };
    let pop = format!(
        "SELECT 'update' AS kind, a.{ID} AS id, {} AS sv FROM ({upd_a}) a
         UNION ALL SELECT 'insert', i.{ID}, {} FROM ({ins}) i
         UNION ALL SELECT 'delete', d.{ID}, {} FROM ({del}) d",
        sv("a"),
        sv("i"),
        sv("d")
    );
    let band = match &column {
        Some((_, true)) => format!(
            "CASE WHEN sv IS NULL THEN 'empty' ELSE lpad(CAST(ntile({}) OVER (PARTITION BY kind, sv IS NULL ORDER BY sv, id) AS VARCHAR), 2, '0') END",
            plan.bands.clamp(2, 10)
        ),
        Some((_, false)) => format!(
            "CASE WHEN dense_rank() OVER (PARTITION BY kind ORDER BY freq DESC, sv NULLS FIRST) <= {TOP_VALUES} THEN coalesce(sv, '(empty)') ELSE 'other' END"
        ),
        None => "'all'".to_string(),
    };
    let freq = if matches!(column, Some((_, false))) { ", count(*) OVER (PARTITION BY kind, sv) AS freq" } else { "" };
    let work = format!("_rf_sample_{}", crate::storage::now_ms());
    let seed = lit(&plan.seed);
    conn.execute_batch(&format!(
        "CREATE TABLE {w} AS
         SELECT kind, id, sv, band, sha256({seed} || ':' || kind || ':' || CAST(id AS VARCHAR)) AS h
         FROM (SELECT kind, id, sv, {band} AS band FROM (SELECT kind, id, sv{freq} FROM ({pop})))",
        w = ident(&work)
    ))?;
    let out = draw_in(conn, &work, table, plan, column.as_ref().map(|c| c.0.clone()), column.as_ref().is_some_and(|c| c.1), ins, upd_a, upd_b, del);
    let _ = conn.execute_batch(&format!("DROP TABLE IF EXISTS {}", ident(&work)));
    out
}

#[allow(clippy::too_many_arguments)]
fn draw_in(conn: &duckdb::Connection, work: &str, table: &str, plan: &SamplePlan, column: Option<String>, numeric: bool, ins: &str, upd_a: &str, upd_b: &str, del: &str) -> Result<SampleDraw> {
    let w = ident(work);
    let population = conn.query_row(&format!("SELECT count(*) FROM {w}"), [], |r| r.get::<_, i64>(0))? as u64;
    if population == 0 {
        bail!("this change touches no table rows to sample");
    }
    let n = plan.size as i64;
    let big_n = population as i64;
    let (low, high) = if numeric { ("CAST(min(sv) AS VARCHAR)", "CAST(max(sv) AS VARCHAR)") } else { ("NULL", "NULL") };
    let mut strata = Vec::new();
    {
        let mut s = conn.prepare(&format!(
            "SELECT kind, band, count(*) AS rows, least(count(*), (? * count(*) + ? - 1) // ?) AS take, {low}, {high}
             FROM {w} GROUP BY kind, band ORDER BY kind, band"
        ))?;
        let rows = s.query_map(params![n, big_n, big_n], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, Option<String>>(5)?))
        })?;
        for row in rows {
            let (kind, band, rows, take, lo, hi) = row?;
            let num = |v: Option<String>| v.and_then(|s| s.parse::<f64>().ok()).and_then(|f| serde_json::Number::from_f64(f).map(Value::Number));
            strata.push(Stratum { kind, band, rows: rows as u64, take: take as u64, low: num(lo), high: num(hi) });
        }
    }
    let population_digest: String = conn.query_row(
        &format!("SELECT sha256(string_agg(kind || ':' || CAST(id AS VARCHAR) || ':' || band, ',' ORDER BY kind, id)) FROM {w}"),
        [],
        |r| r.get(0),
    )?;
    // Per stratum, the rows with the smallest keys.
    let mut picked: Vec<(String, String, i64)> = Vec::new();
    {
        let mut s = conn.prepare(&format!(
            "WITH alloc AS (SELECT kind, band, least(count(*), (? * count(*) + ? - 1) // ?) AS take FROM {w} GROUP BY kind, band),
             ranked AS (SELECT kind, band, id, row_number() OVER (PARTITION BY kind, band ORDER BY h, id) AS rk FROM {w})
             SELECT r.kind, r.band, r.id FROM ranked r JOIN alloc a USING (kind, band) WHERE r.rk <= a.take ORDER BY r.kind, r.band, r.rk"
        ))?;
        let rows = s.query_map(params![n, big_n, big_n], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))?;
        for row in rows {
            picked.push(row?);
        }
    }
    // The rows as they are before and after the change.
    let fetch = |conn: &duckdb::Connection, q: &str, ids: &[i64]| -> Result<std::collections::HashMap<i64, Value>> {
        let mut out = std::collections::HashMap::new();
        if ids.is_empty() {
            return Ok(out);
        }
        let list = crate::sql::id_list(ids);
        let mut s = conn.prepare(&format!("SELECT x.{ID}, CAST(to_json(x) AS VARCHAR) FROM ({q}) x WHERE x.{ID} IN ({list})"))?;
        let rows = s.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (id, j) = row?;
            out.insert(id, serde_json::from_str(&j)?);
        }
        Ok(out)
    };
    let ids_of = |k: &str| picked.iter().filter(|p| p.0 == k).map(|p| p.2).collect::<Vec<_>>();
    let (upd_ids, ins_ids, del_ids) = (ids_of("update"), ids_of("insert"), ids_of("delete"));
    let before_u = fetch(conn, upd_b, &upd_ids)?;
    let after_u = fetch(conn, upd_a, &upd_ids)?;
    let after_i = fetch(conn, ins, &ins_ids)?;
    let before_d = fetch(conn, del, &del_ids)?;
    let rows = picked
        .into_iter()
        .map(|(kind, band, id)| {
            let (before, after) = match kind.as_str() {
                "update" => (before_u.get(&id).cloned(), after_u.get(&id).cloned()),
                "insert" => (None, after_i.get(&id).cloned()),
                _ => (before_d.get(&id).cloned(), None),
            };
            SampledRow { kind, band, id, before, after, amount: None, certain: false }
        })
        .collect();
    Ok(SampleDraw {
        table: table.to_string(),
        population,
        strata,
        rows,
        population_digest,
        strata_column: column,
        effect_digest: String::new(),
        method: "rows".into(),
        amount_total: None,
        certain_total: None,
        certain_above: None,
        zero_amount_rows: 0,
        stage: 1,
    })
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plan_size_follows_the_zero_acceptance_formula() {
        // ln(0.05) / ln(0.98) = 148.28…
        assert_eq!(sample_size(0.02, 0.95), 149);
        assert_eq!(sample_size(0.05, 0.95), 59);
        assert_eq!(sample_size(0.01, 0.99), 459);
        // With no wrong row in n, the upper bound is 1 − (1 − c)^(1/n), within the tolerable rate.
        let u = upper_bound(0, 149, 0.95);
        assert!((u - (1.0 - 0.05_f64.powf(1.0 / 149.0))).abs() < 1e-9, "{u}");
        assert!(u <= 0.02);
        assert!(upper_bound(0, 148, 0.95) > 0.02);
    }

    #[test]
    fn bounds_match_known_clopper_pearson_values() {
        // k = 1, n = 149, 95% one-sided: upper ≈ 3.15%, lower ≈ 0.034%.
        let (u, l) = (upper_bound(1, 149, 0.95), lower_bound(1, 149, 0.95));
        assert!((u - 0.0315).abs() < 0.0005, "{u}");
        assert!((l - 0.000344).abs() < 0.00005, "{l}");
        assert!(lower_bound(0, 100, 0.95) == 0.0);
        assert!(upper_bound(10, 10, 0.95) == 1.0);
    }

    #[test]
    fn monetary_unit_plans_and_limits_follow_the_poisson_tables() {
        // -ln(0.05) = 2.996: 150 rows for 2% at 95%.
        assert_eq!(mus_sample_size(0.02, 0.95), 150);
        assert!((poisson_upper(0, 0.95) - 2.9957).abs() < 0.001);
        assert!((poisson_upper(1, 0.95) - 4.7439).abs() < 0.001);
        assert_eq!(poisson_lower(0, 0.95), 0.0);
        // No wrong row in 150 drawn by amount: within 2%.
        let e = evaluate_amount(5_000, 150, 150, 150, 1_000_000.0, 0.0, 150, 0, 0.0, 0.02, 0.95);
        assert_eq!(e.decision, SampleDecision::Accept);
        // A wrong certain row of 3% of the total: rejected outright.
        let e = evaluate_amount(5_000, 150, 151, 151, 1_000_000.0, 50_000.0, 150, 0, 30_000.0, 0.02, 0.95);
        assert_eq!(e.decision, SampleDecision::Reject);
        let k = unit_key("s", "update", 7);
        assert!(k > 0.0 && k < 1.0 && k == unit_key("s", "update", 7));
    }

    #[test]
    fn a_sequential_sample_grows_and_spends_its_risk_per_look() {
        assert!((stage_confidence(0.95, 2) - 0.975).abs() < 1e-12);
        // One wrong row in 149 leaves 2% at 95% open; the next look needs more rows.
        let n = next_size(1, 0.02, 0.95, 2, false).unwrap();
        assert!(n > 149 && upper_bound(1, n, 0.975) <= 0.02, "{n}");
        assert!(next_size(1, 0.02, 0.95, 2, true).unwrap() > 150);
        assert!(next_size(500, 0.02, 0.95, 2, false).is_none());
    }

    #[test]
    fn decisions_accept_review_or_reject() {
        let e = |marked, wrong| evaluate(40_000, 149, 151, marked, wrong, 0.02, 0.95).decision;
        assert_eq!(e(100, 0), SampleDecision::Incomplete);
        assert_eq!(e(151, 0), SampleDecision::Accept);
        assert_eq!(e(151, 1), SampleDecision::FullReview);
        assert_eq!(e(151, 9), SampleDecision::Reject);
        // Every row checked: exact.
        assert_eq!(evaluate(80, 149, 80, 80, 0, 0.02, 0.95).decision, SampleDecision::Accept);
        assert_eq!(evaluate(80, 149, 80, 80, 1, 0.02, 0.95).decision, SampleDecision::Reject);
    }
}
