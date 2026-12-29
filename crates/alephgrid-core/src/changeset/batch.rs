//! Changes an agent makes to the workbook itself: cells, formats, sheets, columns, views,
//! charts, summaries ([`ChangeOp::Batch`]).
//!
//! A batch runs inside one transaction and is **measured there** ([`SheetEffect`]): which
//! filled cells now hold something else, which rows, columns, sheets and charts are gone, and
//! whether all of it can be undone as one step. The numbers come from what the batch did, never
//! from what the call says. The caller then decides, still inside the transaction, whether the
//! batch commits or is taken back ([`Workbook::change_by_agent`]; the server's policy is
//! `governance/direct.rs`).
//!
//! The sheet engine keeps its model in memory, so it does not roll back with the database: a
//! batch that is taken back has its model loaded again from the stored bytes
//! (`Workbook::run_mutation`), and readers wait until that is done.
//!
//! A batch that waits is stored with the digest of what it found and what it left. Applying it
//! runs it again and commits only when the digest is the same, as for every other change.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{anyhow, bail, Result};
use duckdb::{params, OptionalExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

use super::{Changeset, Effect, Held, Scope, Snap, TableEffect};
use crate::limits::{self, TooLarge};
use crate::sheets::{column_name, CellArea, SheetInput, StylePatch};
use crate::sheettables::SheetTable;
use crate::sql::ident;
use crate::storage::{self, ID};
use crate::workbook::{Committed, Mutation, Workbook};
use crate::{ChartOptions, ChartSource, Filter, FormulaLanguage, Kind, PastedCell, SheetChart, SortKey};

/// Most operations in one batch.
pub const MAX_BATCH_OPS: usize = 20;
/// Most cells one operation writes or formats.
pub const MAX_BATCH_CELLS: u64 = 100_000;
/// Most filled cells a deletion reads to say what it removes.
const MAX_DELETED_CELLS: usize = 200_000;
/// Cells kept before and after, for people to look at.
const SAMPLES: usize = 50;
/// Cells of a summary that are formulas; a larger one holds values.
const MAX_LIVE_CELLS: usize = 120;
/// Own steps kept per agent connection.
const OWN_STEPS: usize = 200;

/// A cell and what is typed into it: `42`, `hello`, `=SUM(A1:A9)`. Empty clears it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct CellWrite {
    /// Zero-based, as everywhere in the protocol. In a Table, row 0 is the header.
    #[ts(type = "number")]
    pub row: u64,
    pub column: u32,
    pub value: String,
}

/// What changes in a chart; a field left out stays.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(optional_fields)]
pub struct ChartPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<CellArea>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<ChartOptions>,
}

/// One change to the workbook. Sheets and Tables go by name, so a waiting change means the
/// same thing when tabs were moved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SheetOp {
    /// Type into cells: ordinary ones, and cells of a Table (the row after its last record adds
    /// a record).
    WriteCells { sheet: String, cells: Vec<CellWrite> },
    /// Format ordinary cells.
    Format { sheet: String, area: CellArea, style: StylePatch },
    AddSheet { name: String },
    /// Add a column to a Table: of values (`sql_type`), or calculated for every record.
    AddColumn {
        table: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        sql_type: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        formula: Option<String>,
    },
    /// Set the sort and filters everyone sees a Table with.
    SetView { table: String, sort: Vec<SortKey>, filters: Vec<Filter> },
    CreateChart { sheet: String, chart: SheetChart },
    UpdateChart { sheet: String, chart: String, set: ChartPatch },
    /// Group a Table and place the result: on a new sheet, or at a cell of an open one.
    CreateSummary {
        source: ChartSource,
        /// The title over the summary, and the name of the new sheet.
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        sheet: Option<String>,
        #[serde(default)]
        row: u32,
        #[serde(default)]
        column: u32,
    },
    /// Delete records of a Table by their place in it (0 is the first record shown).
    DeleteRecords {
        table: String,
        #[ts(type = "number")]
        row: u64,
        #[ts(type = "number")]
        count: u64,
    },
    /// Delete rows of ordinary cells.
    DeleteRows { sheet: String, row: u32, count: u32 },
    /// Delete a column of a Table.
    DeleteColumn { table: String, column: String },
    /// Delete columns of ordinary cells.
    DeleteColumns { sheet: String, column: u32, count: u32 },
    DeleteSheet { sheet: String },
}

/// One cell before and after a batch, as its editor shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct CellSample {
    pub sheet: String,
    /// `B7`.
    pub cell: String,
    pub before: String,
    pub after: String,
}

/// Where a batch changed something: a sheet and, when there is one, a range on it (`B2:D9`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct EffectPlace {
    pub sheet: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub range: Option<String>,
    /// The sheet by its stable id, to find it after a rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(skip)]
    pub sheet_id: Option<u32>,
    /// Cells of a Table: which one, its columns by name and, for few records, their ids. The
    /// range is worked out from these again when the place is read (`places.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(skip)]
    pub table: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(skip)]
    pub columns: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(skip)]
    pub records: Vec<i64>,
}

/// What a batch did to the workbook, counted inside its transaction.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(default)]
pub struct SheetEffect {
    /// Cells that hold something else than before.
    #[ts(type = "number")]
    pub cells: u64,
    /// Of those, the ones that were filled (cleared cells included).
    #[ts(type = "number")]
    pub overwritten: u64,
    /// Cells whose format was set.
    #[ts(type = "number")]
    pub formatted: u64,
    /// Records added to Tables.
    #[ts(type = "number")]
    pub rows_added: u64,
    #[ts(type = "number")]
    pub rows_deleted: u64,
    #[ts(type = "number")]
    pub columns_deleted: u64,
    #[ts(type = "number")]
    pub sheets_deleted: u64,
    #[ts(type = "number")]
    pub charts_deleted: u64,
    /// In words, to list: what was added, changed and deleted.
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub deleted: Vec<String>,
    /// Why it could not be undone as one step; absent when it can.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub not_undoable: Option<String>,
    pub places: Vec<EffectPlace>,
    /// The first changed cells.
    pub samples: Vec<CellSample>,
}

impl SheetEffect {
    /// Whether anything is deleted.
    pub fn deletes(&self) -> bool {
        self.rows_deleted + self.columns_deleted + self.sheets_deleted + self.charts_deleted > 0 || !self.deleted.is_empty()
    }

    /// Whether the batch changed nothing at all.
    pub fn is_empty(&self) -> bool {
        self.cells + self.formatted + self.rows_added == 0 && !self.deletes() && self.added.is_empty() && self.changed.is_empty()
    }

    fn place(&mut self, sheet: &str, range: Option<String>) {
        self.place_at(EffectPlace { sheet: sheet.to_string(), range, sheet_id: None, table: None, columns: vec![], records: vec![] });
    }

    fn place_at(&mut self, p: EffectPlace) {
        if !self.places.contains(&p) && self.places.len() < MAX_BATCH_OPS * 4 {
            self.places.push(p);
        }
    }

    fn sample(&mut self, sheet: &str, row: u64, column: u32, before: &str, after: &str) {
        if self.samples.len() < SAMPLES {
            let clip = |s: &str| if s.chars().count() > 200 { s.chars().take(200).chain(['…']).collect() } else { s.to_string() };
            self.samples.push(CellSample { sheet: sheet.to_string(), cell: address(row, column), before: clip(before), after: clip(after) });
        }
    }
}

/// What a cell holds: its input, whether anything is there, and its [`number_apart`].
type CellNow = (String, bool, Option<f64>);

/// The number in a cell whose editor shows `input`, when that text gives another one, or none,
/// in a cell without a format.
fn number_apart(sheets: &crate::sheets::Sheets, index: u32, row: u32, column: u32, input: &str) -> Result<Option<f64>> {
    if input.is_empty() || input.starts_with(['=', '\'']) {
        return Ok(None);
    }
    let plain = crate::sheetrules::typed_number(input, false);
    Ok(sheets.held(index, row, column)?.number().filter(|n| plain.is_none_or(|p| (p - n).abs() > n.abs() * 1e-12)))
}

/// Cells of a deleted block, so ordered that the first few come from different columns and
/// different rows: the first cell of the first column, the second of the second, and so on.
fn spread(cells: &[(u32, u32, String)]) -> Vec<&(u32, u32, String)> {
    let mut columns: BTreeMap<u32, Vec<&(u32, u32, String)>> = BTreeMap::new();
    for c in cells {
        columns.entry(c.1).or_default().push(c);
    }
    let columns: Vec<_> = columns.into_values().collect();
    let turns = columns.iter().map(Vec::len).max().unwrap_or(0).min(SAMPLES);
    let mut out = Vec::new();
    for turn in 0..turns {
        for (i, c) in columns.iter().enumerate().take(SAMPLES) {
            // Shorter columns start again from their top, once.
            if turn < c.len() {
                out.push(c[(i + turn) % c.len()]);
            }
        }
    }
    out
}

/// A batch to run for an agent ([`Workbook::change_by_agent`]).
pub struct AgentChange<'a> {
    pub ops: &'a [SheetOp],
    /// Run at most once: a change with this id that committed is not made again.
    pub id: Option<&'a str>,
    /// The person the agent works for: the step is in their undo.
    pub actor: &'a str,
    /// The agent as rows and changesets name it (`agent:<connection>`).
    pub writer: &'a str,
    /// The agent as people read it.
    pub agent: &'a str,
    pub run: Option<&'a str>,
    pub label: &'a str,
    pub summary: String,
    /// What its run read that may carry instructions: kept with the step.
    pub taint: &'a [String],
}

/// What is collected while a batch runs.
#[derive(Default)]
struct Tally {
    effect: SheetEffect,
    /// Digest lines: what each operation found and left.
    parts: Vec<String>,
    /// Tables whose records it changes, as they were.
    snaps: Vec<Snap>,
    /// Tables it changes otherwise (a column, the view).
    tables: Vec<TableEffect>,
    named: BTreeSet<String>,
}

impl Tally {
    /// A batch changes each Table once: positions and columns read before the first change
    /// would mean something else in the second.
    fn once(&mut self, table: &str) -> Result<()> {
        if !self.named.insert(table.to_string()) {
            bail!("one batch changes table {table:?} once; send the second change on its own");
        }
        Ok(())
    }

    fn part(&mut self, line: impl Serialize) -> Result<()> {
        self.parts.push(serde_json::to_string(&line)?);
        Ok(())
    }
}

fn address(row: u64, column: u32) -> String {
    format!("{}{}", column_name(column), row + 1)
}

fn range(r0: u64, c0: u32, r1: u64, c1: u32) -> String {
    if (r0, c0) == (r1, c1) { address(r0, c0) } else { format!("{}:{}", address(r0, c0), address(r1, c1)) }
}

fn counted(n: u64, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// The smallest rectangle around `cells`.
fn around(cells: impl Iterator<Item = (u64, u32)>) -> Option<String> {
    let b = cells.fold(None, |b: Option<(u64, u32, u64, u32)>, (r, c)| {
        Some(b.map_or((r, c, r, c), |(r0, c0, r1, c1)| (r0.min(r), c0.min(c), r1.max(r), c1.max(c))))
    })?;
    Some(range(b.0, b.1, b.2, b.3))
}

fn id_list(ids: &[i64]) -> String {
    ids.iter().map(i64::to_string).collect::<Vec<_>>().join(", ")
}

impl SheetOp {
    /// Tables whose records it reads by position: their view is built before the transaction
    /// (building it writes the scratch database).
    fn needs_view(&self) -> Option<Need<'_>> {
        match self {
            SheetOp::WriteCells { sheet, .. } => Some(Need::Sheet(sheet)),
            SheetOp::DeleteRecords { table, .. } => Some(Need::Table(table)),
            _ => None,
        }
    }
}

enum Need<'a> {
    Sheet(&'a str),
    Table(&'a str),
}

impl Workbook {
    /// Run a batch for an agent as one change and one step. `decide` sees what it did, inside
    /// its transaction, and says whether it commits; what it stores is part of the change.
    /// Returns the effect (none for a repeated id: nothing ran) and the commit, if there was one.
    pub fn change_by_agent(&mut self, c: AgentChange, decide: impl FnOnce(&mut Self, &Effect, u64) -> Result<bool>) -> Result<(Option<Effect>, Option<Committed>)> {
        let m = Mutation { id: c.id, op: "agent_change", actor: Some(c.actor), summary: c.summary };
        let before = self.txn_writer.replace((c.writer.to_string(), None));
        let ops = c.ops;
        let out = self.labelled(Some(c.label), |wb| wb.by_agent(c.agent, c.run, |wb| wb.capture_batch(m, ops, SAMPLES, None, c.taint, decide)));
        self.txn_writer = before;
        out
    }

    /// Run `ops` as mutation `m`, measure what they did, and commit only when `decide` says so.
    pub(super) fn capture_batch(
        &mut self,
        m: Mutation,
        ops: &[SheetOp],
        sample: usize,
        measures: Option<&crate::figures::Measures>,
        taint: &[String],
        decide: impl FnOnce(&mut Self, &Effect, u64) -> Result<bool>,
    ) -> Result<(Option<Effect>, Option<Committed>)> {
        if ops.is_empty() {
            bail!("there is nothing to change");
        }
        if ops.len() > MAX_BATCH_OPS {
            bail!(TooLarge(format!("a batch has at most {MAX_BATCH_OPS} changes")));
        }
        let base_revision = storage::revision(&self.conn)?;
        for table in self.positioned_tables(ops)? {
            let entry = self.shared.table_view(&table);
            self.db().materialize(&entry)?;
        }
        let mut captured: Option<Effect> = None;
        let slot = &mut captured;
        let ran = self.mutate(m, None, move |wb| {
            wb.overwrites = Some(Vec::new());
            let mut t = Tally::default();
            for op in ops {
                wb.run_sheet_op(op, &mut t)?;
            }
            let (mut effect, diffs) = wb.effect_of(&t.snaps, sample, base_revision)?;
            // Rows it changes that no read of its run returned (read proof).
            if let Some(scope) = wb.read_scope.clone() {
                let mut unread = Vec::new();
                if scope.coverage.is_some() {
                    for (snap, e) in t.snaps.iter().zip(effect.tables.iter()).filter(|(_, e)| e.updated + e.deleted > 0) {
                        let (upd_b, del) = wb.touched_queries(snap, &e.table)?;
                        unread.extend(crate::readproof::unread_in_capture(&wb.conn, &scope, &e.table, &upd_b, &del)?);
                    }
                }
                effect.reads = Some(crate::readproof::ReadProof { root: scope.root.clone(), unread, ..Default::default() });
            }
            effect.overwrites = wb.overwrites.take().unwrap_or_default();
            if measures.is_none() {
                wb.drop_snapshots(&t.snaps)?;
            }
            effect.tables.append(&mut t.tables);
            let lines = format!("{}\n{}", effect.digest, t.parts.join("\n"));
            effect.digest = wb.conn.query_row("SELECT sha256(?)", params![lines], |r| r.get(0))?;
            t.effect.not_undoable = wb.step_blocked();
            effect.sheet_effect = Some(t.effect);
            let checks = wb.checks()?;
            effect.checks = wb.eval_checks(&checks);
            if let Some(ms) = measures {
                let healthy = effect.checks.iter().all(|c| c.error.is_none());
                effect.valuations = wb.eval_valuations(&diffs, &ms.valuations, healthy);
                let healthy = healthy && effect.valuations.iter().all(|v| v.error.is_none());
                effect.figures = wb.figures_after(&ms.figures, healthy);
            }
            let rev = wb.txn_revision;
            let kept = decide(wb, &effect, rev)?;
            let mut short = effect.sheet_effect.clone().unwrap_or_default();
            short.samples.clear();
            *slot = Some(effect);
            if !kept {
                return Err(anyhow::Error::new(Held));
            }
            let mut result = json!({ "step": rev, "sheet_effect": short });
            if !taint.is_empty() {
                result["taint"] = json!(taint);
            }
            Ok(result)
        });
        self.overwrites = None;
        match ran {
            Ok(c) => Ok((captured, Some(c))),
            Err(e) if e.downcast_ref::<Held>().is_some() => Ok((captured, None)),
            Err(e) => Err(e),
        }
    }

    fn positioned_tables(&self, ops: &[SheetOp]) -> Result<BTreeSet<String>> {
        let mut out = BTreeSet::new();
        for op in ops {
            match op.needs_view() {
                Some(Need::Table(t)) => {
                    out.insert(self.existing_table(t)?);
                }
                // The sheet may be one this batch adds.
                Some(Need::Sheet(s)) => {
                    if let Ok((index, _)) = self.sheet_named(s) {
                        out.extend(self.sheet_tables(Some(index))?.into_iter().map(|t| t.table));
                    }
                }
                None => {}
            }
        }
        Ok(out)
    }

    /// The sheet called `name` (letter case ignored): its index and its name as written.
    pub fn sheet_named(&self, name: &str) -> Result<(u32, String)> {
        let list = self.sheets().list();
        list.into_iter().find(|s| s.name.to_lowercase() == name.trim().to_lowercase()).map(|s| (s.index, s.name)).ok_or_else(|| anyhow!("there is no sheet named {name:?} in this workbook"))
    }

    fn run_sheet_op(&mut self, op: &SheetOp, t: &mut Tally) -> Result<()> {
        match op {
            SheetOp::WriteCells { sheet, cells } => self.batch_write(sheet, cells, t),
            SheetOp::Format { sheet, area, style } => self.batch_format(sheet, area, style, t),
            SheetOp::AddSheet { name } => {
                if name.trim().is_empty() {
                    bail!("give the sheet a name");
                }
                let made = self.create_sheet_undoable(name)?.name;
                t.effect.added.push(format!("sheet “{made}”"));
                t.effect.place(&made, None);
                t.part(("add_sheet", made))
            }
            SheetOp::AddColumn { table, name, sql_type, formula } => self.batch_add_column(table, name, sql_type.as_deref(), formula.as_deref(), t),
            SheetOp::SetView { table, sort, filters } => self.batch_view(table, sort, filters, t),
            SheetOp::CreateChart { sheet, chart } => {
                let (index, name) = self.sheet_named(sheet)?;
                let mut charts = self.sheet_charts(index)?;
                if charts.iter().any(|c| c.chart == chart.chart) {
                    bail!("sheet {name:?} has a chart {:?} already; change it instead", chart.chart);
                }
                charts.push(chart.clone());
                self.set_sheet_charts(index, charts)?;
                t.effect.added.push(if chart.title.is_empty() { format!("a {} chart on “{name}”", chart.kind) } else { format!("chart “{}” on “{name}”", chart.title) });
                t.effect.place(&name, Some(address(chart.row as u64, chart.column)));
                t.part(("create_chart", name, chart))
            }
            SheetOp::UpdateChart { sheet, chart, set } => {
                let (index, name) = self.sheet_named(sheet)?;
                let mut charts = self.sheet_charts(index)?;
                let c = charts.iter_mut().find(|c| c.chart == *chart).ok_or_else(|| anyhow!("sheet {name:?} has no chart {chart:?}"))?;
                let before = c.clone();
                set.apply(c);
                let after = c.clone();
                if before != after {
                    self.set_sheet_charts(index, charts)?;
                    t.effect.changed.push(if after.title.is_empty() { format!("a chart on “{name}”") } else { format!("chart “{}” on “{name}”", after.title) });
                    t.effect.place(&name, Some(address(after.row as u64, after.column)));
                }
                t.part(("update_chart", name, before, after))
            }
            SheetOp::CreateSummary { source, title, sheet, row, column } => self.batch_summary(source, title, sheet.as_deref(), *row, *column, t),
            SheetOp::DeleteRecords { table, row, count } => self.batch_delete_records(table, *row, *count, t),
            SheetOp::DeleteRows { sheet, row, count } => {
                let (index, name) = self.sheet_named(sheet)?;
                let (rows, columns) = self.sheets().used(index)?;
                let end = row.saturating_add(*count);
                let gone = self.filled_in(index, *row, end.min(rows), 0, columns, true)?;
                let before = self.comments(index)?;
                self.with_sheets(|s| s.delete_rows(index, *row, *count))?;
                self.shift_comments(index, crate::comments::Axis::Rows, *row, -(*count as i64))?;
                self.note_comment_step(vec![(index, before)])?;
                t.effect.rows_deleted += *count as u64;
                let place = format!("{}:{end}", row + 1);
                t.effect.deleted.push(format!("rows {place} of “{name}” ({})", counted(gone.len() as u64, "filled cell")));
                self.tally_gone(&name, place, gone, "delete_rows", t)
            }
            SheetOp::DeleteColumns { sheet, column, count } => {
                let (index, name) = self.sheet_named(sheet)?;
                let (rows, _) = self.sheets().used(index)?;
                let end = column.saturating_add(*count);
                let gone = self.filled_in(index, 0, rows, *column, end, false)?;
                let before = self.comments(index)?;
                self.change_sheet_columns(index, *column, -(*count as i64))?;
                self.shift_comments(index, crate::comments::Axis::Columns, *column, -(*count as i64))?;
                self.note_comment_step(vec![(index, before)])?;
                t.effect.columns_deleted += *count as u64;
                let place = format!("{}:{}", column_name(*column), column_name(end.saturating_sub(1)));
                t.effect.deleted.push(format!("columns {place} of “{name}” ({})", counted(gone.len() as u64, "filled cell")));
                self.tally_gone(&name, place, gone, "delete_columns", t)
            }
            SheetOp::DeleteColumn { table, column } => {
                let table = self.existing_table(table)?;
                t.once(&table)?;
                let home = self.placed(&table)?;
                let name = self.columns(&table)?.into_iter().find(|c| c.name.eq_ignore_ascii_case(column)).map(|c| c.name).ok_or_else(|| anyhow!("table {table:?} has no column {column:?}"))?;
                let columns = self.columns_of(&table)?;
                // What it holds, so that an approval is of these values.
                let held: Option<String> = if columns.iter().any(|c| c.starts_with(&format!("{name}: "))) {
                    let c = ident(&name);
                    self.conn.query_row(
                        &format!("SELECT CAST(count({c}) AS VARCHAR) || '|' || CAST(coalesce(bit_xor(hash({ID}, {c})), 0) AS VARCHAR) || '|' || CAST(coalesce(sum(CAST(hash({c}, {ID}) AS HUGEINT)), 0) AS VARCHAR) FROM main.{}", ident(&table)),
                        [],
                        |r| r.get(0),
                    )?
                } else {
                    None
                };
                let formula = self.formulas(&table)?.into_iter().find(|(n, _)| *n == name).map(|(_, f)| f);
                self.drop_column(&table, &name)?;
                t.effect.columns_deleted += 1;
                t.effect.deleted.push(format!("column “{name}” of “{table}”"));
                let sheet = self.sheet_name(home.sheet)?;
                let at = home.shown_columns().iter().position(|c| *c == name).map(|i| column_name(home.column + i as u32));
                t.effect.place_at(EffectPlace { sheet, range: at.map(|c| format!("{c}:{c}")), sheet_id: Some(home.sheet_id), table: Some(table.clone()), columns: vec![name.clone()], records: vec![] });
                t.tables.push(self.structure_effect(&table, vec![name.clone()])?);
                t.part(("delete_column", table, name, columns, held, formula))
            }
            SheetOp::DeleteSheet { sheet } => {
                let (index, name) = self.sheet_named(sheet)?;
                if let Some(home) = self.sheet_tables(Some(index))?.first() {
                    bail!("sheet {name:?} holds table {:?}; only a person deletes a Table", home.table);
                }
                let (rows, columns) = self.sheets().used(index)?;
                let gone = self.filled_in(index, 0, rows, 0, columns, false)?;
                let charts = self.sheet_charts(index)?;
                self.delete_sheet(index)?;
                t.effect.sheets_deleted += 1;
                t.effect.charts_deleted += charts.len() as u64;
                t.effect.deleted.push(format!("sheet “{name}” ({})", counted(gone.len() as u64, "filled cell")));
                t.part(("charts", &charts))?;
                self.tally_gone(&name, range(0, 0, rows.max(1) as u64 - 1, columns.max(1) - 1), gone, "delete_sheet", t)
            }
        }
    }

    fn sheet_name(&self, index: u32) -> Result<String> {
        self.sheets().name_of(index)
    }

    /// The effect on a Table whose rows stay: a column came or went, or its view changed. Rules
    /// about the Table and the column read it.
    fn structure_effect(&self, table: &str, changed_columns: Vec<String>) -> Result<TableEffect> {
        Ok(TableEffect {
            table: table.to_string(),
            created: false,
            inserted: 0,
            updated: 0,
            deleted: 0,
            columns: self.columns_of(table)?,
            changed_columns,
            sample_inserted: vec![],
            sample_updated_before: vec![],
            sample_updated_after: vec![],
            sample_deleted: vec![],
            deleted_records: vec![],
        })
    }

    /// The filled cells of a part of a sheet, with their input. `beside`: leave out the columns
    /// Tables own (deleting ordinary rows does not touch them).
    fn filled_in(&self, index: u32, r0: u32, r1: u32, c0: u32, c1: u32, beside: bool) -> Result<Vec<(u32, u32, String)>> {
        let owned = if beside { self.table_spans(index)? } else { vec![] };
        let sheets = self.sheets();
        let mut out = Vec::new();
        for r in r0..r1 {
            for c in sheets.filled_columns(index, r)?.into_iter().filter(|c| *c >= c0 && *c < c1 && !owned.iter().any(|(_, a, b)| c >= a && c < b)) {
                if out.len() >= MAX_DELETED_CELLS {
                    bail!(TooLarge(format!("this would delete more than {MAX_DELETED_CELLS} filled cells at once; delete them in parts")));
                }
                out.push((r, c, sheets.cell_detail(index, r, c)?.input));
            }
        }
        Ok(out)
    }

    fn tally_gone(&mut self, sheet: &str, place: String, gone: Vec<(u32, u32, String)>, what: &str, t: &mut Tally) -> Result<()> {
        for (r, c, input) in spread(&gone).into_iter().take(SAMPLES) {
            t.effect.sample(sheet, *r as u64, *c, input, "");
        }
        t.part((what, sheet, &place, gone))?;
        t.effect.place(sheet, Some(place));
        Ok(())
    }

    /// What ordinary cells hold: their input, whether anything is there (a result spilled
    /// from another cell counts), and their [`number_apart`].
    fn cells_now(&self, index: u32, at: &[(u32, u32)]) -> Result<Vec<CellNow>> {
        let sheets = self.sheets();
        at.iter()
            .map(|(r, c)| {
                let d = sheets.cell_detail(index, *r, *c)?;
                let filled = !d.input.is_empty() || !d.display.is_empty();
                let apart = number_apart(&sheets, index, *r, *c, &d.input)?;
                Ok((d.input, filled, apart))
            })
            .collect()
    }

    /// Count what became of ordinary cells that held `before`.
    fn tally_cells(&self, index: u32, name: &str, at: &[(u32, u32)], before: &[CellNow], t: &mut Tally) -> Result<()> {
        let after = self.cells_now(index, at)?;
        for (((r, c), (was, filled, had)), (now, _, has)) in at.iter().zip(before).zip(&after) {
            // The editor does not always say what is in the cell: `26:24` is a text, or 1.1 where
            // hours are counted, and `4/1/27` is one of two days.
            if was != now || had != has {
                t.effect.cells += 1;
                t.effect.overwritten += *filled as u64;
                t.effect.sample(name, *r as u64, *c, was, now);
            }
            t.part(("cell", name, r, c, was, now))?;
            if let Some(n) = has {
                t.part(("number", name, r, c, n.to_string()))?;
            }
        }
        t.effect.place(name, around(at.iter().map(|(r, c)| (*r as u64, *c))));
        Ok(())
    }

    fn batch_write(&mut self, sheet: &str, cells: &[CellWrite], t: &mut Tally) -> Result<()> {
        if cells.is_empty() {
            bail!("name at least one cell to write");
        }
        if cells.len() as u64 > MAX_BATCH_CELLS {
            bail!(TooLarge(format!("one change writes at most {MAX_BATCH_CELLS} cells; {} were sent", cells.len())));
        }
        let (index, name) = self.sheet_named(sheet)?;
        let tables = self.sheet_tables(Some(index))?;
        let mut seen = BTreeSet::new();
        let mut plain: Vec<SheetInput> = Vec::new();
        let mut inside: BTreeMap<usize, Vec<&CellWrite>> = BTreeMap::new();
        for c in cells {
            if !seen.insert((c.row, c.column)) {
                bail!("cell {} is written twice", address(c.row, c.column));
            }
            match tables.iter().position(|home| home.covers(c.column)) {
                Some(i) => inside.entry(i).or_default().push(c),
                None => {
                    if c.row >= crate::sheets::MAX_ROWS as u64 || c.column >= crate::sheets::MAX_COLUMNS {
                        bail!("{} is outside the sheet", address(c.row, c.column));
                    }
                    plain.push(SheetInput { row: c.row as u32, column: c.column, value: c.value.clone(), base: None });
                }
            }
        }
        for (i, writes) in inside {
            self.batch_write_records(&name, &tables[i], &writes, t)?;
        }
        if !plain.is_empty() {
            let at: Vec<(u32, u32)> = plain.iter().map(|i| (i.row, i.column)).collect();
            let before = self.cells_now(index, &at)?;
            self.check_sheet_inputs(index, &plain)?;
            self.set_sheet_cells(index, &plain)?;
            self.tally_cells(index, &name, &at, &before, t)?;
        }
        Ok(())
    }

    /// Copy the records `ids` of a table as they are now, to compare with after the change.
    fn snap_records(&mut self, table: &str, ids: &[i64]) -> Result<Snap> {
        let copy = format!("_rf_preview_{}", self.new_id()?);
        let rows = self.conn.query_row(&format!("SELECT count(*) FROM main.{}", ident(table)), [], |r| r.get::<_, i64>(0))? as u64;
        let next_id = storage::table_meta(&self.conn, table)?.next_id;
        let which = if ids.is_empty() { "false".to_string() } else { format!("{ID} IN ({})", id_list(ids)) };
        self.conn.execute_batch(&format!("CREATE TABLE main.{} AS SELECT * FROM main.{} WHERE {which}", ident(&copy), ident(table)))?;
        Ok(Snap { table: table.to_string(), scope: Scope::Rows, before: Some(copy), next_id, rows })
    }

    fn batch_write_records(&mut self, sheet: &str, home: &SheetTable, writes: &[&CellWrite], t: &mut Tally) -> Result<()> {
        let table = home.table.clone();
        t.once(&table)?;
        if home.source.read_only {
            bail!("table {table:?} comes from a connected source; its rows are read-only here");
        }
        let shown: Vec<String> = home.shown_columns().into_iter().map(str::to_string).collect();
        for w in writes {
            if w.row == 0 {
                bail!("{} is the name of a column of table {table:?}, not a value", address(w.row, w.column));
            }
            if w.value.trim_start().starts_with('=') {
                bail!("{} is in table {table:?}, whose cells hold values. To calculate one for every record, add a column with a formula", address(w.row, w.column));
            }
        }
        let view = self.shared.table_view(&table).id;
        let mut positions: Vec<u64> = writes.iter().map(|w| w.row - 1).collect();
        positions.sort_unstable();
        positions.dedup();
        let db = self.db();
        let (row_count, found) = db.with_view(view, |m| {
            let mut found: BTreeMap<u64, i64> = BTreeMap::new();
            let here: Vec<u64> = positions.iter().copied().filter(|p| *p < m.row_count).collect();
            for run in here.chunk_by(|a, b| a + 1 == *b) {
                let (start, end) = (run[0], run[run.len() - 1] + 1);
                let ids = db.ids_for_range(m, start, end)?;
                if ids.len() as u64 != end - start {
                    bail!("the table changed while the write was prepared; try again");
                }
                found.extend((start..end).zip(ids));
            }
            Ok((m.row_count, found))
        })?;
        // New records follow the last one, without empty records between.
        let new = positions.iter().filter(|p| **p >= row_count).count() as u64;
        if let Some(last) = positions.last().filter(|p| **p >= row_count) {
            if *last >= row_count + new {
                bail!("table {table:?} has {}; new ones start in row {} and leave no row empty", counted(row_count, "record"), row_count + 2);
            }
        }
        let ids: Vec<i64> = found.values().copied().collect();
        let snap = self.snap_records(&table, &ids)?;
        let copy = ident(snap.before.as_deref().unwrap_or_default());
        t.snaps.push(snap);
        let edits: Vec<crate::CellEdit> = writes
            .iter()
            .map(|w| crate::CellEdit {
                row: w.row - 1,
                column: shown[(w.column - home.column) as usize].clone(),
                value: Some(w.value.clone()).filter(|v| !v.is_empty()),
                record: found.get(&(w.row - 1)).copied(),
                base: None,
            })
            .collect();
        let edits = self.typed_dates(&table, &self.columns(&table)?, &edits)?.into_owned();
        for e in edits.iter().take(SAMPLES) {
            let before: Option<String> = match e.record {
                Some(id) if self.columns_of(&table)?.iter().any(|c| c.starts_with(&format!("{}: ", e.column))) => {
                    self.conn.query_row(&format!("SELECT CAST({} AS VARCHAR) FROM main.{copy} WHERE {ID} = {id}", ident(&e.column)), [], |r| r.get(0)).optional()?.flatten()
                }
                _ => None,
            };
            let (before, after) = (before.unwrap_or_default(), e.value.clone().unwrap_or_default());
            if before != after {
                let column = home.column + shown.iter().position(|c| *c == e.column).unwrap_or(0) as u32;
                t.effect.sample(sheet, e.row + 1, column, &before, &after);
            }
        }
        let out = self.edit(view, &edits)?;
        let columns: BTreeSet<&str> = edits.iter().map(|e| e.column.as_str()).collect();
        let sum = |test: &dyn Fn(&str) -> String| columns.iter().map(|c| format!("CAST({} AS BIGINT)", test(&ident(c)))).collect::<Vec<_>>().join(" + ");
        let changed = sum(&|c| format!("(a.{c} IS DISTINCT FROM b.{c})"));
        let over = sum(&|c| format!("(b.{c} IS NOT NULL AND a.{c} IS DISTINCT FROM b.{c})"));
        let (changed, over): (i64, i64) = self.conn.query_row(
            &format!("SELECT CAST(coalesce(sum({changed}), 0) AS BIGINT), CAST(coalesce(sum({over}), 0) AS BIGINT) FROM main.{copy} b JOIN main.{} a USING ({ID})", ident(&table)),
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        t.effect.cells += changed as u64 + edits.iter().filter(|e| e.record.is_none() && e.value.is_some()).count() as u64;
        t.effect.overwritten += over as u64;
        t.effect.rows_added += out.rows_appended;
        let mut records = ids.clone();
        if out.rows_appended > 0 {
            let mut stmt = self.conn.prepare(&format!("SELECT {ID} FROM main.{} ORDER BY {} DESC LIMIT {}", ident(&table), storage::ORD, out.rows_appended.min(crate::area::MAX_PLACES as u64 + 1)))?;
            records.extend(stmt.query_map([], |r| r.get::<_, i64>(0))?.collect::<Result<Vec<_>, _>>()?);
        }
        if records.len() > crate::area::MAX_PLACES {
            records.clear();
        }
        t.effect.place_at(EffectPlace {
            sheet: sheet.to_string(),
            range: around(writes.iter().map(|w| (w.row, w.column))),
            sheet_id: Some(home.sheet_id),
            table: Some(table.clone()),
            columns: columns.iter().map(|c| c.to_string()).collect(),
            records,
        });
        // Which records these places were: a change of the sort is a change of what is written.
        let texts: Vec<(&u64, &i64)> = found.iter().collect();
        t.part(("records", &table, texts, writes.iter().map(|w| (w.row, w.column, &w.value)).collect::<Vec<_>>()))
    }

    fn batch_format(&mut self, sheet: &str, area: &CellArea, style: &StylePatch, t: &mut Tally) -> Result<()> {
        let (index, name) = self.sheet_named(sheet)?;
        let cells = area.rows as u64 * area.columns as u64;
        if cells > MAX_BATCH_CELLS {
            bail!(TooLarge(format!("one change formats at most {MAX_BATCH_CELLS} cells; this range has {cells}")));
        }
        if *style == StylePatch::default() {
            bail!("say which format to set");
        }
        self.refuse_area_over_tables(index, area.column, area.columns, "a cell format")?;
        self.with_sheets(|s| s.set_style(index, *area, style))?;
        t.effect.formatted += cells;
        let place = range(area.row as u64, area.column, area.row as u64 + area.rows as u64 - 1, area.column + area.columns - 1);
        t.effect.changed.push(format!("the format of {place} on “{name}”"));
        t.effect.place(&name, Some(place));
        t.part(("format", name, area, style))
    }

    fn batch_add_column(&mut self, table: &str, name: &str, sql_type: Option<&str>, formula: Option<&str>, t: &mut Tally) -> Result<()> {
        let table = self.existing_table(table)?;
        t.once(&table)?;
        let before = self.columns_of(&table)?;
        let name = name.trim();
        let stored = match (sql_type, formula) {
            (Some(_), Some(_)) => bail!("a column has a type or a formula, not both"),
            (ty, None) => {
                self.add_column(&table, name, ty.unwrap_or("VARCHAR"))?;
                None
            }
            // Only the spreadsheet language: an SQL formula is SQL, which agents propose.
            (None, Some(f)) => {
                let f = if f.trim_start().starts_with('=') { f.to_string() } else { format!("={f}") };
                let f = self.column_formula(&table, &f, FormulaLanguage::Sheet)?;
                self.add_formula_column_as(&table, name, &f, FormulaLanguage::Sheet)?;
                Some(f)
            }
        };
        t.effect.added.push(format!("column “{name}” in “{table}”"));
        let home = self.placed(&table)?;
        let sheet = self.sheet_name(home.sheet)?;
        let at = home.shown_columns().iter().position(|c| *c == name).map(|i| column_name(home.column + i as u32));
        t.effect.place_at(EffectPlace { sheet, range: at.map(|c| format!("{c}:{c}")), sheet_id: Some(home.sheet_id), table: Some(table.clone()), columns: vec![name.to_string()], records: vec![] });
        t.tables.push(self.structure_effect(&table, vec![name.to_string()])?);
        t.part(("add_column", table, before, name, sql_type, stored))
    }

    fn batch_view(&mut self, table: &str, sort: &[SortKey], filters: &[Filter], t: &mut Tally) -> Result<()> {
        let table = self.existing_table(table)?;
        t.once(&table)?;
        let before = self.placed(&table)?.view;
        let wanted = crate::ViewSpec { sort: sort.to_vec(), filters: filters.to_vec(), ..before.clone() };
        let after = self.set_table_view(&table, wanted)?;
        if after.view != before {
            let what = match (after.view.sort != before.sort, after.view.filters != before.filters) {
                (true, true) => "the sort and filters",
                (true, false) => "the sort",
                _ => "the filters",
            };
            t.effect.changed.push(format!("{what} of “{table}”"));
            let sheet = self.sheet_name(after.sheet)?;
            t.effect.place(&sheet, None);
        }
        t.tables.push(self.structure_effect(&table, vec![])?);
        t.part(("set_view", table, before, after.view))
    }

    fn batch_delete_records(&mut self, table: &str, row: u64, count: u64, t: &mut Tally) -> Result<()> {
        let table = self.existing_table(table)?;
        t.once(&table)?;
        let home = self.placed(&table)?;
        if home.source.read_only {
            bail!("table {table:?} comes from a connected source; its rows are read-only here");
        }
        if count == 0 || count > MAX_BATCH_CELLS {
            bail!(TooLarge(format!("one change deletes 1 to {MAX_BATCH_CELLS} records")));
        }
        let view = self.shared.table_view(&table).id;
        let db = self.db();
        let (rows, ids) = db.with_view(view, |m| Ok((m.row_count, db.ids_for_range(m, row, row.saturating_add(count))?)))?;
        if ids.len() as u64 != count {
            bail!("table {table:?} shows {}; there are not {count} from record {}", counted(rows, "record"), row + 1);
        }
        let snap = self.snap_records(&table, &ids)?;
        t.snaps.push(snap);
        self.delete_records(view, row, &ids)?;
        t.effect.rows_deleted += count;
        t.effect.deleted.push(format!("{} of “{table}”", counted(count, "record")));
        let sheet = self.sheet_name(home.sheet)?;
        t.effect.place(&sheet, Some(format!("{}:{}", row + 2, row + 1 + count)));
        t.part(("delete_records", table, ids))
    }

    fn batch_summary(&mut self, source: &ChartSource, title: &str, sheet: Option<&str>, row: u32, column: u32, t: &mut Tally) -> Result<()> {
        let title = title.trim();
        if title.is_empty() || title.chars().count() > 100 {
            bail!("give the summary a title of 1 to 100 characters");
        }
        if source.groups.is_empty() {
            bail!("a summary groups the table by at least one column");
        }
        let table = self.existing_table(&source.table)?;
        let measures: Vec<crate::reports::Measure> =
            source.measures.iter().enumerate().map(|(i, m)| crate::reports::Measure { name: format!("value {} ·", i + 1), ..m.clone() }).collect();
        let spec = crate::AnalysisSpec::Report { table: table.clone(), groups: source.groups.clone(), measures, calculated: vec![], totals: true, filters: source.filters.clone(), pivot: None };
        let result = self.analyze(&spec)?.result;
        if result.truncated {
            bail!(TooLarge("that makes more groups than a summary holds; group by a column with fewer different values".into()));
        }
        let (first, values) = (source.groups.len(), source.measures.len());
        let kind = result.columns.len().saturating_sub(1);
        let body: Vec<&Vec<Value>> = result.rows.iter().filter(|r| r[kind] == "row").collect();
        let total = result.rows.iter().find(|r| r[kind] == "total");
        if body.is_empty() {
            bail!("there are no rows to summarize");
        }
        let text = |s: &str, bold: bool, right: bool| PastedCell { value: s.to_string(), text: true, style: (bold || right).then(|| StylePatch { b: bold.then_some(true), h: right.then(|| "right".to_string()), ..Default::default() }), formula: None };
        let shown = |v: &Value| match v {
            Value::Null => String::new(),
            Value::String(s) => s.clone(),
            Value::Bool(b) => b.to_string().to_uppercase(),
            other => other.to_string(),
        };
        let formats: Vec<&str> = source
            .measures
            .iter()
            .enumerate()
            .map(|(i, m)| match m.aggregate {
                crate::Aggregate::Count | crate::Aggregate::CountDistinct => "#,##0",
                _ if body.iter().all(|r| r[first + i].is_null() || r[first + i].is_i64() || r[first + i].is_u64()) => "#,##0",
                _ if !body.iter().any(|r| r[first + i].is_number()) => "",
                _ => "#,##0.00",
            })
            .collect();
        let numbers = |r: &Vec<Value>, bold: bool| -> Vec<PastedCell> {
            (0..values)
                .map(|i| PastedCell {
                    value: shown(&r[first + i]),
                    text: r[first + i].is_string(),
                    style: Some(StylePatch { h: Some("right".into()), b: bold.then_some(true), num_fmt: Some(formats[i].to_string()).filter(|f| !f.is_empty()), ..Default::default() }),
                    formula: None,
                })
                .collect()
        };
        let mut cells = vec![vec![text(title, true, false)]];
        cells.push(source.groups.iter().map(|g| text(g, true, false)).chain(source.measures.iter().map(|m| text(&m.name, true, true))).collect());
        for r in &body {
            let groups = r[..first].iter().map(|v| match v {
                Value::Null => text("(empty)", false, false),
                Value::String(s) => text(if s.is_empty() { "(empty)" } else { s }, false, false),
                other => PastedCell { value: shown(other), text: false, style: None, formula: None },
            });
            cells.push(groups.chain(numbers(r, false)).collect());
        }
        if let Some(r) = total {
            cells.push(std::iter::once(text("Total", true, false)).chain((1..first).map(|_| text("", false, false))).chain(numbers(r, true)).collect());
        }
        let (height, width) = (cells.len() as u32, (first + values) as u32);

        let (index, name, row, column) = match sheet {
            Some(s) => {
                let (index, name) = self.sheet_named(s)?;
                (index, name, row, column)
            }
            None => {
                let made = self.with_sheets(|s| s.create(title))?;
                (made.index, made.name, 0, 0)
            }
        };
        self.refuse_area_over_tables(index, column, width, "this summary")?;
        let area = CellArea { row, column, rows: height, columns: width };
        area.check("write")?;
        let at: Vec<(u32, u32)> = (row..row + height).flat_map(|r| (column..column + width).map(move |c| (r, c))).collect();
        let before = self.cells_now(index, &at)?;
        let inputs: Vec<SheetInput> = cells.iter().enumerate().flat_map(|(r, line)| line.iter().enumerate().map(move |(c, p)| SheetInput { row: row + r as u32, column: column + c as u32, value: p.value.clone(), base: None })).collect();
        self.check_sheet_results(index, &inputs)?;
        let formulas = self.summary_formulas(source, &table, &body, total, &area)?;
        let has_total = total.is_some();
        self.with_sheets(|s| {
            s.paste_cells(index, (row, column), &cells, crate::PasteMode::All)?;
            let line = |r: u32| CellArea { row: r, column, rows: 1, columns: width };
            s.set_border(index, line(row + 1), "bottom", "thin")?;
            if has_total {
                s.set_border(index, line(row + height - 1), "top", "thin")?;
            }
            for c in 0..width as usize {
                let longest = cells[1..].iter().filter_map(|r| r.get(c)).map(|p| p.value.chars().count().min(30)).max().unwrap_or(0) as u32;
                s.resize(index, crate::Axis::Columns, column + c as u32, 1, (longest * 8 + 24).clamp(72, 240))?;
            }
            Ok(())
        })?;
        if !formulas.is_empty() {
            self.set_sheet_cells(index, &formulas)?;
        }
        t.effect.added.push(format!("summary “{title}” on “{name}”"));
        self.tally_cells(index, &name, &at, &before, t)
    }

    /// Formulas over the Table that give a summary's numbers, so that it follows the Table; none
    /// when a condition could read a group's text as something else (`*`, `>5`, `TRUE`).
    fn summary_formulas(&self, source: &ChartSource, table: &str, body: &[&Vec<Value>], total: Option<&Vec<Value>>, at: &CellArea) -> Result<Vec<SheetInput>> {
        use crate::Aggregate::*;
        let (first, values) = (source.groups.len(), source.measures.len());
        let columns = self.columns(table)?;
        let kind = |name: &str| columns.iter().find(|c| c.name == name).map(|c| c.kind);
        let plain = |v: &Value| {
            v.as_str().is_some_and(|s| {
                let word = s.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && !s.chars().any(|c| "*?~<>=".contains(c) || c.is_ascii_digit());
                word && s == s.trim() && !["true", "false"].contains(&s.to_lowercase().as_str())
            })
        };
        let keys: BTreeSet<String> = body.iter().map(|r| json!(r[..first]).to_string().to_lowercase()).collect();
        let fits = source.filters.is_empty()
            && (body.len() + 1) * values <= MAX_LIVE_CELLS
            && table.chars().all(|c| c.is_ascii_alphabetic() || c == '_')
            && source.groups.iter().all(|g| kind(g) == Some(Kind::Text))
            && body.iter().all(|r| r[..first].iter().all(plain))
            && keys.len() == body.len()
            && body.iter().copied().chain(total).all(|r| r[first..first + values].iter().all(Value::is_number))
            && source.measures.iter().all(|m| m.aggregate != CountDistinct && m.value.as_deref().is_none_or(|c| matches!(kind(c), Some(Kind::Int | Kind::Number))));
        if !fits {
            return Ok(vec![]);
        }
        let of = |column: &str| format!("{table}[{}]", column.chars().flat_map(|c| if "'[]#@".contains(c) { vec!['\'', c] } else { vec![c] }).collect::<String>());
        let mut out = Vec::new();
        let value_column = |i: usize| at.column + (first + i) as u32;
        for i in 0..body.len() as u32 {
            let row = at.row + 2 + i;
            let conditions: Vec<String> = source.groups.iter().enumerate().map(|(j, g)| format!("{},${}{}", of(g), column_name(at.column + j as u32), row + 1)).collect();
            let conditions = conditions.join(",");
            for (k, m) in source.measures.iter().enumerate() {
                let own = m.value.as_deref().map(of).unwrap_or_default();
                let f = match m.aggregate {
                    Count => format!("=COUNTIFS({conditions})"),
                    Sum => format!("=SUMIFS({own},{conditions})"),
                    Average => format!("=AVERAGEIFS({own},{conditions})"),
                    Min => format!("=MINIFS({own},{conditions})"),
                    Max => format!("=MAXIFS({own},{conditions})"),
                    CountDistinct => return Ok(vec![]),
                };
                out.push(SheetInput { row, column: value_column(k), value: f, base: None });
            }
        }
        if total.is_some() {
            let last = at.row + 2 + body.len() as u32;
            for (k, m) in source.measures.iter().enumerate() {
                let above = format!("{c}{}:{c}{last}", at.row + 3, c = column_name(value_column(k)));
                let f = match m.aggregate {
                    Average => format!("=AVERAGE({})", of(m.value.as_deref().unwrap_or_default())),
                    Min => format!("=MIN({above})"),
                    Max => format!("=MAX({above})"),
                    _ => format!("=SUM({above})"),
                };
                out.push(SheetInput { row: last, column: value_column(k), value: f, base: None });
            }
        }
        Ok(out)
    }

    // ------------------------------------------------------------- what an agent leaves behind

    /// A note about agents kept in the workbook (`agent_…`): limits, counts, who is stopped.
    /// Inside a change it is part of that change.
    pub fn agent_note(&self, key: &str) -> Result<Option<Value>> {
        Ok(storage::meta_get(&self.conn, &format!("agent_{key}"))?.and_then(|v| serde_json::from_str(&v).ok()))
    }

    /// Keep (or, with null, clear) a note about agents.
    pub fn set_agent_note(&mut self, key: &str, value: &Value) -> Result<()> {
        storage::meta_set(&self.conn, &format!("agent_{key}"), &value.to_string())
    }

    /// Notes whose key starts with `prefix`: the rest of the key, and the note.
    pub fn agent_notes(&self, prefix: &str) -> Result<Vec<(String, Value)>> {
        notes(&self.conn, prefix)
    }

    /// Record the step being made as one of this connection's own.
    pub fn note_own_step(&mut self, connection: &str, step: u64) -> Result<()> {
        let key = format!("steps:{connection}");
        let mut own: Vec<u64> = self.agent_note(&key)?.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        own.push(step);
        let cut = own.len().saturating_sub(OWN_STEPS);
        own.drain(..cut);
        self.set_agent_note(&key, &json!(own))
    }

    /// Whether the agent `writer` applied a change under this operation id.
    pub fn agent_changed(&self, writer: &str, operation_id: &str) -> Result<bool> {
        Ok(self.conn.query_row("SELECT count(*) FROM _rf_history WHERE mutation_id = ?", params![format!("{writer}:{operation_id}")], |r| r.get::<_, i64>(0))? > 0)
    }

    /// The changeset a proposer made with this operation id, if any.
    pub fn changeset_of_operation(&self, proposer: &str, operation_id: &str) -> Result<Option<Changeset>> {
        let id: Option<String> = self.conn.query_row("SELECT id FROM _rf_changesets WHERE proposer = ? AND operation_id = ?", params![proposer, operation_id], |r| r.get(0)).optional()?;
        id.map_or(Ok(None), |id| self.changeset(&id))
    }

    /// Why the change in progress cannot be undone as one step, as far as it went.
    fn step_blocked(&self) -> Option<String> {
        // Half of what a step may keep: the links written after this add to it.
        self.step_problem(limits::UNDO_STEP_BYTES / 2)
    }
}

fn notes(conn: &duckdb::Connection, prefix: &str) -> Result<Vec<(String, Value)>> {
    let start = format!("agent_{prefix}");
    let mut s = conn.prepare("SELECT key, value FROM _rf_meta WHERE starts_with(key, ?) ORDER BY key")?;
    let rows = s.query_map(params![start], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<duckdb::Result<Vec<_>>>()?;
    Ok(rows.into_iter().filter_map(|(k, v)| Some((k[start.len()..].to_string(), serde_json::from_str(&v).ok()?))).filter(|(_, v): &(String, Value)| !v.is_null()).collect())
}

impl crate::workbook::Reader {
    /// See [`Workbook::agent_notes`].
    pub fn agent_notes(&self, prefix: &str) -> Result<Vec<(String, Value)>> {
        notes(&self.conn, prefix)
    }
}

impl ChartPatch {
    fn apply(&self, c: &mut SheetChart) {
        let p = self.clone();
        c.kind = p.kind.unwrap_or_else(|| c.kind.clone());
        c.title = p.title.unwrap_or_else(|| c.title.clone());
        c.data = p.data.unwrap_or(c.data);
        c.row = p.row.unwrap_or(c.row);
        c.column = p.column.unwrap_or(c.column);
        c.width = p.width.unwrap_or(c.width);
        c.height = p.height.unwrap_or(c.height);
        if p.options.is_some() {
            c.options = p.options;
        }
    }
}
