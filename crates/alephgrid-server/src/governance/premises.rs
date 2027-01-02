//! Premise pins on the server (docs/MCP.md): what an agent read becomes the
//! evidence of what it proposes, and a change whose evidence moved is not applied.
//!
//! * [`record`]: every pinned agent read (`run_query`, `run_saved_query`, `preview_table`,
//!   `read_sheet`, `read_range`, `run_analysis`; `fetch_result` pages a read already recorded)
//!   is stored in the control database (`agent_premises`) for the connection's run: the normalized
//!   request, the tables and their data revisions, the revision, the row count and a keyed
//!   digest of the masked result (HMAC under the server's key, so a digest of a small result
//!   cannot be guessed back to its values). Values are never stored, except the numbers of a
//!   one-row result the agent gave a tolerance for, sealed under the server's key.
//! * [`for_proposal`]: the run's premises for the workbook (the latest read of each request,
//!   at most [`MAX_PREMISES`]) attach to the changeset at proposal.
//! * [`evaluate`]: set-based re-check. A premise whose tables' data revisions did not move
//!   holds without reading a row; only the others, and reads of sheet cells alone, run again, through
//!   the same code as the tool, under the same masks, each stopped after [`PREMISE_TIME`], all of them after
//!   [`PREMISES_TIME`]. A premise that cannot be checked in time counts as moved.
//! * [`guard`]: at proposal (a premise that moved since the read refuses the proposal) and
//!   inside the write job that applies an approved change, before its transaction, so no other
//!   change can commit in between: a moved premise makes the changeset stale, with the
//!   evidence named.

use std::time::Instant;

use anyhow::Result;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::auth::store::AgentConnection;
use crate::state::Shared;
use alephgrid_core::premises::{with_time_limit, MAX_PREMISES, PREMISES_TIME, PREMISE_TIME};
use alephgrid_core::{Changeset, Label, Premise, PremiseCheck, PremiseTable};

/// Premises kept per connection and run (the oldest go first).
pub const MAX_PER_RUN: i64 = 200;
/// How long recorded premises are kept.
pub const KEEP_MS: u64 = 7 * 86_400_000;

/// Keyed digest of a result: order of rows ignored (a query without ORDER BY may return them
/// in another order), columns included, keyed with the server's key and the workbook.
pub fn digest(state: &Shared, workbook: &str, columns: &[Value], rows: &[Vec<Value>]) -> String {
    let mut hashes: Vec<[u8; 32]> = rows.iter().map(|r| Sha256::digest(serde_json::to_vec(r).unwrap_or_default()).into()).collect();
    hashes.sort_unstable();
    let mut h = Sha256::new();
    h.update(serde_json::to_vec(columns).unwrap_or_default());
    for x in &hashes {
        h.update(x);
    }
    let raw = alephgrid_auth::hex(&h.finalize());
    state.auth.store.hash(&format!("premise|{workbook}|{raw}"))
}

/// The numbers of a one-row result, when every value is one.
fn numbers(rows: &[Vec<Value>]) -> Option<Vec<f64>> {
    if rows.len() != 1 || rows[0].is_empty() {
        return None;
    }
    rows[0]
        .iter()
        .map(|v| match v {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        })
        .collect()
}

/// What a read is called for people.
fn what_of(request: &Value) -> String {
    match request["kind"].as_str() {
        Some("query") => alephgrid_core::premises::normalize_sql(request["sql"].as_str().unwrap_or("")),
        Some("table") => {
            let mut s = format!("table {}", request["table"].as_str().unwrap_or(""));
            if request["filters"].as_array().is_some_and(|f| !f.is_empty()) {
                s.push_str(&format!(" where {}", request["filters"]));
            }
            if request["sort"].as_array().is_some_and(|f| !f.is_empty()) {
                s.push_str(&format!(" sorted by {}", request["sort"]));
            }
            let (offset, limit) = (request["offset"].as_u64().unwrap_or(0), request["limit"].as_u64().unwrap_or(0));
            s.push_str(&format!(", rows {} to {}", offset + 1, offset + limit));
            s
        }
        Some("sheet" | "range") => format!("{}!{}", request["sheet"].as_str().unwrap_or(""), request["range"].as_str().unwrap_or("")),
        Some("analysis") => format!("analysis {}", request["analysis"].as_str().unwrap_or("")),
        _ => String::new(),
    }
}

/// What a stored premise read, for people. `read_range` once stored no description.
fn described(p: &Premise) -> String {
    if p.what.is_empty() { what_of(&p.request) } else { p.what.clone() }
}

/// A read, as the MCP layer pinned it.
pub struct Read<'a> {
    pub tool: &'a str,
    pub workbook: &'a str,
    /// The request in the MCP layer's form (`mcp::Request`), to run it again.
    pub request: Value,
    pub columns: &'a [Value],
    pub rows: &'a [Vec<Value>],
    /// The result kept fewer rows than the request matched.
    pub truncated: bool,
    pub revision: u64,
    /// `[{table, data_rev}]` (tables it read) or `[{sheet}]`.
    pub sources: &'a Value,
    pub label: Label,
    /// Hash of the masks in force ("" none).
    pub masking: String,
    pub tolerance: Option<f64>,
}

/// Record a pinned read as a premise of the connection's run (blocking thread). Returns the
/// premise id and, when the tolerance could not be used, why.
pub fn record(state: &Shared, conn: &AgentConnection, run: &str, read: Read) -> Result<(String, Option<String>)> {
    let tables: Vec<PremiseTable> = read
        .sources
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| Some(PremiseTable { table: s.get("table")?.as_str()?.to_string(), data_rev: s.get("data_rev").and_then(Value::as_u64).unwrap_or(0) }))
        .collect();
    // A table page is complete however many rows follow it; other reads that kept fewer rows
    // than they matched are pinned by their tables only.
    let coarse = read.truncated && read.tool != "preview_table";
    let mut note = None;
    let (tolerance, sealed) = match read.tolerance {
        None => (None, None),
        Some(t) if !(t > 0.0 && t <= 1.0) => {
            note = Some("the tolerance is a fraction between 0 and 1 (0.02 is 2%); this read is pinned exactly".to_string());
            (None, None)
        }
        Some(t) => match numbers(read.rows) {
            Some(values) if read.masking.is_empty() => (Some(t), Some(state.auth.store.seal("premise-values", &serde_json::to_vec(&values)?)?)),
            _ => {
                note = Some("a tolerance needs an unmasked result of one row of numbers; this read is pinned exactly".to_string());
                (None, None)
            }
        },
    };
    let request_sha = alephgrid_auth::hex(&Sha256::digest(serde_json::to_vec(&read.request)?));
    let id = crate::auth::random_id().chars().filter(|c| c.is_ascii_alphanumeric()).take(12).collect::<String>();
    let now = crate::auth::now_ms();
    let premise = Premise {
        id: id.clone(),
        tool: read.tool.to_string(),
        what: what_of(&read.request),
        tables,
        columns: read.columns.iter().filter_map(|c| c.get("name").and_then(Value::as_str).map(str::to_string)).collect(),
        revision: read.revision,
        rows: read.rows.len() as u64,
        coarse,
        digest: digest(state, read.workbook, read.columns, read.rows),
        label: read.label,
        masking: read.masking,
        tolerance,
        sealed,
        request: read.request,
        at_ms: now,
        check: None,
    };
    let run: String = run.chars().take(64).collect();
    let body = serde_json::to_string(&premise)?;
    let (cid, wb) = (conn.id.clone(), read.workbook.to_string());
    state.auth.store.txn(|c| {
        // The latest read of the same request replaces the earlier one.
        c.execute("DELETE FROM agent_premises WHERE connection_id = ? AND run_id = ? AND workbook = ? AND request_sha = ?", duckdb::params![cid, run, wb, request_sha])?;
        c.execute(
            "INSERT INTO agent_premises (connection_id, run_id, workbook, request_sha, id, at_ms, body) VALUES (?, ?, ?, ?, ?, ?, ?)",
            duckdb::params![cid, run, wb, request_sha, id, now as i64, body],
        )?;
        c.execute(
            "DELETE FROM agent_premises WHERE connection_id = ? AND run_id = ? AND id NOT IN (SELECT id FROM agent_premises WHERE connection_id = ? AND run_id = ? ORDER BY at_ms DESC LIMIT ?)",
            duckdb::params![cid, run, cid, run, MAX_PER_RUN],
        )?;
        // Old runs go now and then (cheap, and every node may do it).
        if now.is_multiple_of(50) {
            c.execute("DELETE FROM agent_premises WHERE at_ms < ?", duckdb::params![(now.saturating_sub(KEEP_MS)) as i64])?;
        }
        Ok(())
    })?;
    Ok((id, note))
}

/// The run's premises for `workbook`, newest first: at most [`MAX_PREMISES`], and how many
/// older ones were left out.
pub fn for_proposal(state: &Shared, connection: &str, run: &str, workbook: &str) -> Result<(Vec<Premise>, usize)> {
    let run: String = run.chars().take(64).collect();
    let bodies: Vec<String> = state.auth.store.txn(|c| {
        let mut s = c.prepare("SELECT body FROM agent_premises WHERE connection_id = ? AND run_id = ? AND workbook = ? ORDER BY at_ms DESC LIMIT ?")?;
        let rows = s.query_map(duckdb::params![connection, run, workbook, MAX_PER_RUN], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })?;
    let total = bodies.len();
    let premises: Vec<Premise> = bodies.into_iter().take(MAX_PREMISES).filter_map(|b| serde_json::from_str(&b).ok()).collect();
    Ok((premises, total.saturating_sub(MAX_PREMISES)))
}

/// SHA-256 over the premises' ids and digests, in order: what receipts name.
pub fn premises_digest(premises: &[Premise]) -> Option<String> {
    if premises.is_empty() {
        return None;
    }
    let lines = premises.iter().map(|p| format!("{}|{}|{}", p.id, p.revision, p.digest)).collect::<Vec<_>>().join("\n");
    Some(alephgrid_auth::hex(&Sha256::digest(lines.as_bytes())))
}

fn pct(x: f64) -> String {
    let p = x * 100.0;
    if p.abs() >= 10.0 { format!("{p:.0}%") } else { format!("{p:.1}%") }
}

/// Said of rows of Tables that go by results which are not there yet.
const ROWS_WAIT: &str = "; its rows go by results that still wait to be worked out, so they may change";

/// How [`evaluate`] reads for a person who reviews. It has limits of its own, and says which
/// premise was not checked in time, so those must come first: the last premise may begin just
/// before [`PREMISES_TIME`]. Their sum twice, for the small reads beside them.
pub fn read_for(state: &Shared) -> crate::state::ReadFor {
    crate::state::ReadFor::person(state).medium().and((PREMISES_TIME + PREMISE_TIME) * 2)
}

/// Check every premise against the data `r` reads now (see the module docs).
pub fn evaluate(state: &Shared, workbook: &str, r: &alephgrid_core::Reader, premises: &[Premise]) -> Vec<PremiseCheck> {
    let started = Instant::now();
    let now_rev = r.revision().unwrap_or(0);
    let data: std::collections::HashMap<String, u64> = r.data_revisions().unwrap_or_default().into_iter().map(|(t, v)| (t.to_lowercase(), v)).collect();
    let at_ms = crate::auth::now_ms();
    premises
        .iter()
        .map(|p| {
            let check = |status: &str, reason: String, rows: Option<u64>, change: Option<f64>, changes: Vec<alephgrid_core::TableChange>| PremiseCheck { status: status.into(), revision: now_rev, at_ms, rows, change, reason, changes };
            // Sheet cells have no data revision: such a read always runs again. A `read_range`
            // that holds a Table's records goes by the Table's data: how people sort or filter
            // the Table is no change of it, and sorting a large one again takes too long here.
            // Cells beside the Table in the same range are not checked.
            let sheet = p.tool == "read_sheet" || (p.tool == "read_range" && p.tables.is_empty());
            let moved: Vec<String> = p.tables.iter().filter(|t| data.get(&t.table.to_lowercase()) != Some(&t.data_rev)).map(|t| t.table.clone()).collect();
            if !sheet && moved.is_empty() {
                let reason = if p.tables.is_empty() { "it reads no table".into() } else { format!("none of the tables it read changed since revision {}", p.revision) };
                // Data of a Table does not change when a sheet cell that its formulas read begins to
                // wait: it does when the new result arrives.
                let wait = !p.tables.is_empty() && crate::mcp::rows_still_wait(r, &p.request, &p.tables);
                return check("holds", if wait { format!("{reason}{ROWS_WAIT}") } else { reason }, None, None, vec![]);
            }
            let changes = r.table_changes(&moved, p.revision, 5).unwrap_or_default();
            if p.coarse && moved.is_empty() {
                return check("moved", "the read held more than is kept, so it cannot be compared with the cells as they are now; read a smaller range".into(), None, None, changes);
            }
            if p.coarse {
                return check("moved", format!("{} changed since revision {}, and the read matched more rows than it kept, so any change to its tables counts", moved.join(", "), p.revision), None, None, changes);
            }
            if started.elapsed() > PREMISES_TIME {
                return check("unchecked", format!("not checked again: checking a change's evidence stops after {} seconds", PREMISES_TIME.as_secs()), None, None, changes);
            }
            let (out, fired) = with_time_limit(r.interrupt_handle(), PREMISE_TIME, || crate::mcp::rerun(r, p.label, &p.request));
            let (columns, rows, truncated, masking, waiting, outdated) = match out {
                Ok(v) => v,
                Err(_) if fired => return check("unchecked", format!("it could not run again within {} seconds", PREMISE_TIME.as_secs()), None, None, changes),
                Err(e) => return check("moved", format!("it no longer runs: {e:#}"), None, None, changes),
            };
            let n = rows.len() as u64;
            // The person who reviews is told that this answer may not be the last one.
            let check = |status: &str, reason: String, rows: Option<u64>, change: Option<f64>, changes: Vec<alephgrid_core::TableChange>| {
                let reason = match waiting {
                    0 => reason,
                    1 => format!("{reason}; 1 of the cells it read still waits for a new result, so it may change"),
                    n => format!("{reason}; {n} of the cells it read still wait for new results, so they may change"),
                };
                let reason = if outdated { format!("{reason}{ROWS_WAIT}") } else { reason };
                check(status, reason, rows, change, changes)
            };
            if masking != p.masking {
                return check("moved", "the column labels changed since the read, so it reads through other masks".into(), Some(n), None, changes);
            }
            if truncated && p.tool != "preview_table" {
                return check("moved", "it now matches more rows than a read keeps".into(), Some(n), None, changes);
            }
            if digest(state, workbook, &columns, &rows) == p.digest {
                return check("holds", format!("{} changed since the read, but the rows it read are the same", if moved.is_empty() { "the sheets".to_string() } else { moved.join(", ") }), Some(n), None, changes);
            }
            if let (Some(tol), Some(sealed), Some(now)) = (p.tolerance, &p.sealed, numbers(&rows)) {
                let then: Option<Vec<f64>> = state.auth.store.unseal("premise-values", sealed).ok().and_then(|b| serde_json::from_slice(&b).ok());
                if let Some(then) = then.filter(|t| t.len() == now.len()) {
                    let change = then.iter().zip(now.iter()).map(|(a, b)| if *a == 0.0 { if *b == 0.0 { 0.0 } else { f64::INFINITY } } else { (b - a) / a.abs() }).fold(0.0f64, |m, x| if x.abs() > m.abs() { x } else { m });
                    let word = if change >= 0.0 { "up" } else { "down" };
                    if change.abs() <= tol {
                        return check("holds", format!("its numbers moved {word} {}, within the agent's tolerance of {}", pct(change.abs()), pct(tol)), Some(n), Some(change), changes);
                    }
                    return check("moved", format!("its numbers moved {word} {}, past the agent's tolerance of {}", if change.is_finite() { pct(change.abs()) } else { "from zero".into() }, pct(tol)), Some(n), Some(change), changes);
                }
            }
            check("moved", format!("the rows it read changed ({} then, {n} now)", p.rows), Some(n), None, changes)
        })
        .collect()
}

/// What [`evaluate`] would say, when the workbook could not be read because of `e`. `revision` is
/// the last one known.
pub fn unchecked(premises: &[Premise], revision: u64, e: &anyhow::Error) -> Vec<PremiseCheck> {
    let why = match e.chain().find_map(|c| c.downcast_ref::<crate::sched::JobError>()) {
        Some(busy) => busy.to_string(),
        // What else went wrong is for the log: this text is shown to people.
        None => {
            tracing::warn!("reading the evidence of a change: {e:#}");
            "the workbook could not be read".into()
        }
    };
    let check = PremiseCheck { status: "unchecked".into(), revision, at_ms: crate::auth::now_ms(), rows: None, change: None, reason: format!("not checked again: {why}"), changes: vec![] };
    vec![check; premises.len()]
}

/// The premises with `checks` attached.
fn with_checks(premises: &[Premise], checks: Vec<PremiseCheck>) -> Vec<Premise> {
    premises.iter().cloned().zip(checks).map(|(mut p, c)| {
        p.check = Some(c);
        p
    }).collect()
}

/// One sentence naming the evidence that moved. Agents read it too (as the stale reason), so
/// it names no person and no other changeset: the review page shows those to people.
pub fn moved_sentence(premises: &[Premise]) -> Option<String> {
    let moved: Vec<String> = premises
        .iter()
        .filter_map(|p| {
            let c = p.check.as_ref().filter(|c| !c.holds())?;
            let by = c.changes.first().map(|ch| match &ch.changeset {
                Some(_) => format!("; {} changed at revision {} by an approved changeset", ch.table, ch.revision),
                None => format!("; {} changed at revision {} ({})", ch.table, ch.revision, ch.op.replace('_', " ")),
            });
            let what: String = described(p).chars().take(120).collect();
            Some(format!("{} {what:?} read {} row{} at revision {}: {}{}", p.tool, p.rows, if p.rows == 1 { "" } else { "s" }, p.revision, c.reason, by.unwrap_or_default()))
        })
        .collect();
    if moved.is_empty() {
        return None;
    }
    Some(format!("the evidence this change relied on moved ({}). Nothing was written; the agent can read the data again and propose it again", moved.join("; ")))
}

/// Check the premises of the pending changeset `cs` on the writer's own reader, inside the
/// write job that is about to apply it (nothing else commits in between). Stores the checks;
/// when one did not hold, the changeset goes stale and the reason is returned.
pub fn guard(state: &Shared, workbook: &str, wb: &mut alephgrid_core::Workbook, cs: &Changeset) -> Result<Option<String>> {
    if cs.effect.premises.is_empty() {
        return Ok(None);
    }
    let checks = {
        let r = wb.reader()?;
        evaluate(state, workbook, &r, &cs.effect.premises)
    };
    let premises = with_checks(&cs.effect.premises, checks);
    wb.set_changeset_premises(&cs.id, &premises)?;
    let Some(reason) = moved_sentence(&premises) else { return Ok(None) };
    wb.set_changeset_state(&cs.id, &["pending"], "stale", None, Some(&reason))?;
    Ok(Some(reason))
}

/// The run's premises checked now, for a proposal: `Err` with the evidence when one moved
/// since it was read (the proposal is refused; nothing is recorded).
pub fn at_proposal(state: &Shared, workbook: &str, wb: &alephgrid_core::Workbook, premises: &[Premise]) -> Result<Vec<Premise>> {
    if premises.is_empty() {
        return Ok(Vec::new());
    }
    let checks = {
        let r = wb.reader()?;
        evaluate(state, workbook, &r, premises)
    };
    let checked = with_checks(premises, checks);
    if let Some(s) = moved_sentence(&checked) {
        anyhow::bail!(crate::auth::conflict(format!(
            "{}. Read it again (a new read of the same request replaces the old one), or start a new run, then propose again",
            s.replace(". Nothing was written; the agent can read the data again and propose it again", "")
        )));
    }
    Ok(checked)
}

/// Premises as people read them: nothing sealed, the request left out.
pub fn view_for_people(premises: &[Premise]) -> Value {
    json!(premises
        .iter()
        .map(|p| {
            let mut v = json!(p);
            if let Some(o) = v.as_object_mut() {
                o.remove("sealed");
                o.remove("request");
                o.insert("what".into(), json!(described(p)));
            }
            v
        })
        .collect::<Vec<_>>())
}

/// Premises as agents read them: no request, nothing sealed, and who changed the data left
/// out: no person, and no other changeset (an agent sees only its own changesets), just the
/// table, the revision and whether a changeset did it.
pub fn view_for_agent(premises: &Value) -> Value {
    let mut v = premises.clone();
    for p in v.as_array_mut().into_iter().flatten() {
        if let Some(o) = p.as_object_mut() {
            o.remove("sealed");
            o.remove("request");
        }
        for ch in p.pointer_mut("/check/changes").and_then(Value::as_array_mut).into_iter().flatten() {
            if let Some(o) = ch.as_object_mut() {
                let by_changeset = o.get("changeset").is_some_and(|c| !c.is_null());
                for k in ["actor", "changeset", "title", "proposer"] {
                    o.remove(k);
                }
                o.insert("by_changeset".into(), json!(by_changeset));
            }
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_row_of_numbers_is_what_a_tolerance_compares() {
        assert_eq!(numbers(&[vec![json!(1.5), json!("2")]]), Some(vec![1.5, 2.0]));
        assert_eq!(numbers(&[vec![json!("x")]]), None);
        assert_eq!(numbers(&[vec![json!(1)], vec![json!(2)]]), None);
    }

    #[test]
    fn reads_are_named_for_people() {
        assert_eq!(what_of(&json!({ "kind": "query", "sql": "SELECT  a\nFROM t;" })), "SELECT a FROM t");
        assert_eq!(what_of(&json!({ "kind": "sheet", "sheet": "Plan", "range": "A1:B2" })), "Plan!A1:B2");
        assert_eq!(what_of(&json!({ "kind": "range", "sheet": "Plan", "range": "A1:B2" })), "Plan!A1:B2");
    }
}
