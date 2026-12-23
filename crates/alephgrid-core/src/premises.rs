//! Premise pins: the evidence a changeset relied on (docs/GOVERNED_SCALE_PLAN.md F1).
//!
//! Every read an agent makes in a run is recorded by the server as a [`Premise`]: what was
//! read (normalized SQL, or a table page, or a sheet range), the tables it read with their
//! data revisions, the workbook revision, how many rows came back and a keyed digest of the
//! masked result. Values are never kept, except, sealed by the server, the numbers of a
//! one-row result the agent gave a tolerance for. The run's premises attach to the changeset
//! it proposes, in its effect (not part of the effect digest).
//!
//! Before a person's approval applies the change, the server checks every premise again:
//! first whether any table it read moved (`_rf_tables.data_rev`, no rows read); only the reads
//! whose tables moved run again, under the same masks, with a row cap and a time limit, and
//! their digests are compared. A moved premise makes the changeset stale, and
//! [`Reader::table_changes`] names what moved it: the changeset and who approved it, or the
//! person's edit.
//!
//! This module holds the stored shapes and the lookups the engine answers; recording and
//! comparing digests is the server's (it holds the key).

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use duckdb::params;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::labels::Label;
use crate::sql::lit;
use crate::workbook::{Reader, Workbook};

/// Premises one changeset carries; a run's older reads beyond this are left out (and said so).
pub const MAX_PREMISES: usize = 25;
/// How long one premise may take to run again.
pub const PREMISE_TIME: Duration = Duration::from_secs(5);
/// How long checking all the premises of one changeset may take.
pub const PREMISES_TIME: Duration = Duration::from_secs(20);

/// A table a premise read, with its data revision at the read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct PremiseTable {
    pub table: String,
    #[ts(type = "number")]
    pub data_rev: u64,
}

/// One table change since a premise was read: what moved it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct TableChange {
    pub table: String,
    #[ts(type = "number")]
    pub revision: u64,
    /// Who made the change (`user:…`, `local`, `policy:…`), when known.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// The history operation (`apply_changeset`, `sql_change`, `edit_cells`, …).
    pub op: String,
    #[ts(type = "number")]
    pub at_ms: u64,
    /// The changeset that made it, when one did.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changeset: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Who proposed that changeset (`agent:<connection>`).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposer: Option<String>,
}

/// The outcome of checking a premise again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct PremiseCheck {
    /// `holds`, `moved`, or `unchecked` (it could not run again in time; counts as moved).
    pub status: String,
    /// The workbook revision it was checked at.
    #[ts(type = "number")]
    pub revision: u64,
    #[ts(type = "number")]
    pub at_ms: u64,
    /// Rows the read returns now (when it ran again).
    #[ts(optional, type = "number")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<u64>,
    /// For a premise with a tolerance: the largest relative move of its numbers (0.18 = 18%).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<f64>,
    /// Why, in a sentence.
    pub reason: String,
    /// What changed the tables it read since the read (newest first, a few).
    #[serde(default)]
    pub changes: Vec<TableChange>,
}

impl PremiseCheck {
    pub fn holds(&self) -> bool {
        self.status == "holds"
    }
}

/// One agent read a changeset relied on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct Premise {
    pub id: String,
    /// The read: `run_query`, `run_saved_query`, `preview_table`, `read_sheet`, `run_analysis`.
    pub tool: String,
    /// What was read, for people: normalized SQL, `table` with its view, or `sheet!range`.
    pub what: String,
    /// Tables it read (with formula lookups) and their data revisions at the read.
    #[serde(default)]
    pub tables: Vec<PremiseTable>,
    /// Columns it returned (names only).
    #[serde(default)]
    pub columns: Vec<String>,
    /// The workbook revision it read.
    #[ts(type = "number")]
    pub revision: u64,
    /// Rows it returned.
    #[ts(type = "number")]
    pub rows: u64,
    /// It matched more rows than it kept: it is pinned by its tables' revisions only (any
    /// change to them counts as a move).
    #[serde(default)]
    pub coarse: bool,
    /// Keyed digest of the masked result (the server's key; never values).
    pub digest: String,
    /// The connection's highest column label at the read: it runs again under the same masks.
    pub label: Label,
    /// Hash of the masks in force at the read ("" when nothing was masked).
    #[serde(default)]
    pub masking: String,
    /// A relative tolerance the agent gave (0.02 = 2%): the premise holds while each number of
    /// its one-row result moves by at most this much.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<f64>,
    /// The numbers the tolerance compares, sealed by the server (never shown).
    #[ts(skip)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed: Option<String>,
    /// The request as the server runs it again (its own form).
    #[ts(type = "unknown")]
    #[serde(default)]
    pub request: Value,
    #[ts(type = "number")]
    pub at_ms: u64,
    /// The latest check of this premise against the data.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<PremiseCheck>,
}

/// SQL as one line: whitespace outside quotes collapsed, comments and a trailing `;` gone. Two
/// reads of the same query with different spacing are the same premise.
pub fn normalize_sql(sql: &str) -> String {
    let toks = crate::sqllex::tokens(sql);
    let mut out = String::with_capacity(sql.len());
    let mut prev_end: Option<usize> = None;
    for t in &toks {
        if matches!(t.kind, crate::sqllex::Tok::Punct(';')) && t.depth == 0 {
            continue;
        }
        if let Some(end) = prev_end {
            // Keep one space where the text had any gap (whitespace or a comment).
            if t.span.start > end && !out.is_empty() {
                out.push(' ');
            }
        }
        out.push_str(t.text(sql));
        prev_end = Some(t.span.end);
    }
    out
}

/// Run `f` with statements on the connection behind `handle` interrupted after `limit`.
/// Returns whether the limit stopped it.
pub fn with_time_limit<T>(handle: Arc<duckdb::InterruptHandle>, limit: Duration, f: impl FnOnce() -> T) -> (T, bool) {
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let fired = Arc::new(AtomicBool::new(false));
    let flag = fired.clone();
    let timer = std::thread::spawn(move || {
        if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = wait.recv_timeout(limit) {
            flag.store(true, Ordering::SeqCst);
            handle.interrupt();
        }
    });
    let out = f();
    let _ = done.send(());
    let _ = timer.join();
    (out, fired.load(Ordering::SeqCst))
}

/// The tables changed after revision `after` among `tables` (letter case ignored), newest
/// first, at most `limit`: from table undo entries, applied changesets and, for a table with
/// neither, the history entry of its last data revision.
fn table_changes(conn: &duckdb::Connection, tables: &[String], after: u64, limit: usize) -> Result<Vec<TableChange>> {
    if tables.is_empty() {
        return Ok(Vec::new());
    }
    let wanted: BTreeSet<String> = tables.iter().map(|t| t.to_lowercase()).collect();
    let list = wanted.iter().map(|t| lit(t)).collect::<Vec<_>>().join(", ");
    // Changesets applied after the read that touched one of the tables.
    let mut by_changeset: std::collections::HashMap<u64, (String, String, String)> = Default::default();
    {
        let mut s = conn.prepare(
            "SELECT id, title, proposer, applied_revision, effect FROM _rf_changesets WHERE applied_revision > ? ORDER BY applied_revision DESC LIMIT 200",
        )?;
        let rows = s.query_map(params![after as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?, r.get::<_, String>(4)?)))?;
        for row in rows {
            let (id, title, proposer, rev, effect) = row?;
            let touched = serde_json::from_str::<Value>(&effect)
                .ok()
                .and_then(|e| e["tables"].as_array().map(|ts| ts.iter().any(|t| t["table"].as_str().is_some_and(|n| wanted.contains(&n.to_lowercase())))))
                .unwrap_or(false);
            if touched {
                by_changeset.insert(rev as u64, (id, title, proposer));
            }
        }
    }
    // Revisions that changed one of the tables: undo entries, and each table's last data
    // revision (changes that keep no undo copies still move it).
    let mut revs: Vec<(u64, String)> = Vec::new();
    {
        let mut s = conn.prepare(&format!(
            "SELECT revision, table_name FROM _rf_undo WHERE revision > ? AND lower(table_name) IN ({list})
             UNION SELECT data_rev, table_name FROM _rf_tables WHERE data_rev > ? AND lower(table_name) IN ({list})
             ORDER BY 1 DESC LIMIT ?"
        ))?;
        let rows = s.query_map(params![after as i64, after as i64, (limit * 4) as i64], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?)))?;
        for row in rows {
            revs.push(row?);
        }
    }
    let mut out: Vec<TableChange> = Vec::new();
    let mut seen = BTreeSet::new();
    for (rev, table) in revs {
        if !seen.insert((rev, table.to_lowercase())) {
            continue;
        }
        let entry: Option<(String, Option<String>, i64)> = conn
            .query_row("SELECT op, actor, at_ms FROM _rf_history WHERE revision = ?", params![rev as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .ok();
        let (op, actor, at_ms) = entry.unwrap_or_else(|| ("change".into(), None, 0));
        let cs = by_changeset.get(&rev);
        out.push(TableChange {
            table,
            revision: rev,
            actor,
            op,
            at_ms: at_ms.max(0) as u64,
            changeset: cs.map(|c| c.0.clone()),
            title: cs.map(|c| c.1.clone()),
            proposer: cs.map(|c| c.2.clone()),
        });
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

impl Reader {
    /// Each table's data revision now (the revision that last changed its rows, columns or
    /// formulas), by name.
    pub fn data_revisions(&self) -> Result<std::collections::HashMap<String, u64>> {
        crate::storage::data_revisions(&self.conn)
    }

    /// `table` and every table its formula columns read, directly or through other tables
    /// (names as stored).
    pub fn tables_read_by(&self, table: &str) -> Result<Vec<String>> {
        let db = self.db();
        let all = crate::storage::user_tables(&self.conn)?;
        let reached = db.graph()?.reach(&table.to_lowercase());
        Ok(all.into_iter().filter(|t| reached.contains(&t.to_lowercase())).collect())
    }

    /// What changed `tables` after revision `after`, newest first (see [`Premise`]).
    pub fn table_changes(&self, tables: &[String], after: u64, limit: usize) -> Result<Vec<TableChange>> {
        table_changes(&self.conn, tables, after, limit)
    }
}

impl Workbook {
    /// What changed `tables` after revision `after`, newest first.
    pub fn table_changes(&self, tables: &[String], after: u64, limit: usize) -> Result<Vec<TableChange>> {
        table_changes(&self.conn, tables, after, limit)
    }

    /// Store the premises of a changeset with their latest checks (in its stored effect; the
    /// effect digest does not cover them). Not a change of the workbook: no revision.
    pub fn set_changeset_premises(&mut self, id: &str, premises: &[Premise]) -> Result<()> {
        let Some(mut cs) = self.changeset(id)? else { anyhow::bail!("changeset {id} not found") };
        cs.effect.premises = premises.to_vec();
        self.conn.execute("UPDATE _rf_changesets SET effect = ? WHERE id = ?", params![serde_json::to_string(&cs.effect)?, id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_is_normalized_outside_quotes() {
        assert_eq!(normalize_sql("SELECT  a,\n  b -- note\nFROM t ;"), "SELECT a, b FROM t");
        assert_eq!(normalize_sql("select 'a  b'  from t"), "select 'a  b' from t");
        assert_eq!(normalize_sql("SELECT a FROM t"), normalize_sql("SELECT a\n\tFROM   t;"));
    }
}
