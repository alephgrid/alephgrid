//! Changesets: pull requests for data (docs/AGENT_ACCOUNTABILITY.md §4.3–4.4, backlog E3).
//!
//! An agent proposes an operation ([`ChangeOp`]). The workbook **previews** it: the real
//! operation runs inside a transaction, its effect on the tables it touches is captured
//! ([`Effect`]: rows inserted, updated and deleted, samples, a digest), and the transaction is
//! rolled back. A person reviews the effect. **Applying** runs the same stored operation again
//! as one mutation and commits only if its effect digest equals the reviewed one; otherwise
//! nothing is written and the changeset goes `stale`. There is no second implementation that
//! could drift from what was reviewed (invariant 2).
//!
//! The record lives in the workbook file (`_rf_changesets`, storage format 10), so the state
//! change and the data change commit in the same transaction (invariant 3).
//!
//! Digest rules: updated and deleted rows are identified by `_rf_id` (stable); inserted rows
//! by their values only (their ids are assigned at run time). `_rf_ord` is never part of it.
//!
//! Capture cost follows the size of the change, not of the table (docs/GOVERNED_SCALE_PLAN.md
//! A1). Each target gets a [`Scope`]: an `UPDATE` or `DELETE` copies only the rows it targets
//! (the change copies them itself, after its condition was evaluated and before it writes);
//! an `INSERT` or appended rows copy nothing, the new rows being those at or above the table's
//! id counter; a new table copies nothing. Only what cannot be scoped copies the whole table,
//! up to [`FULL_SNAPSHOT_MAX_ROWS`] rows. A row-count check after the change catches a change
//! that reached beyond its scope; the capture then runs again with whole-table copies. Both
//! methods compute the same counts, samples and digest.

mod batch;

pub use batch::{AgentChange, CellSample, CellWrite, ChartPatch, EffectPlace, SheetEffect, SheetOp, MAX_BATCH_CELLS};

use anyhow::{anyhow, bail, Context, Result};
use duckdb::{params, OptionalExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

use crate::sql::{ident, lit};
use crate::storage::{self, ID, ORD};
use crate::workbook::{Committed, Mutation, Workbook};
use crate::QueryParam;

/// An operation an agent may propose.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChangeOp {
    /// `INSERT`, `UPDATE` or `DELETE` through the same checks as people's SQL changes.
    SqlChange { sql: String, #[serde(default)] params: Vec<QueryParam> },
    /// A new table from a read-only query.
    CreateTableFromQuery { name: String, sql: String },
    /// Append rows of values to a table, by column name.
    AppendRows { table: String, columns: Vec<String>, rows: Vec<Vec<Value>> },
    /// Set table and column descriptions (applied with source `agent`).
    SetDescriptions { items: Vec<crate::descriptions::Description> },
    /// A new table from a Parquet file the server wrote into the workbook's upload directory
    /// (a pinned lake read, docs/TARGET_ARCHITECTURE.md flow 4). Built only by the server, never
    /// from an agent's input; `source` records where the rows came from.
    ImportFile { path: String, name: String, #[serde(default)] source: Value },
    /// Changes to the workbook itself: cells, formats, sheets, columns, views, charts
    /// (`changeset/batch.rs`), as one change and one undo step.
    Batch { ops: Vec<SheetOp> },
    /// What a person typed in a connected Table, on its way to the source (`drafts.rs`). Built
    /// only by the server from what waits, never from an agent's input.
    SourceEdits {
        table: String,
        updates: Vec<crate::drafts::SourceCellEdit>,
        inserts: Vec<Vec<crate::drafts::SourceValue>>,
        #[ts(type = "number[]")]
        deletes: Vec<i64>,
        /// Everyone who typed some of it, as changes record people: none of them counts as
        /// another person when a rule asks for one.
        #[serde(default)]
        authors: Vec<String>,
    },
}

/// Most rows [`ChangeOp::AppendRows`] may carry.
pub const MAX_APPEND_ROWS: usize = 5_000;

/// Most rows of a table that a whole-table preview copies. Only changes that cannot be
/// limited to the rows they touch need one; on a larger table they are refused.
pub const FULL_SNAPSHOT_MAX_ROWS: u64 = 2_000_000;

/// How a capture finds what a change did to one target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// The change creates the table: every row after it is inserted. Nothing is copied.
    New,
    /// The change only appends (`INSERT`, appended rows): rows whose `_rf_id` is at or above
    /// the table's id counter before the change are the inserted ones. Nothing is copied.
    Append,
    /// `UPDATE` or `DELETE`: the rows the change targets are copied by the change itself,
    /// after its condition was evaluated and before it writes ([`Workbook::scope_rows`]).
    Rows,
    /// A copy of the whole table, for what cannot be scoped (at most
    /// [`FULL_SNAPSHOT_MAX_ROWS`] rows).
    Full,
}

/// One target of a capture, as it was before the change.
struct Snap {
    table: String,
    scope: Scope,
    /// The copy of the rows before the change: the whole table (`Full`) or the rows the
    /// change targets (`Rows`).
    before: Option<String>,
    /// The table's id counter before the change (`Append`, `Rows`).
    next_id: i64,
    /// Rows in the table before the change (`Append`, `Rows`).
    rows: u64,
}

/// Most runs of deleted records an effect names.
const MAX_DELETED_RUNS: usize = 5_000;

/// Where [`Workbook::scope_rows`] copies the rows an `UPDATE` or `DELETE` targets, while a
/// capture runs.
pub(crate) struct ScopeHook {
    table: String,
    copy: String,
    taken: bool,
}

/// Raised inside a capture when the change reached beyond its scope (rows appeared or went
/// that the scoped copy cannot explain); the capture runs again with whole-table copies.
#[derive(Debug)]
struct ScopeEscaped(String);

impl std::fmt::Display for ScopeEscaped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the change reached beyond the rows it targets in {}", self.0)
    }
}

impl std::error::Error for ScopeEscaped {}

/// What a change did to one table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct TableEffect {
    pub table: String,
    /// The change created the table.
    pub created: bool,
    #[ts(type = "number")]
    pub inserted: u64,
    #[ts(type = "number")]
    pub updated: u64,
    #[ts(type = "number")]
    pub deleted: u64,
    /// The table's columns after the change (`name: type`).
    pub columns: Vec<String>,
    /// Columns whose values the change sets in updated rows (facts policy rules match on;
    /// not part of the digest).
    #[serde(default)]
    pub changed_columns: Vec<String>,
    /// Up to the sample size of each kind, as JSON rows.
    pub sample_inserted: Vec<Value>,
    pub sample_updated_before: Vec<Value>,
    pub sample_updated_after: Vec<Value>,
    pub sample_deleted: Vec<Value>,
    /// Every deleted record, as runs of ids (first and last), so that people see them where
    /// they stand. Empty when there are too many runs. Not part of the digest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(type = "[number, number][]")]
    pub deleted_records: Vec<(i64, i64)>,
}

/// The captured effect of a change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct Effect {
    pub tables: Vec<TableEffect>,
    /// SHA-256 over every table's schema and canonical rows; apply commits only when it
    /// matches the reviewed one.
    pub digest: String,
    /// The workbook revision the effect was computed against.
    #[ts(type = "number")]
    pub base_revision: u64,
    /// The workbook's tie-out checks, run after the change inside its transaction
    /// (`checks.rs`). Not part of the digest; an apply goes through only when all pass.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<crate::checks::CheckResult>,
    /// The agent reads the change relied on, with their latest checks (`premises.rs`). Set by
    /// the server at proposal; not part of the digest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub premises: Vec<crate::premises::Premise>,
    /// The workbook's key figures before and after the change (`figures.rs`), computed at
    /// proposal; not part of the digest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub figures: Vec<crate::figures::FigureImpact>,
    /// What exposure budgets' valuations gave for the change (`figures.rs`), computed at
    /// proposal on exactly the rows the digest covers; not part of the digest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub valuations: Vec<crate::figures::ValuationResult>,
    /// Values other writers set that the change overwrites, per column and writer (the
    /// overwrite guard compares their records, `provenance.rs`). Not part of the digest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overwrites: Vec<crate::provenance::Overwritten>,
    /// The read proof of the agent's run (`readproof.rs`): which rows it read, committed by a
    /// Merkle root. The root is part of the digest inputs; the rest is not.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reads: Option<crate::readproof::ReadProof>,
    /// What a batch did to the workbook beside table rows: cells, sheets, columns, charts. What
    /// it found and left is part of the digest; these counts are for people and rules.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet_effect: Option<SheetEffect>,
}

impl Effect {
    /// The checks that do not pass.
    pub fn failed_checks(&self) -> impl Iterator<Item = &crate::checks::CheckResult> {
        self.checks.iter().filter(|c| !c.ok)
    }
}

/// A changeset as stored.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct Changeset {
    pub id: String,
    pub op: ChangeOp,
    pub title: String,
    pub rationale: String,
    /// Who proposed it (`agent:<connection>`).
    pub proposer: String,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    pub effect: Effect,
    /// Reasons a reviewer should look closer (the run read untrusted text, §6.3).
    pub taint: Vec<String>,
    /// `pending`, `applied`, `rejected`, `withdrawn`, `stale`, `failed`, `reverted`.
    pub state: String,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    #[ts(optional, type = "number")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<u64>,
    #[ts(optional, type = "number")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied_revision: Option<u64>,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<String>,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    #[ts(type = "number")]
    pub created_at: u64,
}

/// The fields of a new changeset that the caller chooses.
pub struct NewChangeset<'a> {
    pub op: &'a ChangeOp,
    pub title: &'a str,
    pub rationale: &'a str,
    pub proposer: &'a str,
    pub run: Option<&'a str>,
    pub taint: &'a [String],
    pub supersedes: Option<&'a str>,
    pub operation_id: Option<&'a str>,
}

/// Raised inside a capture to roll the transaction back while keeping the effect.
#[derive(Debug)]
struct Held;

impl std::fmt::Display for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("change held for review")
    }
}

impl std::error::Error for Held {}

fn changesets(conn: &duckdb::Connection, state: Option<&str>, proposer: Option<&str>) -> Result<Vec<Changeset>> {
    let mut s = conn.prepare(&format!(
        "SELECT {COLS} FROM _rf_changesets WHERE (? IS NULL OR state = ?) AND (? IS NULL OR proposer = ?) ORDER BY created_at DESC LIMIT 500"
    ))?;
    let r = s.query_map(params![state, state, proposer, proposer], changeset_row)?;
    Ok(r.map(|x| x.map(|(c, _)| c)).collect::<duckdb::Result<Vec<_>>>()?)
}

impl crate::workbook::Reader {
    /// See [`Workbook::changesets`].
    pub fn changesets(&self, state: Option<&str>, proposer: Option<&str>) -> Result<Vec<Changeset>> {
        changesets(&self.conn, state, proposer)
    }
}

const COLS: &str = "id, op, title, rationale, proposer, run, effect, taint, state, reason, decided_by, decided_at, applied_revision, supersedes, operation_id, created_at";

fn changeset_row(r: &duckdb::Row) -> duckdb::Result<(Changeset, String)> {
    let op: String = r.get(1)?;
    let effect: String = r.get(6)?;
    let taint: String = r.get(7)?;
    let bad = |e: serde_json::Error| duckdb::Error::FromSqlConversionFailure(0, duckdb::types::Type::Text, Box::new(e));
    Ok((
        Changeset {
            id: r.get(0)?,
            op: serde_json::from_str(&op).map_err(bad)?,
            title: r.get(2)?,
            rationale: r.get(3)?,
            proposer: r.get(4)?,
            run: r.get(5)?,
            effect: serde_json::from_str(&effect).map_err(bad)?,
            taint: serde_json::from_str(&taint).map_err(bad)?,
            state: r.get(8)?,
            reason: r.get(9)?,
            decided_by: r.get(10)?,
            decided_at: r.get::<_, Option<i64>>(11)?.map(|v| v as u64),
            applied_revision: r.get::<_, Option<i64>>(12)?.map(|v| v as u64),
            supersedes: r.get(13)?,
            operation_id: r.get(14)?,
            created_at: r.get::<_, i64>(15)? as u64,
        },
        effect,
    ))
}

impl Workbook {
    /// A random 16-hex-character id (from the engine's UUID generator).
    fn new_id(&self) -> Result<String> {
        Ok(self.conn.query_row("SELECT substr(replace(CAST(gen_random_uuid() AS VARCHAR), '-', ''), 1, 16)", [], |r| r.get(0))?)
    }

    /// The tables `op` changes (or creates).
    pub fn change_targets(&self, op: &ChangeOp) -> Result<Vec<String>> {
        Ok(match op {
            ChangeOp::SqlChange { sql, .. } => vec![self.sql_change_target(sql)?],
            ChangeOp::CreateTableFromQuery { name, .. } => vec![name.clone()],
            ChangeOp::AppendRows { table, .. } | ChangeOp::SourceEdits { table, .. } => vec![self.existing_table(table)?],
            ChangeOp::SetDescriptions { .. } => vec!["_rf_descriptions".to_string()],
            ChangeOp::ImportFile { name, .. } => vec![name.clone()],
            // A batch keeps its own copies (`capture_batch`).
            ChangeOp::Batch { .. } => vec![],
        })
    }

    fn existing_table(&self, name: &str) -> Result<String> {
        storage::user_tables(&self.conn)?
            .into_iter()
            .find(|t| t.eq_ignore_ascii_case(name))
            .ok_or_else(|| anyhow!("there is no table named {name:?} in this workbook"))
    }

    /// Run `op` (inside a mutation).
    fn run_change(&mut self, op: &ChangeOp) -> Result<Value> {
        match op {
            ChangeOp::Batch { .. } => bail!("internal: a batch is run by its own capture"),
            ChangeOp::SqlChange { sql, params } => Ok(serde_json::to_value(self.sql_change(sql, params)?)?),
            ChangeOp::SourceEdits { table, updates, inserts, deletes, .. } => {
                let table = self.existing_table(table)?;
                self.run_source_edits(&table, updates, inserts, deletes)
            }
            ChangeOp::CreateTableFromQuery { name, sql } => Ok(serde_json::to_value(self.create_table_from_query(name, sql)?)?),
            ChangeOp::ImportFile { path, name, .. } => Ok(serde_json::to_value(self.import_file(std::path::Path::new(path), Some(name))?)?),
            ChangeOp::SetDescriptions { items } => {
                let author = self.txn_actor.clone().unwrap_or_default();
                self.set_descriptions(items, "agent", &author)
            }
            ChangeOp::AppendRows { table, columns, rows } => {
                if rows.is_empty() {
                    bail!("append at least one row");
                }
                if rows.len() > MAX_APPEND_ROWS {
                    bail!("append at most {MAX_APPEND_ROWS} rows at once; split the rest into another proposal");
                }
                let table = self.existing_table(table)?;
                if columns.is_empty() {
                    bail!("name the columns the values go in");
                }
                let mut values = Vec::with_capacity(rows.len());
                for (i, row) in rows.iter().enumerate() {
                    if row.len() != columns.len() {
                        bail!("row {} has {} value(s) for {} column(s)", i + 1, row.len(), columns.len());
                    }
                    let cells: Vec<String> = row
                        .iter()
                        .map(|v| match v {
                            Value::Null => Ok("NULL".to_string()),
                            Value::Bool(b) => Ok(b.to_string().to_uppercase()),
                            Value::Number(n) => Ok(n.to_string()),
                            Value::String(s) => Ok(lit(s)),
                            other => Err(anyhow!("row {}: values are text, numbers, booleans or null, not {other}", i + 1)),
                        })
                        .collect::<Result<_>>()?;
                    values.push(format!("({})", cells.join(", ")));
                }
                let cols: Vec<String> = columns.iter().map(|c| ident(c)).collect();
                let sql = format!("INSERT INTO {} ({}) VALUES {}", ident(&table), cols.join(", "), values.join(", "));
                Ok(serde_json::to_value(self.sql_change(&sql, &[])?)?)
            }
        }
    }

    /// Run `op` as mutation `m`, capture its effect on the tables it touches, and commit only
    /// if `keep(&effect)` says so (then `on_keep` runs in the same transaction, before the
    /// commit). Otherwise everything is rolled back. Returns the effect and, when committed,
    /// the commit.
    pub fn capture_change(
        &mut self,
        m: Mutation,
        op: &ChangeOp,
        sample: usize,
        keep: impl FnOnce(&Effect) -> bool,
        on_keep: impl FnOnce(&mut Self, &Effect, u64) -> Result<()>,
    ) -> Result<(Effect, Option<Committed>)> {
        self.capture(m, op, sample, true, None, keep, on_keep)
    }

    /// [`Self::capture_change`]; `allow_scoped` false copies whole tables from the start.
    /// `measures`: also compute key figures and valuations (previews at proposal only).
    #[allow(clippy::too_many_arguments)]
    fn capture(
        &mut self,
        m: Mutation,
        op: &ChangeOp,
        sample: usize,
        allow_scoped: bool,
        measures: Option<&crate::figures::Measures>,
        keep: impl FnOnce(&Effect) -> bool,
        on_keep: impl FnOnce(&mut Self, &Effect, u64) -> Result<()>,
    ) -> Result<(Effect, Option<Committed>)> {
        if let ChangeOp::Batch { ops } = op {
            let decide = |wb: &mut Self, e: &Effect, rev: u64| -> Result<bool> {
                let kept = keep(e);
                if kept {
                    on_keep(wb, e, rev)?;
                }
                Ok(kept)
            };
            let (effect, done) = self.capture_batch(m, ops, sample, measures, &[], decide)?;
            return Ok((effect.ok_or_else(|| anyhow!("no effect was captured"))?, done));
        }
        let targets = self.change_targets(op)?;
        let base_revision = storage::revision(&self.conn)?;
        let mut keep = Some(keep);
        let mut on_keep = Some(on_keep);
        // First scoped; again with whole-table copies if the change reached beyond its scope.
        let modes: &[bool] = if allow_scoped { &[true, false] } else { &[false] };
        for &scoped in modes {
            let mut captured: Option<Effect> = None;
            let slot = &mut captured;
            let (keep, on_keep, targets) = (&mut keep, &mut on_keep, &targets);
            let ran = self.mutate(m.clone(), None, move |wb| {
                let snaps = wb.snapshot(targets, op, scoped)?;
                wb.overwrites = Some(Vec::new());
                let out = wb.run_change(op);
                let hook = wb.scope_hook.take();
                let out = out.and_then(|v| match hook {
                    Some(h) if !h.taken => Err(anyhow::Error::new(ScopeEscaped(h.table))),
                    _ => Ok(v),
                });
                // On an error the transaction is taken back, copies included, and the error
                // stays the change's own.
                let (mut effect, diffs) = out.and_then(|_| wb.effect_of(&snaps, sample, base_revision))?;
                // Rows the change touches that no read of its run returned (read proof).
                if let Some(scope) = wb.read_scope.clone() {
                    let mut unread = Vec::new();
                    if scope.coverage.is_some() {
                        for (snap, t) in snaps.iter().zip(effect.tables.iter()) {
                            if t.updated + t.deleted == 0 || t.table.starts_with("_rf_") {
                                continue;
                            }
                            let (upd_b, del) = wb.touched_queries(snap, &t.table)?;
                            if let Some(u) = crate::readproof::unread_in_capture(&wb.conn, &scope, &t.table, &upd_b, &del)? {
                                unread.push(u);
                            }
                        }
                    }
                    effect.reads = Some(crate::readproof::ReadProof { root: scope.root.clone(), unread, ..Default::default() });
                }
                effect.overwrites = wb.overwrites.take().unwrap_or_default();
                // Valuations read the copies; a measured preview always rolls back, which
                // drops them.
                if measures.is_none() {
                    wb.drop_snapshots(&snaps)?;
                }
                // Tie-out checks see the changed data before anything is kept. They run last:
                // a check that errs takes the transaction down with it.
                let checks = wb.checks()?;
                effect.checks = wb.eval_checks(&checks);
                // Measures come after the checks, so a measure that fails never hides a
                // check's result. Valuations first: budgets are enforced on them.
                if let Some(ms) = measures {
                    let healthy = effect.checks.iter().all(|c| c.error.is_none());
                    effect.valuations = wb.eval_valuations(&diffs, &ms.valuations, healthy);
                    let healthy = healthy && effect.valuations.iter().all(|v| v.error.is_none());
                    effect.figures = wb.figures_after(&ms.figures, healthy);
                }
                let kept = (keep.take().ok_or_else(|| anyhow!("the capture ran twice"))?)(&effect);
                if kept {
                    let rev = wb.txn_revision;
                    (on_keep.take().ok_or_else(|| anyhow!("the capture ran twice"))?)(wb, &effect, rev)?;
                }
                *slot = Some(effect);
                if !kept {
                    return Err(anyhow::Error::new(Held));
                }
                Ok(Value::Null)
            });
            self.scope_hook = None;
            self.overwrites = None;
            match ran {
                Ok(c) => return Ok((captured.ok_or_else(|| anyhow!("no effect was captured"))?, Some(c))),
                Err(e) if e.downcast_ref::<Held>().is_some() => return Ok((captured.ok_or_else(|| anyhow!("no effect was captured"))?, None)),
                Err(e) if scoped && e.downcast_ref::<ScopeEscaped>().is_some() => continue,
                Err(e) => return Err(e),
            }
        }
        bail!("the change could not be captured")
    }

    /// Preview `op`: its effect, with nothing written.
    pub fn preview_change(&mut self, actor: &str, op: &ChangeOp, sample: usize) -> Result<Effect> {
        let m = Mutation { id: None, op: "preview_change", actor: Some(actor), summary: "preview".into() };
        Ok(self.capture_change(m, op, sample, |_| false, |_, _, _| Ok(()))?.0)
    }

    /// [`Self::preview_change`] for a proposal: the effect with the workbook's key figures
    /// before and after the change, and `valuations` over its diff (docs/GOVERNED_SCALE_PLAN.md
    /// F2, F3). Figures are computed before the change on this connection, outside the
    /// transaction (one that runs out of time is reported as too expensive and not computed
    /// again), and after it inside the transaction. Nothing is written.
    pub fn preview_change_measured(&mut self, actor: &str, op: &ChangeOp, sample: usize, valuations: &[crate::figures::Valuation]) -> Result<Effect> {
        let figures = self.figures_before()?;
        let measures = crate::figures::Measures { figures, valuations: valuations.to_vec() };
        let m = Mutation { id: None, op: "preview_change", actor: Some(actor), summary: "preview".into() };
        Ok(self.capture(m, op, sample, true, Some(&measures), |_| false, |_, _, _| Ok(()))?.0)
    }

    /// [`Self::preview_change`] with whole-table copies (the method scoped captures must equal).
    #[cfg(test)]
    pub(crate) fn preview_change_full(&mut self, actor: &str, op: &ChangeOp, sample: usize) -> Result<Effect> {
        let m = Mutation { id: None, op: "preview_change", actor: Some(actor), summary: "preview".into() };
        Ok(self.capture(m, op, sample, false, None, |_| false, |_, _, _| Ok(()))?.0)
    }

    /// User tables, plus the internal tables a changeset may change.
    fn changeable_tables(&self) -> Result<Vec<String>> {
        let mut t = storage::user_tables(&self.conn)?;
        t.push("_rf_descriptions".to_string());
        Ok(t)
    }

    /// Record each target as it is before the change. `scoped`: copy only what the change can
    /// touch (see [`Scope`]); otherwise copy whole tables. Copies are main-database tables
    /// inside the change's transaction (a transaction writes one database).
    fn snapshot(&mut self, targets: &[String], op: &ChangeOp, scoped: bool) -> Result<Vec<Snap>> {
        let existing = self.changeable_tables()?;
        let mut out = Vec::new();
        for (i, t) in targets.iter().enumerate() {
            let Some(real) = existing.iter().find(|e| e.eq_ignore_ascii_case(t)).cloned() else {
                out.push(Snap { table: t.clone(), scope: Scope::New, before: None, next_id: 0, rows: 0 });
                continue;
            };
            let scope = if !scoped || real.starts_with("_rf_") {
                Scope::Full
            } else {
                match op {
                    ChangeOp::SqlChange { sql, .. } => match self.sql_change_kind(sql) {
                        Ok("insert") => Scope::Append,
                        Ok(_) => Scope::Rows,
                        Err(_) => Scope::Full,
                    },
                    ChangeOp::AppendRows { .. } => Scope::Append,
                    ChangeOp::SourceEdits { .. } => Scope::Rows,
                    // The table exists, so the change makes its table under another name and
                    // leaves this one as it is.
                    ChangeOp::CreateTableFromQuery { .. } | ChangeOp::ImportFile { .. } => Scope::Append,
                    ChangeOp::SetDescriptions { .. } | ChangeOp::Batch { .. } => Scope::Full,
                }
            };
            let copy = format!("_rf_preview_{i}_{}", self.new_id()?);
            let rows = self.conn.query_row(&format!("SELECT count(*) FROM main.{}", ident(&real)), [], |r| r.get::<_, i64>(0))? as u64;
            match scope {
                Scope::Full => {
                    if rows > FULL_SNAPSHOT_MAX_ROWS {
                        bail!(crate::limits::TooLarge(format!(
                            "this change cannot be limited to the rows it touches, and {real:?} has {rows} rows; a preview copies a whole table only up to {FULL_SNAPSHOT_MAX_ROWS} rows. Change it with a plain UPDATE, DELETE or INSERT, or split the table."
                        )));
                    }
                    self.conn.execute_batch(&format!("CREATE TABLE {} AS SELECT * FROM main.{}", ident(&copy), ident(&real)))?;
                    out.push(Snap { table: real, scope, before: Some(copy), next_id: 0, rows });
                }
                Scope::Append | Scope::Rows => {
                    let next_id = storage::table_meta(&self.conn, &real)?.next_id;
                    let before = if scope == Scope::Rows {
                        self.scope_hook = Some(ScopeHook { table: real.clone(), copy: copy.clone(), taken: false });
                        Some(copy)
                    } else {
                        None
                    };
                    out.push(Snap { table: real, scope, before, next_id, rows });
                }
                Scope::New => unreachable!("an existing table is never new"),
            }
        }
        Ok(out)
    }

    /// Called by an `UPDATE` or `DELETE` after its condition was evaluated and before it
    /// writes: while a capture scoped to `table` runs, copy the rows matching `targets` (the
    /// rows the change will touch). Elsewhere it does nothing.
    pub(crate) fn scope_rows(&mut self, table: &str, targets: &str) -> Result<()> {
        let Some(hook) = self.scope_hook.as_mut() else { return Ok(()) };
        if !hook.table.eq_ignore_ascii_case(table) {
            return Ok(());
        }
        if hook.taken {
            bail!("a changeset changes {table:?} once");
        }
        hook.taken = true;
        let copy = hook.copy.clone();
        self.conn.execute_batch(&format!("CREATE TABLE {} AS SELECT * FROM main.{} WHERE {targets}", ident(&copy), ident(table)))?;
        Ok(())
    }

    /// The ids `rows` returns as runs of consecutive ones; empty when they make too many.
    fn runs_of(&self, rows: &str) -> Result<Vec<(i64, i64)>> {
        let mut s = self.conn.prepare(&format!(
            "SELECT min({ID}), max({ID}) FROM (SELECT {ID}, {ID} - row_number() OVER (ORDER BY {ID}) AS run FROM ({rows})) GROUP BY run ORDER BY 1 LIMIT {}",
            MAX_DELETED_RUNS + 1
        ))?;
        let runs = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<duckdb::Result<Vec<_>>>()?;
        Ok(if runs.len() > MAX_DELETED_RUNS { vec![] } else { runs })
    }

    fn drop_snapshots(&mut self, snaps: &[Snap]) -> Result<()> {
        for s in snaps {
            if let Some(c) = &s.before {
                self.conn.execute_batch(&format!("DROP TABLE IF EXISTS {}; DROP TABLE IF EXISTS {};", ident(c), ident(&format!("{c}_after"))))?;
            }
        }
        Ok(())
    }

    fn effect_of(&mut self, snaps: &[Snap], sample: usize, base_revision: u64) -> Result<(Effect, Vec<crate::figures::DiffSource>)> {
        let existing = self.changeable_tables()?;
        let mut effects = Vec::new();
        let mut parts = Vec::new();
        let mut diffs = Vec::new();
        for snap in snaps {
            let t = &snap.table;
            let Some(real) = existing.iter().find(|e| e.eq_ignore_ascii_case(t)).cloned() else {
                // Dropped by the change: only destructive changes do that, and they cannot be proposed.
                bail!("the change removed table {t:?}");
            };
            let cur = format!("main.{}", ident(&real));
            let columns = self.columns_of(&real)?;
            // Who and when differ between preview and apply by design; they are not the effect.
            let x = if real == "_rf_descriptions" { ", updated_at, author" } else { "" };
            let none = format!("SELECT * EXCLUDE ({ORD}{x}) FROM {cur} WHERE false");
            // Inserted rows with their ids, for valuations over the diff.
            let ins_id: String;
            let (ins, del, upd_a, upd_b) = match (snap.scope, &snap.before) {
                (Scope::Full, Some(p)) => {
                    let p = ident(p);
                    ins_id = format!("SELECT * EXCLUDE ({ORD}{x}) FROM {cur} WHERE {ID} NOT IN (SELECT {ID} FROM {p})");
                    (
                        format!("SELECT * EXCLUDE ({ID}, {ORD}{x}) FROM {cur} WHERE {ID} NOT IN (SELECT {ID} FROM {p})"),
                        format!("SELECT * EXCLUDE ({ORD}{x}) FROM {p} WHERE {ID} NOT IN (SELECT {ID} FROM {cur})"),
                        // Both sides ordered by row id, so sample i before and after is the same row.
                        format!("SELECT * EXCLUDE ({ORD}{x}) FROM {cur} WHERE {ID} IN (SELECT {ID} FROM (SELECT * EXCLUDE ({ORD}{x}) FROM {cur} WHERE {ID} IN (SELECT {ID} FROM {p}) EXCEPT SELECT * EXCLUDE ({ORD}{x}) FROM {p})) ORDER BY {ID}"),
                        format!("SELECT * EXCLUDE ({ORD}{x}) FROM {p} WHERE {ID} IN (SELECT {ID} FROM (SELECT * EXCLUDE ({ORD}{x}) FROM {cur} WHERE {ID} IN (SELECT {ID} FROM {p}) EXCEPT SELECT * EXCLUDE ({ORD}{x}) FROM {p})) ORDER BY {ID}"),
                    )
                }
                (Scope::New, _) => {
                    ins_id = format!("SELECT * EXCLUDE ({ORD}{x}) FROM {cur}");
                    (format!("SELECT * EXCLUDE ({ID}, {ORD}{x}) FROM {cur}"), none.clone(), none.clone(), none.clone())
                }
                // Ids are never reused and every new row takes one at or above the counter, so
                // these are exactly the rows not in the table before.
                (Scope::Append, _) => {
                    ins_id = format!("SELECT * EXCLUDE ({ORD}{x}) FROM {cur} WHERE {ID} >= {}", snap.next_id);
                    (format!("SELECT * EXCLUDE ({ID}, {ORD}{x}) FROM {cur} WHERE {ID} >= {}", snap.next_id), none.clone(), none.clone(), none.clone())
                }
                (Scope::Rows, Some(b)) => {
                    ins_id = format!("SELECT * EXCLUDE ({ORD}{x}) FROM {cur} WHERE {ID} >= {}", snap.next_id);
                    // The targeted rows as they are now: the same queries as a whole-table copy,
                    // restricted to the only rows the change can have touched.
                    let a = format!("{b}_after");
                    self.conn.execute_batch(&format!(
                        "CREATE TABLE {} AS SELECT * FROM {cur} WHERE {ID} IN (SELECT {ID} FROM {})",
                        ident(&a),
                        ident(b)
                    ))?;
                    let (b, a) = (ident(b), ident(&a));
                    (
                        format!("SELECT * EXCLUDE ({ID}, {ORD}{x}) FROM {cur} WHERE {ID} >= {}", snap.next_id),
                        format!("SELECT * EXCLUDE ({ORD}{x}) FROM {b} WHERE {ID} NOT IN (SELECT {ID} FROM {a})"),
                        format!("SELECT * EXCLUDE ({ORD}{x}) FROM {a} WHERE {ID} IN (SELECT {ID} FROM (SELECT * EXCLUDE ({ORD}{x}) FROM {a} EXCEPT SELECT * EXCLUDE ({ORD}{x}) FROM {b})) ORDER BY {ID}"),
                        format!("SELECT * EXCLUDE ({ORD}{x}) FROM {b} WHERE {ID} IN (SELECT {ID} FROM (SELECT * EXCLUDE ({ORD}{x}) FROM {a} EXCEPT SELECT * EXCLUDE ({ORD}{x}) FROM {b})) ORDER BY {ID}"),
                    )
                }
                (scope, _) => bail!("internal: a {scope:?} capture of {real:?} has no copy"),
            };
            let count = |q: &str| -> Result<u64> { Ok(self.conn.query_row(&format!("SELECT count(*) FROM ({q})"), [], |r| r.get::<_, i64>(0))? as u64) };
            let digest = |q: &str| -> Result<String> {
                Ok(self.conn.query_row(
                    &format!("SELECT coalesce(sha256(string_agg(h, ',' ORDER BY h)), '') FROM (SELECT md5(CAST(x AS VARCHAR)) AS h FROM ({q}) x)"),
                    [],
                    |r| r.get::<_, String>(0),
                )?)
            };
            let rows = |q: &str| -> Result<Vec<Value>> {
                let mut s = self.conn.prepare(&format!("SELECT CAST(to_json(x) AS VARCHAR) FROM ({q}) x LIMIT {sample}"))?;
                let r = s.query_map([], |r| r.get::<_, String>(0))?;
                r.map(|j| Ok(serde_json::from_str(&j?)?)).collect()
            };
            let (inserted, updated, deleted) = (count(&ins)?, count(&upd_a)?, count(&del)?);
            if matches!(snap.scope, Scope::Append | Scope::Rows) {
                // Rows only come and go as counted: otherwise the change reached beyond its
                // scope, and the capture runs again with a whole-table copy.
                let now = self.conn.query_row(&format!("SELECT count(*) FROM {cur}"), [], |r| r.get::<_, i64>(0))? as u64;
                if now + deleted != snap.rows + inserted {
                    return Err(anyhow::Error::new(ScopeEscaped(real)));
                }
            }
            if self.sample_hook.is_some() {
                // A sampled sign-off draws its rows from exactly this effect (sampling.rs).
                let ins_id = match (snap.scope, &snap.before) {
                    (Scope::Full, Some(p)) => format!("SELECT * EXCLUDE ({ORD}{x}) FROM {cur} WHERE {ID} NOT IN (SELECT {ID} FROM {})", ident(p)),
                    (Scope::New, _) => format!("SELECT * EXCLUDE ({ORD}{x}) FROM {cur}"),
                    _ => format!("SELECT * EXCLUDE ({ORD}{x}) FROM {cur} WHERE {ID} >= {}", snap.next_id),
                };
                crate::sampling::sample_in_capture(&self.conn, &mut self.sample_hook, &real, &ins_id, &upd_a, &upd_b, &del)?;
            }
            let changed_columns = if updated > 0 { self.changed_columns(&real, x, &upd_a, &upd_b)? } else { vec![] };
            let e = TableEffect {
                table: real.clone(),
                created: snap.scope == Scope::New,
                inserted,
                updated,
                deleted,
                columns: columns.clone(),
                changed_columns,
                sample_inserted: rows(&ins)?,
                sample_updated_before: rows(&upd_b)?,
                sample_updated_after: rows(&upd_a)?,
                // In the order the Table keeps them.
                sample_deleted: if deleted == 0 { vec![] } else { rows(&format!("{del} ORDER BY {ORD}"))? },
                deleted_records: if deleted == 0 { vec![] } else { self.runs_of(&del)? },
            };
            parts.push(format!("{real}|{}|{}|{}|{}|{}", columns.join(";"), digest(&ins)?, digest(&del)?, digest(&upd_a)?, digest(&upd_b)?));
            effects.push(e);
            if self.writeback_hook.as_ref().is_some_and(|h| h.spec.table.eq_ignore_ascii_case(&real)) {
                // A change written back to its source: every changed row by key (sources.rs).
                self.collect_writeback(&real, &ins_id, &upd_a, &upd_b, &del)?;
            }
            if !real.starts_with("_rf_") {
                diffs.push(crate::figures::DiffSource { table: real.clone(), old: format!("({upd_b}) UNION ALL ({del})"), new: format!("({upd_a}) UNION ALL ({ins_id})") });
            }
        }
        let mut joined = parts.join("\n");
        // The read proof's root joins the digest inputs: approving the digest approves what the
        // agent read (readproof.rs). Without one, digests are as before.
        if let Some(scope) = &self.read_scope {
            joined.push_str(&format!("\nreads|{}", scope.root));
        }
        let digest: String = self.conn.query_row("SELECT sha256(?)", params![joined], |r| r.get(0))?;
        Ok((Effect { tables: effects, digest, base_revision, checks: vec![], premises: vec![], figures: vec![], valuations: vec![], overwrites: vec![], reads: None, sheet_effect: None }, diffs))
    }

    /// The updated rows before the change and the deleted rows of one captured target, each
    /// with `_rf_id` (read proof: which rows it touched).
    fn touched_queries(&self, snap: &Snap, real: &str) -> Result<(String, String)> {
        let cur = format!("main.{}", ident(real));
        let none = format!("SELECT {ID} FROM {cur} WHERE false");
        Ok(match (snap.scope, &snap.before) {
            (Scope::Full, Some(p)) => {
                let p = ident(p);
                (
                    format!("SELECT {ID} FROM (SELECT * EXCLUDE ({ORD}) FROM {cur} WHERE {ID} IN (SELECT {ID} FROM {p}) EXCEPT SELECT * EXCLUDE ({ORD}) FROM {p})"),
                    format!("SELECT {ID} FROM {p} WHERE {ID} NOT IN (SELECT {ID} FROM {cur})"),
                )
            }
            (Scope::Rows, Some(b)) => {
                let a = ident(&format!("{b}_after"));
                let b = ident(b);
                (
                    format!("SELECT {ID} FROM (SELECT * EXCLUDE ({ORD}) FROM {a} EXCEPT SELECT * EXCLUDE ({ORD}) FROM {b})"),
                    format!("SELECT {ID} FROM {b} WHERE {ID} NOT IN (SELECT {ID} FROM {a})"),
                )
            }
            _ => (none.clone(), none),
        })
    }

    /// Set (or clear) the read proof of the next capture: its root joins the digest inputs,
    /// and with coverage the capture names the rows the change touches that were never read.
    pub fn set_read_scope(&mut self, scope: Option<crate::readproof::ReadScope>) {
        self.read_scope = scope;
    }

    /// Columns whose values differ between the updated rows after (`after`) and before
    /// (`before`), both keyed by row id: one set-based query over the changed rows.
    fn changed_columns(&self, table: &str, x: &str, after: &str, before: &str) -> Result<Vec<String>> {
        let skip: Vec<&str> = x.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
        let mut s = self.conn.prepare(
            "SELECT column_name FROM duckdb_columns() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = ? AND column_name NOT IN ('_rf_id', '_rf_ord') ORDER BY column_index",
        )?;
        let names: Vec<String> = s.query_map(params![table], |r| r.get::<_, String>(0))?.collect::<duckdb::Result<Vec<_>>>()?;
        let names: Vec<String> = names.into_iter().filter(|n| !skip.contains(&n.as_str())).collect();
        if names.is_empty() {
            return Ok(vec![]);
        }
        let flags: Vec<String> = names.iter().map(|n| format!("coalesce(bool_or(a.{c} IS DISTINCT FROM b.{c}), false)", c = ident(n))).collect();
        let sql = format!("SELECT {} FROM ({after}) a JOIN ({before}) b USING ({ID})", flags.join(", "));
        let changed = self.conn.query_row(&sql, [], |r| (0..names.len()).map(|i| r.get::<_, bool>(i)).collect::<duckdb::Result<Vec<bool>>>())?;
        Ok(names.into_iter().zip(changed).filter(|(_, c)| *c).map(|(n, _)| n).collect())
    }

    fn columns_of(&self, table: &str) -> Result<Vec<String>> {
        let mut s = self.conn.prepare(
            "SELECT column_name || ': ' || data_type FROM duckdb_columns() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = ? AND column_name NOT IN ('_rf_id', '_rf_ord') ORDER BY column_index",
        )?;
        let r = s.query_map(params![table], |r| r.get::<_, String>(0))?;
        Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
    }

    // ------------------------------------------------------------- records

    /// Record a previewed change as `pending`. With an `operation_id` already used by the same
    /// proposer, the earlier changeset is returned instead (idempotency).
    pub fn create_changeset(&mut self, n: NewChangeset, effect: &Effect) -> Result<Changeset> {
        if let Some(op) = n.operation_id {
            let found: Option<String> =
                self.conn.query_row("SELECT id FROM _rf_changesets WHERE proposer = ? AND operation_id = ?", params![n.proposer, op], |r| r.get(0)).optional()?;
            if let Some(id) = found {
                return self.changeset(&id)?.ok_or_else(|| anyhow!("changeset {id} vanished"));
            }
        }
        let id = self.new_id()?;
        self.conn.execute(
            &format!("INSERT INTO _rf_changesets ({COLS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'pending', NULL, NULL, NULL, NULL, ?, ?, ?)"),
            params![
                id,
                serde_json::to_string(n.op)?,
                n.title,
                n.rationale,
                n.proposer,
                n.run,
                serde_json::to_string(effect)?,
                serde_json::to_string(n.taint)?,
                n.supersedes,
                n.operation_id,
                storage::now_ms() as i64
            ],
        )?;
        if let Some(prev) = n.supersedes {
            self.conn.execute("UPDATE _rf_changesets SET state = 'withdrawn', reason = 'revised' WHERE id = ? AND state IN ('pending', 'stale')", params![prev])?;
        }
        self.changeset(&id)?.ok_or_else(|| anyhow!("changeset {id} vanished"))
    }

    pub fn changeset(&self, id: &str) -> Result<Option<Changeset>> {
        Ok(self.conn.query_row(&format!("SELECT {COLS} FROM _rf_changesets WHERE id = ?"), params![id], changeset_row).optional()?.map(|(c, _)| c))
    }

    /// Changesets, newest first; `state` filters.
    pub fn changesets(&self, state: Option<&str>, proposer: Option<&str>) -> Result<Vec<Changeset>> {
        changesets(&self.conn, state, proposer)
    }

    /// Move a changeset between states outside an apply: `from` must match (a decision races
    /// with nothing). Returns whether it moved.
    pub fn set_changeset_state(&mut self, id: &str, from: &[&str], to: &str, by: Option<&str>, reason: Option<&str>) -> Result<bool> {
        let from_list = from.iter().map(|s| lit(s)).collect::<Vec<_>>().join(", ");
        let n = self.conn.execute(
            &format!("UPDATE _rf_changesets SET state = ?, decided_by = coalesce(?, decided_by), decided_at = ?, reason = ? WHERE id = ? AND state IN ({from_list})"),
            params![to, by, storage::now_ms() as i64, reason, id],
        )?;
        Ok(n > 0)
    }

    /// Apply a pending changeset as `approver`: run its op again and commit only if the effect
    /// equals the reviewed one. `Ok(Err(reason))`: it went stale and nothing was written.
    pub fn apply_changeset(&mut self, id: &str, approver: &str) -> Result<std::result::Result<(Changeset, Committed), String>> {
        Ok(self.apply_inner(id, approver, None)?.map(|(cs, c, _)| (cs, c)))
    }

    /// [`Self::apply_changeset`] for a change to a linked table that writes back to its source
    /// (docs/GOVERNED_SCALE_PLAN.md E2). The capture collects every row the change writes, by
    /// key ([`crate::sources::WritebackRows`]). Once the effect equals the reviewed one, every
    /// check passes and the changeset is marked applied inside the workbook's transaction,
    /// `commit` writes those rows to the source in one source transaction and commits it; only
    /// then does the workbook commit. So:
    ///
    /// * `commit` fails with [`crate::sources::SourceMoved`] (rows changed at the source): the
    ///   changeset goes `stale` with that reason; nothing is written anywhere (`Ok(Err)`).
    /// * `commit` fails with [`crate::sources::SourceUnavailable`] (the source cannot be
    ///   reached, a lock is held): nothing is written and the changeset stays pending.
    /// * `commit` fails otherwise: the changeset goes `failed`; nothing is written.
    /// * the source committed and the workbook's commit then fails: the changeset goes
    ///   `failed` with a reason that says the source has the change, and the error is
    ///   [`crate::sources::SourceCommitted`], so the server can record it loudly. The next
    ///   refresh brings the source's rows in.
    ///
    /// On success, the record `commit` returned comes back with the changeset; it and the rows
    /// the source returned are kept in the workbook, in the same transaction
    /// ([`Self::writeback_kept`]).
    #[allow(clippy::type_complexity)]
    pub fn apply_changeset_writeback(
        &mut self,
        id: &str,
        approver: &str,
        spec: crate::sources::WritebackSpec,
        commit: Box<dyn FnOnce(&crate::sources::WritebackRows) -> Result<crate::sources::SourceWrite> + '_>,
    ) -> Result<std::result::Result<(Changeset, Committed, Value), String>> {
        self.apply_inner(id, approver, Some((spec, commit)))
    }

    #[allow(clippy::type_complexity)]
    fn apply_inner(
        &mut self,
        id: &str,
        approver: &str,
        writeback: Option<(crate::sources::WritebackSpec, Box<dyn FnOnce(&crate::sources::WritebackRows) -> Result<crate::sources::SourceWrite> + '_>)>,
    ) -> Result<std::result::Result<(Changeset, Committed, Value), String>> {
        let cs = self.changeset(id)?.ok_or_else(|| anyhow!("changeset {id} not found"))?;
        if cs.state != "pending" {
            bail!("this changeset is {}; only a pending one can be applied", cs.state);
        }
        let reviewed = cs.effect.digest.clone();
        let summary = format!("apply changeset {:?} proposed by {}", cs.title, cs.proposer);
        let m = Mutation { id: None, op: "apply_changeset", actor: Some(approver), summary };
        let cid = cs.id.clone();
        let op = cs.op.clone();
        let who = approver.to_string();
        // The cells it sets are the proposing agent's, by this changeset (provenance.rs).
        self.txn_writer = Some((cs.proposer.clone(), Some(cs.id.clone())));
        // The digest was computed with the read proof's root: so is this one.
        self.read_scope = cs.effect.reads.as_ref().map(|r| crate::readproof::ReadScope { root: r.root.clone(), coverage: None });
        let (spec, commit) = match writeback {
            Some((spec, commit)) => (Some(spec), Some(commit)),
            None => (None, None),
        };
        self.set_writeback_capture(spec);
        // What the source commit returned, once the source committed.
        let mut source: Option<Value> = None;
        let slot = &mut source;
        let ran = self.capture_change(m, &cs.op, 50, |e| e.digest == reviewed && e.failed_checks().next().is_none(), move |wb, _e, rev| {
            let n = wb.conn.execute(
                "UPDATE _rf_changesets SET state = 'applied', decided_by = ?, decided_at = ?, applied_revision = ? WHERE id = ? AND state = 'pending'",
                params![who, storage::now_ms() as i64, rev as i64, cid],
            )?;
            if n == 0 {
                bail!("someone else decided this changeset");
            }
            if let ChangeOp::SourceEdits { table, .. } = &op {
                // Exactly what waits now, or nothing: someone may have typed since.
                if serde_json::to_string(&wb.source_edits(table)?)? != serde_json::to_string(&op)? {
                    bail!(crate::Conflict::values("What waits to be sent changed since. Nothing was sent; review it and send it again."));
                }
                if commit.is_none() {
                    bail!(crate::Conflict::values("Write-back is off for this Table. Nothing was sent."));
                }
                wb.drafts_sent(table)?;
            }
            if commit.is_some() {
                wb.step_is_sent();
            }
            if let Some(commit) = commit {
                // Last, so all that is left to fail once the source commits is keeping its
                // record here and the workbook's own commit.
                let rows = wb.take_writeback_rows().ok_or_else(|| anyhow!("internal: the rows this change writes to its source were not collected"))?;
                let written = commit(&rows)?;
                *slot = Some(written.record.clone());
                wb.keep_writeback(&cid, "apply", &written)?;
            }
            Ok(())
        });
        self.txn_writer = None;
        self.read_scope = None;
        self.set_writeback_capture(None);
        match ran {
            Ok((_, Some(c))) => Ok(Ok((self.changeset(id)?.context("changeset vanished")?, c, source.unwrap_or(Value::Null)))),
            Ok((effect, None)) => {
                let reason = stale_reason(&cs.effect, &effect);
                self.set_changeset_state(id, &["pending"], "stale", None, Some(&reason))?;
                Ok(Err(reason))
            }
            Err(e) => {
                if let Some(v) = source {
                    let txid = v.get("transaction").and_then(Value::as_str).map(|t| format!(" in transaction {t}")).unwrap_or_default();
                    let reason = format!(
                        "The change was written to the source{txid}, but the workbook could not record it ({e:#}). The next refresh of the table brings the source's rows in."
                    );
                    let _ = self.set_changeset_state(id, &["pending"], "failed", Some(approver), Some(&reason));
                    return Err(anyhow::Error::new(crate::sources::SourceCommitted { source: v, error: format!("{e:#}") }));
                }
                if let Some(moved) = e.downcast_ref::<crate::sources::SourceMoved>() {
                    let reason = moved.0.clone();
                    self.set_changeset_state(id, &["pending"], "stale", None, Some(&reason))?;
                    return Ok(Err(reason));
                }
                if e.downcast_ref::<crate::sources::SourceUnavailable>().is_some() {
                    // Nothing was written anywhere; it waits to be approved again.
                    return Err(e);
                }
                let reason = sentence(&format!("{e:#}"));
                self.set_changeset_state(id, &["pending"], "failed", Some(approver), Some(&reason))?;
                Err(e)
            }
        }
    }

    /// [`Self::revert_changeset`] for a change that was written back to its source: the same
    /// undo inside one workbook transaction, then `commit` takes the change back at the source
    /// (a compensating change, each row only where it still holds what the change left) and
    /// commits there, then the workbook commits. An error from `commit` takes everything back
    /// (the changeset stays applied); a workbook commit that fails after the source committed
    /// is [`crate::sources::SourceCommitted`].
    pub fn revert_changeset_writeback(&mut self, id: &str, by: &str, commit: Box<dyn FnOnce() -> Result<crate::sources::SourceWrite> + '_>) -> Result<(Changeset, Value)> {
        let cs = self.changeset(id)?.ok_or_else(|| anyhow!("changeset {id} not found"))?;
        let rev = match (cs.state.as_str(), cs.applied_revision) {
            ("applied", Some(r)) => r,
            (s, _) => bail!("this changeset is {s}; only an applied one can be reverted"),
        };
        let m = Mutation { id: None, op: "revert_changeset", actor: Some(by), summary: format!("revert changeset {:?} proposed by {}", cs.title, cs.proposer) };
        let (who, cid) = (by.to_string(), cs.id.clone());
        let mut source: Option<Value> = None;
        let slot = &mut source;
        let ran = self.mutate(m, None, move |wb| {
            wb.undo_in_txn(Some(rev), false)?.ok_or_else(|| anyhow!("this change can no longer be undone"))?;
            let n = wb.conn.execute(
                "UPDATE _rf_changesets SET state = 'reverted', decided_by = ?, decided_at = ?, reason = NULL WHERE id = ? AND state = 'applied'",
                params![who, storage::now_ms() as i64, cid],
            )?;
            if n == 0 {
                bail!("someone else changed this changeset");
            }
            // Last: once the source commits, all that is left is keeping its record here and
            // the workbook's own commit.
            let written = commit()?;
            *slot = Some(written.record.clone());
            wb.keep_writeback(&cid, "revert", &written)?;
            Ok(Value::Null)
        });
        match ran {
            Ok(_) => Ok((self.changeset(id)?.context("changeset vanished")?, source.unwrap_or(Value::Null))),
            Err(e) => match source {
                Some(v) => Err(anyhow::Error::new(crate::sources::SourceCommitted { source: v, error: format!("{e:#}") })),
                None => Err(e),
            },
        }
    }

    /// The three-way plan of taking an applied changeset back now ([`crate::RevertPlan`]): the
    /// rows later work left untouched and, per cell, what it changed since. `key_columns` name
    /// the conflicts' rows by key; `exclude` leaves more rows as they are (rows that moved at
    /// the source the change was written to).
    pub fn changeset_revert_plan(&self, id: &str, key_columns: &[String], exclude: Option<&crate::ExcludeKeys>) -> Result<crate::RevertPlan> {
        let cs = self.changeset(id)?.ok_or_else(|| anyhow!("changeset {id} not found"))?;
        let rev = match (cs.state.as_str(), cs.applied_revision) {
            ("applied", Some(r)) => r,
            (s, _) => bail!("this changeset is {s}; only an applied one can be reverted"),
        };
        self.revert_plan(rev, key_columns, exclude)
    }

    /// Revert by three-way merge: take back only the rows of an applied changeset that later
    /// work left untouched, exactly as in the plan with `digest` (else nothing changes), and
    /// leave the conflicts as they are for a person. The changeset becomes `partly_reverted`
    /// (`reverted` when nothing conflicted), with a reason that counts what was left. `commit`
    /// (a change written back to its source) takes the same rows back at the source, inside
    /// this transaction: it gets the keys (the `key_columns`' text) of the rows left as they
    /// are. A workbook commit that fails after it committed is
    /// [`crate::sources::SourceCommitted`].
    #[allow(clippy::type_complexity)]
    pub fn revert_changeset_partial(
        &mut self,
        id: &str,
        by: &str,
        digest: &str,
        key_columns: &[String],
        exclude: Option<&crate::ExcludeKeys>,
        commit: Option<Box<dyn FnOnce(&[Vec<Option<String>>]) -> Result<crate::sources::SourceWrite> + '_>>,
    ) -> Result<(Changeset, crate::RevertPlan, Option<Value>)> {
        let cs = self.changeset(id)?.ok_or_else(|| anyhow!("changeset {id} not found"))?;
        let rev = match (cs.state.as_str(), cs.applied_revision) {
            ("applied", Some(r)) => r,
            (s, _) => bail!("this changeset is {s}; only an applied one can be reverted"),
        };
        let m = Mutation { id: None, op: "revert_changeset", actor: Some(by), summary: format!("revert the untouched rows of changeset {:?} proposed by {}", cs.title, cs.proposer) };
        let (who, cid) = (by.to_string(), cs.id.clone());
        let mut plan: Option<crate::RevertPlan> = None;
        let mut source: Option<Value> = None;
        let (plan_slot, slot) = (&mut plan, &mut source);
        let ran = self.mutate(m, None, move |wb| {
            let (_, p, kept) = wb.undo_partial_in_txn(rev, key_columns, exclude, digest)?;
            let (state, reason) = if p.conflicted == 0 {
                ("reverted", None)
            } else {
                ("partly_reverted", Some(format!("Reverted where later work had not touched it: {} of {} rows taken back; {} rows with {} conflicting cells were left as they are.", p.untouched, p.rows, p.conflicted, p.conflicts_total)))
            };
            let n = wb.conn.execute(
                "UPDATE _rf_changesets SET state = ?, decided_by = ?, decided_at = ?, reason = ? WHERE id = ? AND state = 'applied'",
                params![state, who, storage::now_ms() as i64, reason, cid],
            )?;
            if n == 0 {
                bail!("someone else changed this changeset");
            }
            *plan_slot = Some(p);
            // Last: once the source commits, all that is left is keeping its record here and
            // the workbook's own commit.
            if let Some(commit) = commit {
                let written = commit(&kept)?;
                *slot = Some(written.record.clone());
                wb.keep_writeback(&cid, "revert", &written)?;
            }
            Ok(Value::Null)
        });
        match ran {
            Ok(_) => Ok((self.changeset(id)?.context("changeset vanished")?, plan.context("no plan")?, source)),
            Err(e) => match source {
                Some(v) => Err(anyhow::Error::new(crate::sources::SourceCommitted { source: v, error: format!("{e:#}") })),
                None => Err(e),
            },
        }
    }

    /// Take back an applied changeset through the table undo rules (refused when later work
    /// touched the same rows).
    pub fn revert_changeset(&mut self, id: &str, by: &str) -> Result<Changeset> {
        let cs = self.changeset(id)?.ok_or_else(|| anyhow!("changeset {id} not found"))?;
        let rev = match (cs.state.as_str(), cs.applied_revision) {
            ("applied", Some(r)) => r,
            (s, _) => bail!("this changeset is {s}; only an applied one can be reverted"),
        };
        self.acting_as(by, |wb| wb.undo_change(Some(rev), false))?.ok_or_else(|| anyhow!("this change can no longer be undone"))?;
        self.set_changeset_state(id, &["applied"], "reverted", Some(by), None)?;
        self.changeset(id)?.context("changeset vanished")
    }
}

/// Why an apply found a different effect than the reviewed one, or a check that fails.
fn stale_reason(reviewed: &Effect, now: &Effect) -> String {
    if reviewed.digest == now.digest {
        let failed: Vec<String> = now
            .failed_checks()
            .map(|c| match (&c.error, &c.message) {
                (Some(e), _) => format!("{:?} could not run ({e})", c.name),
                (None, Some(m)) => format!("{:?} fails: {m}", c.name),
                (None, None) => format!("{:?} fails", c.name),
            })
            .collect();
        if !failed.is_empty() {
            return format!("Nothing was written: with this change, the check {}. Fix the data or the check, then propose it again.", failed.join("; the check "));
        }
    }
    let mut why = Vec::new();
    for (a, b) in reviewed.tables.iter().zip(now.tables.iter()) {
        if (a.inserted, a.updated, a.deleted) != (b.inserted, b.updated, b.deleted) {
            why.push(format!(
                "{}: reviewed +{} ~{} -{}, now +{} ~{} -{}",
                a.table, a.inserted, a.updated, a.deleted, b.inserted, b.updated, b.deleted
            ));
        } else if a.columns != b.columns {
            why.push(format!("{}: its columns changed", a.table));
        } else {
            why.push(format!("{}: the rows it touches changed", a.table));
        }
    }
    if why.is_empty() {
        why.push("the data moved since the preview".into());
    }
    format!("The data changed since it was reviewed ({}); preview it again.", why.join("; "))
}

/// A reason people read: a sentence that starts with a capital letter.
fn sentence(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) if f.is_lowercase() => f.to_uppercase().chain(c).collect(),
        _ => s.to_string(),
    }
}

/// A summary for listings and receipts.
pub fn effect_summary(e: &Effect) -> Value {
    json!(e.tables.iter().map(|t| json!({ "table": t.table, "created": t.created, "inserted": t.inserted, "updated": t.updated, "deleted": t.deleted })).collect::<Vec<_>>())
}
