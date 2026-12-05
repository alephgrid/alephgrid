//! Runs and taint (docs/AGENT_ACCOUNTABILITY.md §4.5, §6.3, backlog E3.8).
//!
//! A **run** groups one agent task: an explicit `run` label on tool calls, or else the
//! connection plus an idle window of [`IDLE_MS`]. A run becomes **tainted** when it reads
//! content that may carry instructions to an agent: free-text values from workbook data. In
//! this version taint only informs people: changesets proposed in a tainted run carry its
//! reasons, shown as a banner in review. It never blocks; it would become enforcing only if
//! auto-approval rules are added.
//!
//! Runs live in memory (they do not rely on MCP session state, so they work with stateless
//! transports); a restart starts new runs.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// A run without a label ends after this long without a tool call.
pub const IDLE_MS: u64 = 30 * 60 * 1000;

struct Run {
    id: String,
    last: u64,
    taint: Vec<String>,
}

fn runs() -> &'static Mutex<HashMap<String, Run>> {
    static R: OnceLock<Mutex<HashMap<String, Run>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The current run of a connection (started or extended by this call), with an optional label
/// from the client.
pub fn touch(connection: &str, label: Option<&str>) -> String {
    let now = crate::auth::now_ms();
    let mut r = runs().lock().unwrap();
    let key = connection.to_string();
    let fresh = match (r.get(&key), label) {
        (Some(run), Some(l)) => run.id != l,
        (Some(run), None) => now.saturating_sub(run.last) > IDLE_MS,
        (None, _) => true,
    };
    if fresh {
        let id = label.map(str::to_string).unwrap_or_else(crate::auth::random_id);
        r.insert(key.clone(), Run { id, last: now, taint: Vec::new() });
    }
    let run = r.get_mut(&key).expect("just inserted");
    run.last = now;
    run.id.clone()
}

/// Mark the connection's current run tainted, with a reason a reviewer reads.
pub fn mark(connection: &str, reason: String) {
    let mut r = runs().lock().unwrap();
    if let Some(run) = r.get_mut(connection) {
        if !run.taint.contains(&reason) && run.taint.len() < 20 {
            run.taint.push(reason);
        }
    }
}

/// The taint reasons of the connection's current run.
pub fn taint_of(connection: &str) -> Vec<String> {
    runs().lock().unwrap().get(connection).map(|r| r.taint.clone()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_group_calls_and_carry_taint() {
        let a = touch("conn-test-1", None);
        assert_eq!(touch("conn-test-1", None), a, "same run within the idle window");
        mark("conn-test-1", "read free text from w".into());
        assert_eq!(taint_of("conn-test-1"), vec!["read free text from w".to_string()]);
        let b = touch("conn-test-1", Some("task-2"));
        assert_ne!(a, b, "a new label starts a new run");
        assert!(taint_of("conn-test-1").is_empty());
    }
}
