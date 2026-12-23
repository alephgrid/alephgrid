//! Read budgets and the read audit of agent connections (docs/GOVERNED_SCALE_PLAN.md, C2).
//!
//! Each connection may read a number of rows and bytes per day (UTC): the server's defaults
//! (`--agent-read-rows-per-day`, `--agent-read-bytes-per-day`) or its own, set by a space
//! owner. 0 means no limit. The day's counters live in the control database
//! (`agent_read_usage`), so with a shared control database one budget holds across a cluster.
//!
//! * Before a read ([`check`]): a connection that used up its budget is refused, with a plain
//!   message that says when reads start again.
//! * After a read ([`charge`]): what it returned is counted, and an `agent_read` audit entry
//!   names the connection, workbook, tables, columns, rows and bytes (never values). The read
//!   that uses the budget up is still answered. The first such read of the day sends one alert:
//!   an `agent_read_budget_exhausted` audit entry, and an event to the notify webhook when one
//!   is set.

use anyhow::Result;
use serde_json::json;

use crate::auth::store::{AgentConnection, AgentReadUsage};
use crate::auth::Principal;
use crate::state::Shared;

/// One day, in milliseconds.
pub const DAY_MS: u64 = 86_400_000;

/// Today, as days since the epoch (UTC).
pub fn today() -> u64 {
    crate::auth::now_ms() / DAY_MS
}

/// The connection's daily budget: (rows, bytes); 0 means no limit.
pub fn budget(state: &Shared, conn: &AgentConnection) -> (u64, u64) {
    (conn.read_rows_per_day.unwrap_or(state.config.agent_read_rows_per_day), conn.read_bytes_per_day.unwrap_or(state.config.agent_read_bytes_per_day))
}

fn used_up(used: u64, budget: u64) -> bool {
    budget > 0 && used >= budget
}

/// What the connection read today against its budget.
pub fn usage(state: &Shared, conn: &AgentConnection) -> Result<AgentReadUsage> {
    let day = today();
    let (rows, bytes, reads, alerted_at) = state.auth.store.read_usage(&conn.id, day)?;
    let (rows_budget, bytes_budget) = budget(state, conn);
    Ok(AgentReadUsage { day_start_ms: day * DAY_MS, rows, bytes, reads, rows_budget, bytes_budget, exhausted: used_up(rows, rows_budget) || used_up(bytes, bytes_budget), alerted_at })
}

/// Bytes as people read them (1.5 MB).
pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1000.0 && i + 1 < UNITS.len() {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 { format!("{n} bytes") } else { format!("{v:.1} {}", UNITS[i]) }
}

/// Refuse a read when today's budget is used up.
pub fn check(state: &Shared, conn: &AgentConnection) -> Result<()> {
    let (rows_budget, bytes_budget) = budget(state, conn);
    if rows_budget == 0 && bytes_budget == 0 {
        return Ok(());
    }
    let (rows, bytes, _, _) = state.auth.store.read_usage(&conn.id, today())?;
    if used_up(rows, rows_budget) || used_up(bytes, bytes_budget) {
        let limit = |used: u64, budget: u64, what: &str| if budget == 0 { format!("{used} {what}, no limit") } else { format!("{used} of {budget} {what}") };
        anyhow::bail!(crate::auth::Denied::Refused(format!(
            "this agent connection has used its read budget for today ({}; {} of {}). Reads start again at 00:00 UTC, or a space owner can raise the budget under Agent connections",
            limit(rows, rows_budget, "rows"),
            human_bytes(bytes),
            if bytes_budget == 0 { "no limit".to_string() } else { human_bytes(bytes_budget) }
        )));
    }
    Ok(())
}

/// What one agent read returned.
pub struct Read<'a> {
    pub tool: &'a str,
    pub workbook: Option<&'a str>,
    pub tables: Vec<String>,
    /// Columns returned (names only).
    pub columns: Vec<String>,
    /// Columns that were masked (`table.column`).
    pub masked: Vec<String>,
    pub rows: u64,
    pub bytes: u64,
}

/// Count a read against the connection's budget and audit it (call on a blocking thread).
pub fn charge(state: &Shared, conn: &AgentConnection, principal: &Principal, read: Read) {
    let day = today();
    let totals = state.auth.store.add_read_usage(&conn.id, day, read.rows, read.bytes);
    let org = state.auth.store.space(&conn.space_id).ok().flatten().map(|s| s.org_id);
    let (rows_budget, bytes_budget) = budget(state, conn);
    let (day_rows, day_bytes) = match &totals {
        Ok((r, b, _)) => (Some(*r), Some(*b)),
        Err(e) => {
            tracing::error!("counting a read of agent connection {}: {e:#}", conn.id);
            (None, None)
        }
    };
    state.auth.audit(
        principal,
        "agent_read",
        org.as_deref(),
        Some(&conn.space_id),
        read.workbook,
        json!({ "connection": conn.id, "on_behalf_of": conn.on_behalf_of, "tool": read.tool, "tables": read.tables, "columns": read.columns, "masked": read.masked,
            "rows": read.rows, "bytes": read.bytes, "day_rows": day_rows, "day_bytes": day_bytes, "rows_budget": rows_budget, "bytes_budget": bytes_budget }),
    );
    let (Some(rows), Some(bytes)) = (day_rows, day_bytes) else { return };
    if !(used_up(rows, rows_budget) || used_up(bytes, bytes_budget)) {
        return;
    }
    // One alert per connection and day, whichever node counts the read that used it up.
    if !state.auth.store.claim_read_alert(&conn.id, day).unwrap_or(false) {
        return;
    }
    let detail = json!({ "connection": conn.id, "name": conn.name, "on_behalf_of": conn.on_behalf_of, "day_start_ms": day * DAY_MS,
        "rows": rows, "bytes": bytes, "rows_budget": rows_budget, "bytes_budget": bytes_budget });
    state.auth.audit(principal, "agent_read_budget_exhausted", org.as_deref(), Some(&conn.space_id), read.workbook, detail.clone());
    super::plane::agent_event(state, "agent.read_budget_exhausted", &conn.space_id, &conn.id, detail);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budgets_of_zero_never_run_out() {
        assert!(!used_up(10_000_000, 0));
        assert!(used_up(100, 100));
        assert!(!used_up(99, 100));
    }

    #[test]
    fn bytes_read_plainly() {
        assert_eq!(human_bytes(512), "512 bytes");
        assert_eq!(human_bytes(1_500_000), "1.5 MB");
        assert_eq!(human_bytes(1_000_000_000), "1.0 GB");
    }
}
