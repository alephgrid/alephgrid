//! Runs and taint (docs/AGENT_ACCOUNTABILITY.md §4.5, §6.3, backlog E3.8).
//!
//! A **run** groups one agent task: an explicit `run` label on tool calls, or else the
//! connection plus an idle window of [`IDLE_MS`]. A run becomes **tainted** when it reads
//! content that may carry instructions to an agent: free-text values from workbook data.
//! Changesets proposed in a tainted run carry its reasons, shown as a banner in review, and an
//! automatic approval rule never applies to them.
//!
//! Runs live in the control database (`agent_runs`, one row per connection), so a run is the
//! same on every node of a cluster: an agent whose calls a load balancer spreads over nodes
//! keeps one run id, one taint and one read proof. They do not rely on MCP session state, so
//! they work with stateless transports, and they survive a restart. If the control database
//! cannot be reached, a node falls back to a run of its own in memory (logged), so reads are
//! never refused for it.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use anyhow::Result;
use duckdb::{params, OptionalExt};

use crate::auth::Store;

/// A run without a label ends after this long without a tool call.
pub const IDLE_MS: u64 = 30 * 60 * 1000;
/// Taint reasons one run keeps.
const MAX_TAINT: usize = 20;

struct Run {
    id: String,
    last: u64,
    taint: Vec<String>,
}

/// Runs of this node when the control database could not be reached.
fn local() -> &'static Mutex<HashMap<String, Run>> {
    static R: OnceLock<Mutex<HashMap<String, Run>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Whether a run with this id, last touched at `last`, goes on with this call.
fn goes_on(id: &str, last: u64, now: u64, label: Option<&str>) -> bool {
    match label {
        Some(l) => id == l,
        None => now.saturating_sub(last) <= IDLE_MS,
    }
}

fn touch_db(store: &Store, connection: &str, label: Option<&str>, now: u64) -> Result<String> {
    store.txn_retry(|c| {
        let found: Option<(String, i64)> = c.query_row("SELECT run_id, last_ms FROM agent_runs WHERE connection_id = ?", params![connection], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        match found {
            Some((id, last)) if goes_on(&id, last.max(0) as u64, now, label) => {
                c.execute("UPDATE agent_runs SET last_ms = ? WHERE connection_id = ?", params![now as i64, connection])?;
                Ok(id)
            }
            Some(_) => {
                let id = label.map(str::to_string).unwrap_or_else(crate::auth::random_id);
                c.execute("UPDATE agent_runs SET run_id = ?, last_ms = ?, started_ms = ?, taint = '[]' WHERE connection_id = ?", params![id, now as i64, now as i64, connection])?;
                Ok(id)
            }
            None => {
                let id = label.map(str::to_string).unwrap_or_else(crate::auth::random_id);
                c.execute("INSERT INTO agent_runs (connection_id, run_id, last_ms, started_ms, taint) VALUES (?, ?, ?, ?, '[]')", params![connection, id, now as i64, now as i64])?;
                Ok(id)
            }
        }
    })
}

fn touch_local(connection: &str, label: Option<&str>, now: u64) -> String {
    let mut r = local().lock().unwrap();
    let fresh = match r.get(connection) {
        Some(run) => !goes_on(&run.id, run.last, now, label),
        None => true,
    };
    if fresh {
        let id = label.map(str::to_string).unwrap_or_else(crate::auth::random_id);
        r.insert(connection.to_string(), Run { id, last: now, taint: Vec::new() });
    }
    let run = r.get_mut(connection).expect("just inserted");
    run.last = now;
    run.id.clone()
}

/// The current run of a connection (started or extended by this call), with an optional label
/// from the client. Blocking (control database).
pub fn touch(store: &Store, connection: &str, label: Option<&str>) -> String {
    let label: Option<String> = label.map(|l| l.chars().take(64).collect());
    let now = crate::auth::now_ms();
    match touch_db(store, connection, label.as_deref(), now) {
        Ok(id) => id,
        Err(e) => {
            tracing::warn!("runs: the control database could not be reached ({e:#}); this node keeps the run of connection {connection} in memory");
            touch_local(connection, label.as_deref(), now)
        }
    }
}

/// The current run of a connection without extending it (None: no run, or it ended).
pub fn current(store: &Store, connection: &str) -> Option<String> {
    let now = crate::auth::now_ms();
    let found: Option<(String, i64)> = store
        .txn(|c| Ok(c.query_row("SELECT run_id, last_ms FROM agent_runs WHERE connection_id = ?", params![connection], |r| Ok((r.get(0)?, r.get(1)?))).optional()?))
        .ok()
        .flatten();
    match found {
        Some((id, last)) if now.saturating_sub(last.max(0) as u64) <= IDLE_MS => Some(id),
        _ => local().lock().unwrap().get(connection).filter(|r| now.saturating_sub(r.last) <= IDLE_MS).map(|r| r.id.clone()),
    }
}

/// Mark the connection's current run tainted, with a reason a reviewer reads. Blocking.
pub fn mark(store: &Store, connection: &str, reason: String) {
    let r = store.txn_retry(|c| {
        let found: Option<String> = c.query_row("SELECT taint FROM agent_runs WHERE connection_id = ?", params![connection], |r| r.get(0)).optional()?;
        let Some(json) = found else { return Ok(false) };
        let mut list: Vec<String> = serde_json::from_str(&json).unwrap_or_default();
        if !list.contains(&reason) && list.len() < MAX_TAINT {
            list.push(reason.clone());
            c.execute("UPDATE agent_runs SET taint = ? WHERE connection_id = ?", params![serde_json::to_string(&list)?, connection])?;
        }
        Ok(true)
    });
    if !matches!(r, Ok(true)) {
        let mut l = local().lock().unwrap();
        if let Some(run) = l.get_mut(connection) {
            if !run.taint.contains(&reason) && run.taint.len() < MAX_TAINT {
                run.taint.push(reason);
            }
        }
    }
}

/// The taint reasons of the connection's current run. Blocking.
pub fn taint_of(store: &Store, connection: &str) -> Vec<String> {
    let found: Option<String> = store.txn(|c| Ok(c.query_row("SELECT taint FROM agent_runs WHERE connection_id = ?", params![connection], |r| r.get(0)).optional()?)).ok().flatten();
    match found {
        Some(json) => serde_json::from_str(&json).unwrap_or_default(),
        None => local().lock().unwrap().get(connection).map(|r| r.taint.clone()).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_go_on_within_the_idle_window_or_under_the_same_label() {
        assert!(goes_on("a", 0, IDLE_MS, None));
        assert!(!goes_on("a", 0, IDLE_MS + 1, None));
        assert!(goes_on("task-1", 0, IDLE_MS * 10, Some("task-1")));
        assert!(!goes_on("task-1", 0, 1, Some("task-2")), "a new label starts a new run");
        let a = touch_local("conn-test-1", None, 1_000);
        assert_eq!(touch_local("conn-test-1", None, 2_000), a, "same run within the idle window");
        let b = touch_local("conn-test-1", Some("task-2"), 3_000);
        assert_ne!(a, b);
    }
}
