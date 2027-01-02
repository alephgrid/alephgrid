//! Exposure budgets (docs/MCP.md): rolling limits, in business terms, on
//! what one agent connection's changes may move, counted across all of its changesets.
//!
//! A space owner gives a connection budgets, each for one workbook: a valuation over the diff
//! of a table (an aggregate such as `sum((coalesce(new.qty, 0) - coalesce(old.qty, 0)) *
//! new.unit_cost)`), a per-key valuation (a row expression summed per value of a key column,
//! for "no price moves more than 8% in 30 days"), or the move of a pinned key figure. Each has
//! a direction (increases, decreases or both count), a limit, a rolling window in days and an
//! action: `refuse` the proposal, or `block_approval` while it is past the limit.
//!
//! The valuation runs inside the preview's transaction on exactly the rows the effect digest
//! covers (`alephgrid_core::figures`), so the applied change has the same value. Usage lives in
//! the control database (`exposure_usage`, `exposure_keys`): every changeset of the connection
//! that is pending or applied counts, so splitting a change into smaller ones does not help.
//! A change counts in the window in which it is applied: while it waits, or while its outcome
//! is not known, it counts whatever its age, and its time is set when it is applied ([`follow`]).
//! The check and the reservation are one transaction that first locks the budget's row, so
//! two nodes of a cluster cannot both spend the end of a budget. A change's usage follows its
//! state (`Store::decide_proposal`): rejected, withdrawn, stale, failed and reverted changes
//! give their share back; one reverted in part gives back the part that was taken back
//! ([`keep_left`]). A value that is not a finite number, or one with more keys than a valuation
//! keeps, goes past every budget. Usage adds up what each change moves in the budget's direction; a
//! later change the other way does not give budget back (a revert does).
//!
//! Budgets per person acted for: an owner can also give budgets to a person (kept under the
//! owner key `person:<user id>`). Every change of every agent connection acting for that
//! person counts against them, so a person with several agents cannot spread a change across
//! them to pass a limit.

use std::collections::BTreeMap;

use anyhow::{anyhow, bail, Result};
use duckdb::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use ts_rs::TS;

use crate::auth::Store;
use alephgrid_core::{Effect, KeyAmount, Valuation};

/// Budgets one connection may have.
pub const MAX_BUDGETS: usize = 20;
/// One day, in milliseconds.
const DAY_MS: u64 = 86_400_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ExposureKind {
    /// An aggregate over the diff of a table.
    Total,
    /// A row expression summed per value of a key column; each key has the limit.
    PerKey,
    /// The move of a pinned key figure.
    Figure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Increase,
    Decrease,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ExposureAction {
    /// A proposal past the budget is refused; nothing is recorded.
    Refuse,
    /// It is recorded, but cannot be approved while it is past the budget.
    BlockApproval,
}

/// One budget of an agent connection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ExposureBudget {
    /// Given by the server when first saved.
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub workbook: String,
    pub kind: ExposureKind,
    /// `total` and `per_key`: the table whose changes are valued.
    #[serde(default)]
    pub table: String,
    /// `total`: an aggregate over `old` and `new` rows; `per_key`: a row expression.
    #[serde(default)]
    pub expr: String,
    /// `per_key`: the stored column the expression is summed by.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// `figure`: the key figure's id.
    #[serde(default)]
    pub figure: String,
    pub direction: Direction,
    pub limit: f64,
    pub window_days: u32,
    pub action: ExposureAction,
    /// How to show amounts (`$`, `units`, `%`…).
    #[serde(default)]
    pub unit: String,
}

impl ExposureBudget {
    /// SHA-256 of its canonical JSON (receipts name it).
    pub fn digest(&self) -> String {
        alephgrid_auth::hex(&Sha256::digest(serde_json::to_vec(self).unwrap_or_default()))
    }

    /// The valuation the preview runs for it (none for a figure budget).
    pub fn valuation(&self) -> Option<Valuation> {
        match self.kind {
            ExposureKind::Figure => None,
            ExposureKind::Total => Some(Valuation { id: self.id.clone(), table: self.table.clone(), expr: self.expr.clone(), key: None }),
            ExposureKind::PerKey => Some(Valuation { id: self.id.clone(), table: self.table.clone(), expr: self.expr.clone(), key: self.key.clone() }),
        }
    }

    fn window_start(&self, now: u64) -> u64 {
        now.saturating_sub(self.window_days as u64 * DAY_MS)
    }
}

/// What one change does to one budget.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ExposureLine {
    pub budget: String,
    pub name: String,
    #[serde(default)]
    pub unit: String,
    pub kind: ExposureKind,
    pub direction: Direction,
    pub action: ExposureAction,
    pub limit: f64,
    pub window_days: u32,
    /// What this change uses (per key: of the key closest to its limit).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
    /// Used by the connection's other pending and applied changes in the window.
    pub used_before: f64,
    pub used_after: f64,
    /// Past the limit with this change (or its value could not be computed).
    pub over: bool,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// A budget of the person the agent acts for (every connection acting for them counts).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
}

/// A budget with what the connection used of it now.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct BudgetUsage {
    pub budget: ExposureBudget,
    /// Used in the window (per key: the key that used most).
    pub used: f64,
    /// Changes counted in the window.
    #[ts(type = "number")]
    pub changesets: u64,
    /// Per key: the keys that used most, largest first (a few).
    #[serde(default)]
    pub keys: Vec<KeyAmount>,
}

/// Which rows of `exposure_usage` and `exposure_keys` count in a window that starts at the
/// parameter. An applied change counts from when it was applied. One that waits, or whose
/// outcome is not known, always counts: it can still be applied in this window. (A reservation
/// left by a proposal that was never recorded ages out.)
const COUNTS: &str = "(state IN ('pending', 'applied', 'partly_reverted', 'unknown') AND (at_ms >= ? OR (state IN ('pending', 'unknown') AND changeset IN (SELECT id FROM agent_proposals))))";

/// Whether a change in this state counts at all.
pub fn counts(state: &str) -> bool {
    matches!(state, "pending" | "applied" | "partly_reverted" | "unknown")
}

/// Whether a change in this state, with this time, counts in a window that starts at `since`.
pub fn counts_since(state: &str, at_ms: u64, since: u64) -> bool {
    counts(state) && (at_ms >= since || matches!(state, "pending" | "unknown"))
}

/// A changeset's usage follows its state (inside the caller's transaction). Its time is when
/// it was applied, so it counts for a whole window from then.
pub(crate) fn follow(c: &duckdb::Connection, changeset: &str, status: &str) -> Result<()> {
    for table in ["exposure_usage", "exposure_keys"] {
        if matches!(status, "applied" | "partly_reverted") {
            c.execute(
                &format!("UPDATE {table} SET at_ms = ? WHERE changeset = ? AND state NOT IN ('applied', 'partly_reverted')"),
                params![crate::auth::now_ms() as i64, changeset],
            )?;
        }
        c.execute(&format!("UPDATE {table} SET state = ? WHERE changeset = ?"), params![status, changeset])?;
    }
    Ok(())
}

/// After a partial revert: what the change still uses of each budget in `left` (its valuation
/// over the rows left as they are). A budget that is not in `left` keeps the whole usage.
pub fn keep_left(store: &Store, changeset: &str, left: &[alephgrid_core::ValuationResult]) -> Result<()> {
    store.txn(|c| {
        for v in left {
            let Some(amount) = v.amount.filter(|a| a.is_finite() && v.error.is_none()) else { continue };
            c.execute("UPDATE exposure_usage SET amount = ? WHERE changeset = ? AND budget_id = ?", params![amount, changeset, v.id])?;
            c.execute("UPDATE exposure_keys SET amount = 0 WHERE changeset = ? AND budget_id = ?", params![changeset, v.id])?;
            for k in &v.keys {
                c.execute("UPDATE exposure_keys SET amount = ? WHERE changeset = ? AND budget_id = ? AND key_value = ?", params![k.amount, changeset, v.id, k.key])?;
            }
        }
        Ok(())
    })
}

/// An amount as counted in `d`.
pub fn counted(d: Direction, amount: f64) -> f64 {
    match d {
        Direction::Increase => amount.max(0.0),
        Direction::Decrease => (-amount).max(0.0),
        Direction::Both => amount.abs(),
    }
}

fn counted_sql(d: Direction) -> &'static str {
    match d {
        Direction::Increase => "greatest(amount, 0)",
        Direction::Decrease => "greatest(-amount, 0)",
        Direction::Both => "abs(amount)",
    }
}

/// An amount as people read it, with its unit.
pub fn show(unit: &str, v: f64) -> String {
    let n = if v.abs() >= 1e6 { format!("{:.2}M", v / 1e6) } else if v.abs() >= 1e4 { format!("{:.1}k", v / 1e3) } else if v.fract() == 0.0 { format!("{v:.0}") } else { format!("{v:.2}") };
    match unit.trim() {
        "" => n,
        u if u.chars().count() == 1 && !u.chars().all(char::is_alphanumeric) && u != "%" => {
            if let Some(rest) = n.strip_prefix('-') { format!("-{u}{rest}") } else { format!("{u}{n}") }
        }
        "%" => format!("{n}%"),
        u => format!("{n} {u}"),
    }
}

// ------------------------------------------------------------------ control database

/// The owner key of the budgets a space set for a person. The space is part of it: its owners
/// answer for these budgets, and another space's owners neither see nor change them. (The
/// control database rewrites keys without a space when it opens, `auth/store.rs`.)
pub fn person_key(space: &str, user: &str) -> String {
    format!("person:{space}:{user}")
}

/// The person of an owner key, or `None` when it is a connection.
fn person_of(owner: &str) -> Option<String> {
    owner.strip_prefix("person:").and_then(|k| k.split_once(':')).map(|(_, user)| user.to_string())
}

/// Whose budgets a connection's changes count against: its own, and those its space set for the
/// person it acts for.
pub fn owners(conn: &crate::auth::store::AgentConnection) -> Vec<String> {
    let mut out = vec![conn.id.clone()];
    if let Some(u) = &conn.on_behalf_of {
        out.push(person_key(&conn.space_id, u));
    }
    out
}

/// The budgets of every owner, in order.
pub fn budgets_of(store: &Store, owners: &[String]) -> Result<Vec<ExposureBudget>> {
    let mut out = Vec::new();
    for o in owners {
        out.extend(budgets(store, o)?);
    }
    Ok(out)
}

/// [`reserve`] for every owner; a refusal by one gives back what the others reserved.
pub fn reserve_all(store: &Store, owners: &[String], workbook: &str, provisional: &str, effect: &Effect, numbers: bool) -> Result<Vec<ExposureLine>> {
    let mut out = Vec::new();
    for o in owners {
        match reserve(store, o, workbook, provisional, effect, numbers) {
            Ok(lines) => out.extend(lines.into_iter().map(|mut l| {
                l.person = person_of(o);
                l
            })),
            Err(e) => {
                release(store, provisional);
                return Err(e);
            }
        }
    }
    Ok(out)
}

/// [`lines`] for every owner.
pub fn lines_all(store: &Store, owners: &[String], workbook: &str, effect: &Effect, changeset: &str) -> Result<Vec<ExposureLine>> {
    let mut out = Vec::new();
    for o in owners {
        out.extend(lines(store, o, workbook, effect, changeset)?.into_iter().map(|mut l| {
            l.person = person_of(o);
            l
        }));
    }
    Ok(out)
}

/// The owners of a changeset's proposer (`agent:<id>`), read from the control database.
pub fn owners_of_proposer(store: &Store, proposer: &str) -> Result<Vec<String>> {
    let Some(cid) = proposer.strip_prefix("agent:") else { return Ok(vec![]) };
    Ok(match store.agent(cid)? {
        Some((c, _)) => owners(&c),
        None => vec![cid.to_string()],
    })
}

/// The budgets of a connection, in order.
pub fn budgets(store: &Store, connection: &str) -> Result<Vec<ExposureBudget>> {
    store.txn(|c| {
        let mut s = c.prepare("SELECT budget FROM exposure_budgets WHERE connection_id = ? ORDER BY position")?;
        let rows: Vec<String> = s.query_map(params![connection], |r| r.get(0))?.collect::<duckdb::Result<_>>()?;
        rows.iter().map(|b| Ok(serde_json::from_str(b)?)).collect()
    })
}

/// Replace the budgets of a connection (already validated).
pub fn set_budgets(store: &Store, space: &str, connection: &str, list: &[ExposureBudget], by: &str) -> Result<()> {
    let now = crate::auth::now_ms() as i64;
    store.txn(|c| {
        c.execute("DELETE FROM exposure_budgets WHERE connection_id = ?", params![connection])?;
        for (i, b) in list.iter().enumerate() {
            c.execute(
                "INSERT INTO exposure_budgets (space_id, connection_id, position, id, budget, updated_by, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
                params![space, connection, i as i64, b.id, serde_json::to_string(b)?, by, now],
            )?;
        }
        Ok(())
    })
}

/// The valuations a preview of a change to `workbook` runs for these budgets.
pub fn valuations(list: &[ExposureBudget], workbook: &str) -> Vec<Valuation> {
    list.iter().filter(|b| b.workbook == workbook).filter_map(ExposureBudget::valuation).collect()
}

/// This change's signed amount for `b` (per key: every key), or why there is none.
fn amounts(b: &ExposureBudget, effect: &Effect) -> std::result::Result<(f64, Vec<KeyAmount>), String> {
    match b.kind {
        ExposureKind::Figure => {
            let f = effect.figures.iter().find(|f| f.figure == b.figure).ok_or_else(|| "its key figure is not pinned in this workbook any more".to_string())?;
            match (f.delta(), &f.error) {
                (Some(d), _) if d.is_finite() => Ok((d, Vec::new())),
                (Some(_), _) => Err(format!("the move of the key figure {:?} is not a finite number", f.name)),
                (None, Some(e)) => Err(format!("the key figure {:?} could not be computed ({e})", f.name)),
                (None, None) => Err(format!("the key figure {:?} could not be computed", f.name)),
            }
        }
        ExposureKind::Total | ExposureKind::PerKey => {
            let v = effect.valuations.iter().find(|v| v.id == b.id).ok_or_else(|| "it was not valued (propose the change again)".to_string())?;
            if let Some(e) = &v.error {
                return Err(format!("its valuation could not be computed ({e})"));
            }
            if v.keys_total > alephgrid_core::MAX_VALUATION_KEYS as u64 {
                return Err(format!("it changes more keys than a budget follows ({})", alephgrid_core::MAX_VALUATION_KEYS));
            }
            // A stored value that is not a number reads back as none.
            let amount = v.amount.filter(|a| a.is_finite() && v.keys.iter().all(|k| k.amount.is_finite()));
            Ok((amount.ok_or_else(|| "its value is not a finite number".to_string())?, v.keys.clone()))
        }
    }
}

/// Whether `used` goes past `limit`. A sum that is not a number does.
fn past(used: f64, limit: f64) -> bool {
    !used.is_finite() || used > limit
}

/// What a change does to each budget of `workbook`, against the connection's other pending
/// and applied changes in each window (`exclude`: the change itself, when recorded).
fn lines_in(c: &duckdb::Connection, connection: &str, workbook: &str, list: &[ExposureBudget], effect: &Effect, exclude: &str) -> Result<Vec<ExposureLine>> {
    let now = crate::auth::now_ms();
    let mut out = Vec::new();
    for b in list.iter().filter(|b| b.workbook == workbook) {
        let base = ExposureLine {
            budget: b.id.clone(), name: b.name.clone(), unit: b.unit.clone(), kind: b.kind, direction: b.direction, action: b.action, limit: b.limit, window_days: b.window_days,
            amount: None, used_before: 0.0, used_after: 0.0, over: false, key: None, error: None, person: None,
        };
        let since = b.window_start(now) as i64;
        let (amount, keys) = match amounts(b, effect) {
            Ok(a) => a,
            Err(e) => {
                // Fail closed: a change whose value is unknown cannot pass a budget.
                out.push(ExposureLine { over: true, error: Some(e), ..base });
                continue;
            }
        };
        if b.kind == ExposureKind::PerKey {
            if keys.is_empty() {
                out.push(base);
                continue;
            }
            let list = keys.iter().map(|k| alephgrid_core::sql::lit(&k.key)).collect::<Vec<_>>().join(", ");
            let mut s = c.prepare(&format!(
                "SELECT key_value, coalesce(sum({}), 0) FROM exposure_keys WHERE budget_id = ? AND connection_id = ? AND {COUNTS} AND changeset <> ? AND key_value IN ({list}) GROUP BY key_value",
                counted_sql(b.direction)
            ))?;
            let before: BTreeMap<String, f64> = s.query_map(params![b.id, connection, since, exclude], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)))?.collect::<duckdb::Result<_>>()?;
            // The key closest to (or furthest past) the limit.
            let worst = keys
                .iter()
                .map(|k| {
                    let was = before.get(&k.key).copied().unwrap_or(0.0);
                    (k, was, was + counted(b.direction, k.amount))
                })
                .max_by(|a, b| a.2.total_cmp(&b.2));
            if let Some((k, was, after)) = worst {
                out.push(ExposureLine { amount: Some(counted(b.direction, k.amount)), used_before: was, used_after: after, over: past(after, b.limit), key: Some(k.key.clone()), ..base });
            }
            continue;
        }
        let used: f64 = c.query_row(
            &format!("SELECT coalesce(sum({}), 0) FROM exposure_usage WHERE budget_id = ? AND connection_id = ? AND {COUNTS} AND changeset <> ?", counted_sql(b.direction)),
            params![b.id, connection, since, exclude],
            |r| r.get(0),
        )?;
        let this = counted(b.direction, amount);
        out.push(ExposureLine { amount: Some(this), used_before: used, used_after: used + this, over: past(used + this, b.limit), ..base });
    }
    Ok(out)
}

/// What a recorded change does to the connection's budgets now (the review page, approval).
pub fn lines(store: &Store, connection: &str, workbook: &str, effect: &Effect, changeset: &str) -> Result<Vec<ExposureLine>> {
    let list = budgets(store, connection)?;
    if !list.iter().any(|b| b.workbook == workbook) {
        return Ok(Vec::new());
    }
    store.txn(|c| lines_in(c, connection, workbook, &list, effect, changeset))
}

/// A plain sentence for a line past its budget.
pub fn over_sentence(l: &ExposureLine, numbers: bool) -> String {
    let window = if l.window_days == 1 { "a day".to_string() } else if l.window_days == 7 { "a week".to_string() } else { format!("{} days", l.window_days) };
    if let Some(e) = &l.error {
        return format!("the exposure budget {:?} cannot be checked: {e}", l.name);
    }
    if !numbers {
        // The key is a value of a column, too.
        return format!("this change goes past the exposure budget {:?} of this connection", l.name);
    }
    let key = l.key.as_ref().map(|k| format!(" for {k:?}")).unwrap_or_default();
    format!(
        "this change uses {}{key} of the exposure budget {:?} ({} per {window}): {} is used already, {} with it",
        show(&l.unit, l.amount.unwrap_or(0.0)),
        l.name,
        show(&l.unit, l.limit),
        show(&l.unit, l.used_before),
        show(&l.unit, l.used_after)
    )
}

/// Check a proposal against its connection's budgets and reserve its usage under `provisional`
/// (one transaction that locks the budgets' rows first). `Err` refuses it: a budget whose
/// action is `refuse` would go past its limit. `numbers`: the refusal may name amounts (the
/// agent reads it; amounts are left out when columns are masked for it).
pub fn reserve(store: &Store, connection: &str, workbook: &str, provisional: &str, effect: &Effect, numbers: bool) -> Result<Vec<ExposureLine>> {
    let list = budgets(store, connection)?;
    if !list.iter().any(|b| b.workbook == workbook) {
        return Ok(Vec::new());
    }
    let now = crate::auth::now_ms() as i64;
    store.txn_retry(|c| {
        // The budgets' rows, locked until commit: concurrent reservations queue here.
        for b in list.iter().filter(|b| b.workbook == workbook) {
            c.execute("UPDATE exposure_budgets SET updated_at = updated_at WHERE connection_id = ? AND id = ?", params![connection, b.id])?;
        }
        let lines = lines_in(c, connection, workbook, &list, effect, provisional)?;
        if let Some(l) = lines.iter().find(|l| l.over && l.action == ExposureAction::Refuse) {
            bail!(crate::auth::conflict(format!("{}; nothing was recorded. Make the change smaller, wait for the window to move on, or ask a space owner to change the budget", over_sentence(l, numbers))));
        }
        for b in list.iter().filter(|b| b.workbook == workbook) {
            let Ok((amount, keys)) = amounts(b, effect) else { continue };
            let row_amount = if b.kind == ExposureKind::PerKey { keys.first().map(|k| k.amount).unwrap_or(0.0) } else { amount };
            c.execute(
                "INSERT INTO exposure_usage (budget_id, connection_id, workbook, changeset, amount, at_ms, state) VALUES (?, ?, ?, ?, ?, ?, 'pending')",
                params![b.id, connection, workbook, provisional, row_amount, now],
            )?;
            for k in &keys {
                c.execute(
                    "INSERT INTO exposure_keys (budget_id, connection_id, changeset, key_value, amount, at_ms, state) VALUES (?, ?, ?, ?, ?, ?, 'pending')",
                    params![b.id, connection, provisional, k.key, k.amount, now],
                )?;
            }
        }
        Ok(lines)
    })
}

/// The reservation made under `provisional` belongs to `changeset` now. When the changeset was
/// recorded before (a retry with the same operation id), its own usage stays and the
/// provisional one goes.
pub fn bind(store: &Store, provisional: &str, changeset: &str) -> Result<()> {
    store.txn(|c| {
        let had: i64 = c.query_row("SELECT count(*) FROM exposure_usage WHERE changeset = ?", params![changeset], |r| r.get(0))?;
        if had > 0 {
            c.execute("DELETE FROM exposure_usage WHERE changeset = ?", params![provisional])?;
            c.execute("DELETE FROM exposure_keys WHERE changeset = ?", params![provisional])?;
        } else {
            c.execute("UPDATE exposure_usage SET changeset = ? WHERE changeset = ?", params![changeset, provisional])?;
            c.execute("UPDATE exposure_keys SET changeset = ? WHERE changeset = ?", params![changeset, provisional])?;
        }
        Ok(())
    })
}

/// Drop a reservation whose proposal was not recorded.
pub fn release(store: &Store, provisional: &str) {
    let _ = store.txn(|c| {
        c.execute("DELETE FROM exposure_usage WHERE changeset = ?", params![provisional])?;
        c.execute("DELETE FROM exposure_keys WHERE changeset = ?", params![provisional])?;
        Ok(())
    });
}

/// What the connection used of each budget now.
pub fn usage(store: &Store, connection: &str) -> Result<Vec<BudgetUsage>> {
    let list = budgets(store, connection)?;
    let now = crate::auth::now_ms();
    store.txn(|c| {
        let mut out = Vec::new();
        for b in list {
            let since = b.window_start(now) as i64;
            let counted = counted_sql(b.direction);
            let changesets: i64 = c.query_row(
                &format!("SELECT count(DISTINCT changeset) FROM exposure_usage WHERE budget_id = ? AND connection_id = ? AND {COUNTS}"),
                params![b.id, connection, since],
                |r| r.get(0),
            )?;
            if b.kind == ExposureKind::PerKey {
                let mut s = c.prepare(&format!(
                    "SELECT key_value, sum({counted}) AS u FROM exposure_keys WHERE budget_id = ? AND connection_id = ? AND {COUNTS} GROUP BY key_value ORDER BY u DESC LIMIT 5"
                ))?;
                let keys: Vec<KeyAmount> = s.query_map(params![b.id, connection, since], |r| Ok(KeyAmount { key: r.get(0)?, amount: r.get(1)? }))?.collect::<duckdb::Result<_>>()?;
                let used = keys.first().map(|k| k.amount).unwrap_or(0.0);
                out.push(BudgetUsage { budget: b, used, changesets: changesets.max(0) as u64, keys });
            } else {
                let used: f64 = c.query_row(
                    &format!("SELECT coalesce(sum({counted}), 0) FROM exposure_usage WHERE budget_id = ? AND connection_id = ? AND {COUNTS}"),
                    params![b.id, connection, since],
                    |r| r.get(0),
                )?;
                out.push(BudgetUsage { budget: b, used, changesets: changesets.max(0) as u64, keys: Vec::new() });
            }
        }
        Ok(out)
    })
}

/// Check budgets before saving: names, kinds, limits and windows, each expression against its
/// workbook (`check`: the workbook's reader check of a valuation or figure). Gives new budgets
/// an id.
pub fn validate(list: &mut [ExposureBudget], mut check: impl FnMut(&ExposureBudget) -> Result<()>) -> Result<()> {
    if list.len() > MAX_BUDGETS {
        bail!(crate::auth::bad_request(format!("a connection keeps at most {MAX_BUDGETS} exposure budgets")));
    }
    let mut ids = std::collections::BTreeSet::new();
    for (i, b) in list.iter_mut().enumerate() {
        let n = i + 1;
        b.name = b.name.trim().to_string();
        if b.name.is_empty() || b.name.chars().count() > 100 {
            bail!(crate::auth::bad_request(format!("budget {n}: give it a name of 1 to 100 characters")));
        }
        if !(b.limit.is_finite() && b.limit > 0.0) {
            bail!(crate::auth::bad_request(format!("budget {n}: its limit is a number above 0")));
        }
        if !(1..=366).contains(&b.window_days) {
            bail!(crate::auth::bad_request(format!("budget {n}: its window is 1 to 366 days")));
        }
        if b.unit.chars().count() > 20 {
            bail!(crate::auth::bad_request(format!("budget {n}: keep the unit under 20 characters")));
        }
        b.expr = b.expr.trim().to_string();
        b.table = b.table.trim().to_string();
        b.key = b.key.as_ref().map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
        match b.kind {
            ExposureKind::Total | ExposureKind::PerKey => {
                if b.table.is_empty() || b.expr.is_empty() {
                    bail!(crate::auth::bad_request(format!("budget {n}: name the table and write the expression that values its changes")));
                }
                if b.kind == ExposureKind::PerKey && b.key.is_none() {
                    bail!(crate::auth::bad_request(format!("budget {n}: a per-key budget names its key column")));
                }
                if b.kind == ExposureKind::Total {
                    b.key = None;
                }
                b.figure.clear();
            }
            ExposureKind::Figure => {
                if b.figure.trim().is_empty() {
                    bail!(crate::auth::bad_request(format!("budget {n}: choose the key figure")));
                }
                b.table.clear();
                b.expr.clear();
                b.key = None;
            }
        }
        if b.id.is_empty() || !b.id.bytes().all(|c| c.is_ascii_alphanumeric()) || b.id.len() > 32 {
            b.id = crate::auth::random_id().chars().filter(|c| c.is_ascii_alphanumeric()).take(12).collect();
        }
        if !ids.insert(b.id.clone()) {
            bail!(crate::auth::bad_request(format!("budget {n}: two budgets have the id {}", b.id)));
        }
        check(b).map_err(|e| anyhow!(crate::auth::bad_request(format!("budget {n} ({:?}): {e:#}", b.name))))?;
    }
    Ok(())
}

/// Lines as an agent reads them: amounts left out when columns are masked for it.
pub fn for_agent(lines: &[ExposureLine], numbers: bool) -> Value {
    json!(lines
        .iter()
        .map(|l| {
            let mut v = json!(l);
            if !numbers {
                if let Some(o) = v.as_object_mut() {
                    for k in ["amount", "used_before", "used_after", "key"] {
                        o.remove(k);
                    }
                    o.insert("hidden".into(), json!("amounts are hidden: this workbook has columns or cells masked for this connection"));
                }
            }
            v
        })
        .collect::<Vec<_>>())
}

/// Usage, budget by budget, of every budget in a space (evidence packs): each budget with what
/// its owner used in its window now, and the changesets of `changesets` that counted.
pub fn space_usage(store: &Store, space: &str) -> Result<Value> {
    let owners: Vec<String> = store.txn(|c| {
        let mut s = c.prepare("SELECT DISTINCT connection_id FROM exposure_budgets WHERE space_id = ? ORDER BY connection_id")?;
        let rows = s.query_map(params![space], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })?;
    let mut out = Vec::new();
    for o in owners {
        let rows: Vec<Value> = store.txn(|c| {
            let mut s = c.prepare("SELECT budget_id, workbook, changeset, amount, at_ms, state FROM exposure_usage WHERE connection_id = ? ORDER BY at_ms LIMIT 100000")?;
            let rows = s.query_map(params![o], |r| {
                Ok(json!({ "budget": r.get::<_, String>(0)?, "workbook": r.get::<_, String>(1)?, "changeset": r.get::<_, String>(2)?, "amount": r.get::<_, f64>(3)?, "at_ms": r.get::<_, i64>(4)?, "state": r.get::<_, String>(5)? }))
            })?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        })?;
        let owner = person_of(&o).map(|user| format!("person:{user}")).unwrap_or_else(|| o.clone());
        out.push(json!({ "owner": owner, "budgets": usage(store, &o)?, "usage": rows }));
    }
    Ok(json!(out))
}

// ------------------------------------------------------------------ HTTP (people)

pub mod routes {
    use axum::extract::{Path, State};
    use axum::{Extension, Json};
    use serde::Deserialize;
    use serde_json::{json, Value};

    use alephgrid_core::figures::FIGURE_TIME;

    use super::ExposureBudget;
    use crate::auth::{Cap, Principal};
    use crate::http::ApiResult;
    use crate::state::{ReadFor, Shared};

    /// Check budgets against their workbooks: each must be in `space`.
    fn check_in(state: &Shared, space: &str, budget: &ExposureBudget) -> anyhow::Result<()> {
        let ws = state.workbook_space(&budget.workbook).map_err(|_| crate::auth::not_found(format!("workbook {} not found", budget.workbook)))?;
        if ws != space {
            anyhow::bail!(crate::auth::not_found(format!("workbook {} not found", budget.workbook)));
        }
        let lease = state.get(&budget.workbook)?;
        // The expression is tried on no rows, for FIGURE_TIME at most.
        lease.read_blocking(ReadFor::person(state).and(FIGURE_TIME), |r| match budget.valuation() {
            Some(v) => r.check_valuation(&v),
            None => {
                if r.key_figures()?.iter().any(|f| f.id == budget.figure) {
                    Ok(())
                } else {
                    anyhow::bail!("there is no key figure {} in this workbook", budget.figure)
                }
            }
        })
    }

    /// `GET /api/spaces/{id}/people/{user}/exposure`: the budgets of a person agents act for,
    /// and what all their agents used of each (people who manage the space).
    pub async fn person_get(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, user)): Path<(String, String)>) -> ApiResult<Json<Value>> {
        Ok(Json(
            crate::http::blocking(move || {
                state.auth.require_space(&p, &id, Cap::ManageSpace)?;
                let key = super::person_key(&id, &user);
                Ok(json!({ "person": user, "budgets": super::usage(&state.auth.store, &key)? }))
            })
            .await?,
        ))
    }

    /// `PUT /api/spaces/{id}/people/{user}/exposure {budgets}`: replace a person's budgets
    /// (owners, people only, recent sign-in; a `decision` receipt). Every change of every agent
    /// acting for them counts.
    pub async fn person_put(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, user)): Path<(String, String)>, Json(b): Json<BudgetsBody>) -> ApiResult<Json<Value>> {
        Ok(Json(
            crate::http::blocking(move || {
                let (space, _) = state.auth.require_space(&p, &id, Cap::ManageSpace)?;
                crate::ops::authorize_risk(&p, crate::ops::Risk::Write, crate::ops::Mode::Commit)?;
                if !p.is_person() {
                    anyhow::bail!(crate::auth::forbidden("change exposure budgets: only a signed-in person can"));
                }
                if state.auth.store.user(&user)?.is_none() {
                    anyhow::bail!(crate::auth::not_found("no such person"));
                }
                state.auth.require_recent_auth(&p, "change a person's exposure budgets")?;
                let mut list = b.budgets;
                // A total or per-key budget is a SQL expression someone wrote (SEC.10).
                if !state.config.allow_sql && list.iter().any(|b| b.valuation().is_some()) {
                    anyhow::bail!(crate::auth::bad_request("SQL is disabled on this server: a budget can follow a key figure, not an expression"));
                }
                super::validate(&mut list, |budget| check_in(&state, &id, budget))?;
                let key = super::person_key(&id, &user);
                super::set_budgets(&state.auth.store, &id, &key, &list, &p.actor())?;
                state.auth.audit(&p, "exposure_budgets_changed", Some(&space.org_id), Some(&id), None, json!({ "person": user, "budgets": list.len() }));
                let body = json!({ "action": "exposure_budgets_changed", "person": user, "space": id,
                    "budgets": list.iter().map(|b| json!({ "id": b.id, "name": b.name, "digest": b.digest(), "budget": b })).collect::<Vec<_>>() });
                let mut v = json!({ "person": user, "budgets": super::usage(&state.auth.store, &key)? });
                if let Some(r) = state.auth.receipt("decision", Some(&id), None, &p.actor(), body) {
                    v["receipt"] = json!({ "seq": r.seq, "hash": r.hash, "kid": r.kid });
                }
                Ok(v)
            })
            .await?,
        ))
    }

    #[derive(Deserialize)]
    pub struct BudgetsBody {
        budgets: Vec<ExposureBudget>,
    }

    /// `GET /api/agents/{id}/exposure`: the connection's budgets and what it used of each now
    /// (people who manage the space's members).
    pub async fn get(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
        Ok(Json(
            crate::http::blocking(move || {
                let c = crate::mcp::managed_connection(&state, &p, &id)?;
                Ok(json!({ "connection": c.id, "budgets": super::usage(&state.auth.store, &c.id)? }))
            })
            .await?,
        ))
    }

    /// `PUT /api/agents/{id}/exposure {budgets}`: replace the connection's budgets (people
    /// who manage the space's members, recent sign-in). Each expression is checked against its
    /// workbook; the change leaves a receipt with each budget's digest.
    pub async fn put(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<BudgetsBody>) -> ApiResult<Json<Value>> {
        Ok(Json(
            crate::http::blocking(move || {
                crate::ops::authorize_risk(&p, crate::ops::Risk::Write, crate::ops::Mode::Commit)?;
                if !p.is_person() {
                    anyhow::bail!(crate::auth::forbidden("change exposure budgets: only a signed-in person can"));
                }
                let c = crate::mcp::managed_connection(&state, &p, &id)?;
                if c.revoked_at.is_some() {
                    anyhow::bail!(crate::auth::Denied::Conflict("this connection is revoked".into()));
                }
                state.auth.require_recent_auth(&p, "change an agent connection's exposure budgets")?;
                let mut list = b.budgets;
                // A total or per-key budget is a SQL expression someone wrote (SEC.10).
                if !state.config.allow_sql && list.iter().any(|b| b.valuation().is_some()) {
                    anyhow::bail!(crate::auth::bad_request("SQL is disabled on this server: a budget can follow a key figure, not an expression"));
                }
                // The workbook must be in the connection's space; anything else is "not found".
                super::validate(&mut list, |budget| check_in(&state, &c.space_id, budget))?;
                let before = super::budgets(&state.auth.store, &c.id)?;
                super::set_budgets(&state.auth.store, &c.space_id, &c.id, &list, &p.actor())?;
                let org = state.auth.store.space(&c.space_id)?.map(|s| s.org_id);
                state.auth.audit(&p, "exposure_budgets_changed", org.as_deref(), Some(&c.space_id), None, json!({ "connection": c.id, "budgets": list.len(), "before": before.len() }));
                let body = json!({ "action": "exposure_budgets_changed", "connection": c.id, "space": c.space_id,
                    "budgets": list.iter().map(|b| json!({ "id": b.id, "name": b.name, "digest": b.digest(), "budget": b })).collect::<Vec<_>>() });
                let mut v = json!({ "connection": c.id, "budgets": super::usage(&state.auth.store, &c.id)? });
                if let Some(r) = state.auth.receipt("decision", Some(&c.space_id), None, &p.actor(), body) {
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
    fn amounts_count_in_the_budget_direction() {
        assert_eq!(counted(Direction::Increase, 5.0), 5.0);
        assert_eq!(counted(Direction::Increase, -5.0), 0.0);
        assert_eq!(counted(Direction::Decrease, -5.0), 5.0);
        assert_eq!(counted(Direction::Both, -5.0), 5.0);
    }

    #[test]
    fn amounts_read_plainly() {
        assert_eq!(show("$", 1_240_000.0), "$1.24M");
        assert_eq!(show("$", -41_000.0), "-$41.0k");
        assert_eq!(show("units", 12.0), "12 units");
        assert_eq!(show("%", 8.0), "8%");
    }

    #[test]
    fn budgets_are_checked_before_saving() {
        let b = |kind, expr: &str, key: Option<&str>| ExposureBudget {
            id: String::new(), name: "Weekly inventory".into(), workbook: "w".into(), kind, table: "stock".into(), expr: expr.into(), key: key.map(str::to_string),
            figure: String::new(), direction: Direction::Increase, limit: 250_000.0, window_days: 7, action: ExposureAction::Refuse, unit: "$".into(),
        };
        let mut ok = vec![b(ExposureKind::Total, "sum(new.qty)", None)];
        validate(&mut ok, |_| Ok(())).unwrap();
        assert!(!ok[0].id.is_empty());
        let mut no_key = vec![b(ExposureKind::PerKey, "new.price / old.price - 1", None)];
        assert!(validate(&mut no_key, |_| Ok(())).is_err());
        let mut bad_limit = vec![ExposureBudget { limit: 0.0, ..b(ExposureKind::Total, "sum(new.qty)", None) }];
        assert!(validate(&mut bad_limit, |_| Ok(())).is_err());
    }
}
