//! WebSocket protocol. See docs/PROTOCOL.md.
//!
//! Client -> server: `{"id": 7, "op": "fetch", "view_id": 1, "row_start": 0, "row_count": 200}`
//! Server -> client: `{"id": 7, "ok": true, "result": {...}}` or `{"id": 7, "ok": false, "error": "...", "code": "..."}`
//! Server pushes:    `{"event": "cells_changed", "table": "flights", "origin": 3, "revision": 12}`
//!
//! Every request becomes a scheduled job (`sched.rs`): reads on reader connections,
//! changes one at a time on the writer, each change one revision (`Workbook::mutate`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use alephgrid_core::{words::counted, CellEdit, ExportFormat, Mutation, QueryKind, QueryParam, Reader, SheetInput, ViewSpec, Workbook};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{watch, Notify};
use ts_rs::TS;

use crate::auth::{Cap, Principal, SpaceRole};
use crate::sched::{Class, JobError};
use crate::state::{Job, Shared, Work};

#[derive(Debug, Clone, Serialize, TS)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// Cell values changed; refetch visible rows of this table.
    CellsChanged { table: String, origin: u64, revision: u64 },
    /// Rows were inserted/deleted or columns changed; views on this table were rebuilt.
    TableChanged { table: String, origin: u64, revision: u64 },
    /// Tables or sheets were added, removed or renamed.
    TablesChanged { origin: u64, revision: u64 },
    /// Sheet cells changed. `sheet` is None when every sheet may have changed (undo/redo).
    SheetChanged { sheet: Option<u32>, origin: u64, revision: u64 },
    /// The sort or filters everyone sees this table with changed (`table_view_set`): its rows
    /// are at other positions; fetch those shown again.
    TableViewChanged { table: String, view: ViewSpec, view_rev: u64, origin: u64, revision: u64 },
    /// Saved views of this table were added, changed or removed.
    ViewsChanged { table: String, origin: u64, revision: u64 },
    /// Saved queries were added, changed or removed.
    QueriesChanged { origin: u64, revision: u64 },
    /// The workbook was moved to the trash; the server closes the connection.
    WorkbookDeleted { origin: u64 },
    /// The server closed the workbook (`reason`: "idle", "stopped" or "shutdown") and ends
    /// the connection; reconnecting reopens it. Unacknowledged requests may not have run.
    WorkbookClosed { reason: String },
    /// Refresh everything shown: a change whose effects are broad (analyses, functions),
    /// with its `revision`; or, without one when nothing is known, after events were
    /// dropped because this client was not reading fast enough (sent to that session only,
    /// with the latest revision announced so far).
    Resync {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        revision: Option<u64>,
    },
    /// A committed change with nothing to refresh (an undo with nothing to undo). Every
    /// revision is announced by at least one event, in revision order, so a client that
    /// sees a revision skip knows it missed something.
    Committed { origin: u64, revision: u64 },
    /// This connection lost its access (signed out, session expired, role removed, token
    /// revoked or the workbook moved to a space it cannot see); the server closes it.
    AccessRevoked { reason: String },
    /// This connection's role in the workbook's space changed.
    RoleChanged { role: SpaceRole },
    /// `waiting` sheet cells show an earlier result while formulas over Tables are worked out
    /// again; 0 when all are done. `changed`: results arrived, fetch the sheet cells shown.
    Calculating { waiting: usize, changed: bool },
    /// A long request's progress (sent to the session that made it).
    Progress { request: u64, percentage: f64 },
    /// A changeset was proposed, decided, withdrawn or reverted (backlog E3.4).
    ChangesetChanged { origin: u64, changeset: String, state: String },
    /// An agent is working on this workbook: the tool it called and whether it succeeded
    /// (agent presence, backlog E4.5). Sent when the call starts (`done` false) and again when
    /// it ends, with the cells it names, as far as they can be told from the call.
    AgentActivity {
        connection: String,
        agent: String,
        tool: String,
        ok: bool,
        done: bool,
        /// The agent's words for the change or the task the call belongs to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        task: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        sheet: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        range: Option<String>,
    },
    /// How agents may write here changed, or an agent was stopped or resumed: read
    /// `agent_feed` again.
    AgentsChanged { origin: u64, revision: u64 },
    /// A refresh of a connected table: `phase` is `started`, `reading` (with the rows read so
    /// far), `changed` (rows added, changed and removed), `unchanged`, `failed` or `cancelled`.
    SourceRefresh {
        link: String,
        phase: String,
        /// It was due, not asked for.
        scheduled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        rows: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        changed: Option<[u64; 3]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        error: Option<String>,
    },
    /// The built-in assistant's conversation moved on (sent to that person's windows only).
    Assistant { update: crate::governance::assistant::AssistantUpdate },
    /// The schedule or the write-back of a connected table changed.
    SourceChanged { link: String, table: String },
}

impl Event {
    /// The revision a change event announces.
    pub fn revision(&self) -> Option<u64> {
        match self {
            Event::CellsChanged { revision, .. }
            | Event::TableChanged { revision, .. }
            | Event::TablesChanged { revision, .. }
            | Event::SheetChanged { revision, .. }
            | Event::TableViewChanged { revision, .. }
            | Event::ViewsChanged { revision, .. }
            | Event::QueriesChanged { revision, .. }
            | Event::AgentsChanged { revision, .. }
            | Event::Committed { revision, .. } => Some(*revision),
            Event::Resync { revision } => *revision,
            _ => None,
        }
    }

    /// Events after which the home-screen summary (counts, rows) may be stale.
    pub fn changes_structure(&self) -> bool {
        matches!(self, Event::TableChanged { .. } | Event::TablesChanged { .. })
    }
}

#[derive(Debug, Deserialize)]
struct Envelope {
    id: u64,
    /// Client-chosen id of a change; a retry with the same id is not applied twice.
    #[serde(default)]
    mutation_id: Option<String>,
    /// How long the client will wait (capped by the server's limit for the request kind).
    #[serde(default)]
    timeout_ms: Option<u64>,
    /// What the person did ("paste"), to name the change in the undo list.
    #[serde(default)]
    step_label: Option<String>,
    #[serde(flatten)]
    op: Op,
}

/// The file of a picture, in base64.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, ts_rs::TS)]
pub struct ImageFile {
    /// `png`, `jpeg`, `gif` or `webp`.
    pub kind: String,
    pub data: String,
}

/// Every request a client can send (`{"id": n, "op": "...", ...params}`).
#[derive(Debug, Deserialize, TS)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Analyze { spec: alephgrid_core::AnalysisSpec },
    Analyses,
    SaveAnalysis {
        saved: Option<String>,
        name: String,
        spec: alephgrid_core::AnalysisSpec,
        chart: bool,
        #[serde(default)]
        #[ts(optional, as = "Option<alephgrid_core::reports::ChartKind>")]
        chart_kind: alephgrid_core::reports::ChartKind,
    },
    DeleteAnalysis { analysis: String },
    /// Dashboards (F.11): tiles of saved analyses on a 12×24 grid, with shared slicers.
    Dashboards,
    Dashboard { dashboard: String },
    SaveDashboard { saved: Option<String>, name: String, tiles: Vec<alephgrid_core::reports::Tile>, slicers: Vec<alephgrid_core::reports::Slicer> },
    DeleteDashboard { dashboard: String },
    /// Data tools (F.12): validation rules, transform previews and derived tables, formula
    /// inspection. Only `set_validations` and `apply_transform` change anything (and run on
    /// the writer); the others read.
    Validations { table: String },
    SetValidations { table: String, rules: Vec<alephgrid_core::tools::Validation> },
    PreviewTransform { table: String, transform: alephgrid_core::tools::Transform },
    ApplyTransform { table: String, transform: alephgrid_core::tools::Transform, name: String },
    InspectFormula { table: String, column: String },
    /// What an XLSX download leaves out or replaces by values (F.13), one note each.
    ExportNotes { #[serde(default)] #[ts(optional, as = "Option<bool>")] ods: bool },
    /// The view spec of the rows behind one result row of a summary or report.
    Drill { spec: alephgrid_core::AnalysisSpec, #[ts(type = "CellValue[]")] row: Vec<Value> },
    MaterializeAnalysis { name: String, spec: alephgrid_core::AnalysisSpec },
    ReplacePreview { spec: alephgrid_core::ReplaceSpec },
    ReplaceApply { spec: alephgrid_core::ReplaceSpec, revision: u64 },
    ReplaceUndo { revision: u64 },
    Presentation { table: String },
    SavePresentation { table: String, presentation: alephgrid_core::Presentation },
    /// The numbers a Table's colour rules go by, over the whole column.
    TableRuleValues { table: String },
    /// Which of these records hold a repeated value or meet a formula rule.
    TableRuleMarks { table: String, #[ts(type = "number[]")] records: Vec<i64> },
    /// The row of totals under a Table, of the records its filters keep.
    TableTotals { table: String },
    /// The pivot tables on a sheet.
    SheetPivots { sheet: u32 },
    /// What reads a Table: what keeps it from being deleted, and what stops working without it.
    TableUses { table: String },
    /// The columns a pivot table over this source can use.
    PivotColumns { source: alephgrid_core::PivotSource },
    PivotItems { source: alephgrid_core::PivotSource, column: String },
    /// The rows behind a value of a pivot table, by its cell.
    PivotRows { sheet: u32, pivot: String, row: u32, column: u32 },
    /// Put a pivot table on a sheet, or on a new one without `sheet`.
    PivotCreate { #[serde(default)] #[ts(optional, as = "Option<u32>")] sheet: Option<u32>, row: u32, column: u32, spec: alephgrid_core::PivotSpec, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    PivotSet { sheet: u32, pivot: String, spec: alephgrid_core::PivotSpec },
    PivotMove { sheet: u32, pivot: String, to: u32, row: u32, column: u32, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    /// Work out a pivot table again; without `pivot`, every one of the sheet.
    PivotRefresh { sheet: u32, #[serde(default)] #[ts(optional, as = "Option<String>")] pivot: Option<String> },
    PivotDelete { sheet: u32, pivot: String },
    /// The slicers on a sheet.
    SheetSlicers { sheet: u32 },
    SheetSlicerAdd { sheet: u32, table: String, column: String, place: alephgrid_core::SlicerPlace },
    /// Move or size a slicer; without `place` it is taken off.
    SheetSlicerSet { sheet: u32, slicer: String, #[serde(default)] #[ts(optional, as = "Option<alephgrid_core::SlicerPlace>")] place: Option<alephgrid_core::SlicerPlace> },
    /// Make a Table of a range of ordinary cells, whose first row names the columns when `header`.
    RangeToTable { sheet: u32, area: alephgrid_core::CellArea, name: String, header: bool, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    /// Turn a Table into ordinary cells where it stands.
    TableToRange { table: String },
    Functions,
    /// Where a function is used in this workbook: what activating a version affects.
    FunctionUsage { name: String },
    TestFunction { definition: alephgrid_core::FunctionDefinition },
    PublishFunction { definition: alephgrid_core::FunctionDefinition },
    PinFunctions { pins: std::collections::BTreeMap<String,u32> },
    /// Delete a function with all its versions. Refused while anything calls it.
    DeleteFunction { name: String },
    /// Give a function another name in all its versions. Refused while anything calls it.
    RenameFunction { name: String, new_name: String },
    /// Compute volatile Python functions again and retry calls that ran out of time,
    /// memory or a worker (docs/PYTHON_FUNCTIONS.md).
    RefreshFunctions,
    Tables,
    OpenView { spec: ViewSpec },
    UpdateView { view_id: u64, spec: ViewSpec },
    ViewInfo { view_id: u64 },
    CloseView { view_id: u64 },
    /// `column_start`/`column_count` select visible columns; the reply says where they start.
    Fetch {
        view_id: u64,
        row_start: u64,
        row_count: u64,
        #[serde(default)] #[ts(optional, as = "Option<u32>")] column_start: u32,
        #[serde(default)] #[ts(optional, as = "Option<u32>")] column_count: Option<u32>,
    },
    /// `generation` (see `ViewInfo::generation`) guards edits that address rows by position
    /// (appends); edits by record are guarded by their `base` values. In a table's shared view
    /// (`SheetTableInfo::view_id`), changes that address rows by position also need the
    /// `view_rev` the rows were read at.
    /// `copied`: by column name, the cells that its new values were copied from. A masked value
    /// is refused in a column that agents may read.
    Edit { view_id: u64, edits: Vec<CellEdit>, #[serde(default)] #[ts(optional, as = "Option<std::collections::HashMap<String, alephgrid_core::SheetRange>>")] copied: std::collections::HashMap<String, alephgrid_core::SheetRange>, #[serde(default)] #[ts(optional, as = "Option<i64>")] generation: Option<i64>, #[serde(default)] #[ts(optional, as = "Option<u64>")] view_rev: Option<u64> },
    InsertRows { view_id: u64, at: u64, count: u64, #[serde(default)] #[ts(optional, as = "Option<i64>")] generation: Option<i64>, #[serde(default)] #[ts(optional, as = "Option<u64>")] view_rev: Option<u64> },
    /// `records` names the rows by id (all `count` of them, in view order from `start`; see
    /// `view_records`). A sorted or filtered shared view needs them: its positions may name
    /// other records later without a new `view_rev`.
    DeleteRows { view_id: u64, start: u64, count: u64, #[serde(default)] #[ts(optional, type = "number[]")] records: Option<Vec<i64>>, #[serde(default)] #[ts(optional, as = "Option<i64>")] generation: Option<i64>, #[serde(default)] #[ts(optional, as = "Option<u64>")] view_rev: Option<u64> },
    /// Fill cells of one column of a table from others of it, by record id in view order. The
    /// target lies below the source, or above it (`up`). `series` continues numbers, dates and
    /// names; otherwise the source repeats.
    TableFill {
        view_id: u64,
        column: String,
        #[ts(type = "number[]")] source: Vec<i64>,
        #[ts(type = "number[]")] target: Vec<i64>,
        #[serde(default)] #[ts(optional, as = "Option<bool>")] up: bool,
        #[serde(default)] #[ts(optional, as = "Option<bool>")] series: bool,
    },
    /// The ids of the records at view positions `start..start + count` (at most 100,000), to
    /// name them in a change.
    ViewRecords { view_id: u64, start: u64, count: u64 },
    /// Where records stand in a Table's own order, before any sort or filter: how many rows
    /// are above each, `null` for a record that is gone. At most 200 records.
    RecordPlaces { table: String, records: Vec<i64> },
    /// What people changed in a connected Table with write-back on and have not sent to its
    /// source yet. Reads of the Table's rows show the copy of the source, without these.
    SourceDrafts { table: String },
    /// Drop changes that wait to be sent (`keep_mine` false), or keep them over what the source
    /// holds now (true, for those in conflict). `items`: which cells or whole records; all of
    /// the Table's when not given.
    SourceDraftsResolve {
        table: String,
        #[serde(default)]
        #[ts(optional, as = "Option<Vec<alephgrid_core::DraftAt>>")]
        items: Option<Vec<alephgrid_core::DraftAt>>,
        keep_mine: bool,
    },
    /// The undo log (the engine's `steps.rs`): what the caller's Undo and Redo would take back
    /// and put back, and the latest steps of everyone (at most `limit`, 20 unless given).
    Steps { #[serde(default = "default_steps")] #[ts(optional, as = "Option<usize>")] limit: usize },
    /// Undo a step, whatever it changed: `step`, or the caller's own latest one. `null` when
    /// there is nothing to undo; a `conflict`, and no change, when later work is in the way.
    StepUndo { #[serde(default)] #[ts(optional, as = "Option<u64>")] step: Option<u64> },
    /// Redo an undone step: `step`, or the one the caller undid last if they changed nothing
    /// since.
    StepRedo { #[serde(default)] #[ts(optional, as = "Option<u64>")] step: Option<u64> },
    /// What agents did in this workbook, newest first, what waits for a person, and who is
    /// stopped (`governance/direct.rs`; at most `limit` steps, 50 unless given).
    AgentFeed { #[serde(default = "default_feed")] #[ts(optional, as = "Option<usize>")] limit: usize },
    /// Whether agents' small changes apply at once here, and how many filled cells they may
    /// overwrite in ten minutes, and whether they still do after an agent read free text (an
    /// owner of the space).
    AgentWritingSet { writing: crate::governance::direct::AgentWriting },
    /// Stop an agent: what it has running here ends, and it changes nothing until resumed.
    AgentStop { connection: String },
    AgentResume { connection: String },
    /// The caller's conversation with the built-in assistant here (`governance/assistant.rs`),
    /// and whether it can be used.
    AssistantState,
    /// Send it a message; the answer arrives as `assistant` events.
    AssistantSend { text: String, #[serde(default)] #[ts(optional, as = "Option<crate::governance::assistant::AssistantLook>")] look: crate::governance::assistant::AssistantLook },
    /// End the answer being written. False when none is.
    AssistantStop,
    /// Forget the conversation.
    AssistantClear,
    /// Turn the assistant on or off in this workbook (an owner of the space).
    AssistantSet { on: bool },
    /// Write a query for a question, from the names and types of the workbook's tables. It is
    /// checked, never run.
    AssistantSql { question: String },
    /// Take back a table change: `revision`, or the caller's own latest change (`redo`:
    /// their latest undo). `null` when there is nothing to take back; a `conflict` when
    /// what it would take back changed since (see the engine's `undo.rs`).
    Undo {
        #[serde(default)] #[ts(optional, as = "Option<u64>")] revision: Option<u64>,
        #[serde(default)] #[ts(optional, as = "Option<bool>")] redo: bool,
    },
    Stats { view_id: u64, column: String, start: u64, end: u64 },
    /// Find text in a view's visible cells (U.17).
    FindInView { view_id: u64, text: String, #[serde(default)] #[ts(optional, as = "Option<bool>")] match_case: bool, #[serde(default)] #[ts(optional, as = "Option<u64>")] from: u64, #[serde(default)] #[ts(optional, as = "Option<bool>")] backwards: bool, #[serde(default)] #[ts(optional, as = "Option<bool>")] count: bool,
        /// Look only in these columns, and only in these rows of the view.
        #[serde(default)] #[ts(optional, as = "Option<Vec<String>>")] columns: Option<Vec<String>>, #[serde(default)] #[ts(optional, as = "Option<alephgrid_core::ViewRows>")] rows: Option<alephgrid_core::ViewRows> },
    /// Distinct values of a column with counts, for a header filter (U.16).
    ColumnValues { spec: ViewSpec, column: String, #[serde(default)] #[ts(optional, as = "Option<String>")] search: String, #[serde(default = "default_value_limit")] #[ts(optional, as = "Option<usize>")] limit: usize },
    /// A SELECT over the rows a view spec shows, for the SQL workspace (U.05).
    ViewSql { spec: ViewSpec },
    AddColumn { table: String, name: String, sql_type: String },
    /// `language` is `sql` (a DuckDB expression, the default) or `sheet` (spreadsheet syntax).
    AddFormulaColumn { table: String, name: String, formula: String, #[serde(default)] #[ts(optional, as = "Option<alephgrid_core::FormulaLanguage>")] language: alephgrid_core::FormulaLanguage },
    UpdateFormula { table: String, name: String, formula: String },
    /// A formula typed at a cell (zero-based) beside a Table, or in one of its calculated
    /// columns, as one for every record: the Table gets a calculated column, or its formula
    /// changes. Null when it was only an ordinary cell's formula, and entered as that.
    CalculatedColumn { sheet: u32, input: SheetInput, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    /// Keep what a calculated column shows as plain values that can be edited.
    ConvertToValues { table: String, name: String },
    DropColumn { table: String, name: String },
    RenameColumn { table: String, name: String, new_name: String },
    /// Preview a query: its first `limit` rows (at most 5,000), timing, revision and sources.
    Query {
        sql: String,
        #[serde(default)] #[ts(optional, as = "Option<Vec<QueryParam>>")] params: Vec<QueryParam>,
        #[serde(default = "default_limit")] #[ts(optional, as = "Option<usize>")] limit: usize,
    },
    /// Make a table of a query's complete result; `saved`/`version` record the saved query it came from.
    CreateTableFromQuery {
        name: String,
        sql: String,
        #[serde(default)] #[ts(optional, as = "Option<Vec<QueryParam>>")] params: Vec<QueryParam>,
        #[serde(default)] #[ts(optional, as = "Option<String>")] saved: String,
        #[serde(default)] #[ts(optional, as = "Option<u64>")] version: u64,
    },
    CreateDemoTable { #[serde(default = "default_demo_rows")] #[ts(optional, as = "Option<u64>")] rows: u64 },
    DropTable { table: String },
    /// `sheet`: the sheet that carries the table's name is renamed with it, in the same step.
    RenameTable { table: String, new_name: String, #[serde(default)] #[ts(optional, as = "Option<bool>")] sheet: bool },
    // Sheets (IronCalc). Rows/columns are 0-based. `layout` (see `SheetInfo::layout`) guards
    // changes that address cells by position; `SheetInput::base` guards each cell's value.
    Sheets,
    SheetCreate { #[serde(default)] #[ts(optional, as = "Option<String>")] name: String },
    SheetRename { sheet: u32, name: String, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    SheetDelete { sheet: u32, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    /// Ordinary cells. Rows past the last ordinary row are left out, not refused.
    SheetFetch { sheet: u32, row_start: u32, row_count: u32, #[serde(default)] #[ts(optional, as = "Option<u32>")] column_start: u32, column_count: u32 },
    /// The parts of the sheet's tables inside a range, by sheet position under each table's
    /// shared view: row 0 is the header, row `r` the record at position `r - 1`.
    SheetTableFetch {
        sheet: u32,
        row_start: u64,
        row_count: u64,
        #[serde(default)] #[ts(optional, as = "Option<u32>")] column_start: u32,
        #[serde(default)] #[ts(optional, as = "Option<u32>")] column_count: Option<u32>,
    },
    /// Everything in a rectangle of a sheet, parts of tables and ordinary cells, at one
    /// revision. At most 100,000 cells (`too_large`), not counting rows and columns past the
    /// last used ones.
    AreaRead { sheet: u32, range: alephgrid_core::GridRange },
    /// Count, sum, average, smallest and largest over a rectangle of any size.
    AreaStats { sheet: u32, range: alephgrid_core::GridRange },
    /// Where Ctrl or Cmd with an arrow lands from a cell.
    AreaEdge { sheet: u32, row: u64, column: u32, direction: alephgrid_core::EdgeDirection },
    /// Write into a table (`edits`, as `edit`) and into the ordinary cells beside it (`cells`,
    /// as `sheet_set`) as one step: all of it or nothing. `sheet_undo` takes back both.
    AreaWrite {
        sheet: u32,
        view_id: u64,
        edits: Vec<CellEdit>,
        cells: Vec<SheetInput>,
        /// As in `edit`, and `reads` as in `sheet_set`.
        #[serde(default)] #[ts(optional, as = "Option<std::collections::HashMap<String, alephgrid_core::SheetRange>>")] copied: std::collections::HashMap<String, alephgrid_core::SheetRange>,
        #[serde(default)] #[ts(optional, as = "Option<Vec<alephgrid_core::SheetRange>>")] reads: Vec<alephgrid_core::SheetRange>,
        #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64>,
        #[serde(default)] #[ts(optional, as = "Option<i64>")] generation: Option<i64>,
        #[serde(default)] #[ts(optional, as = "Option<u64>")] view_rev: Option<u64>,
    },
    /// Sort and filter a table for everyone (hidden columns stay as they are). A `conflict`
    /// when its view is no longer at `base_view_rev`: someone else changed it.
    TableViewSet { table: String, sort: Vec<alephgrid_core::SortKey>, filters: Vec<alephgrid_core::Filter>, base_view_rev: u64 },
    /// `heights`: rows that grow so that text of several lines shows. `reads`: the cells that a
    /// tool worked the values out from, whose labels go along.
    SheetSet { sheet: u32, inputs: Vec<SheetInput>, #[serde(default)] #[ts(optional, as = "Option<Vec<alephgrid_core::SheetRange>>")] reads: Vec<alephgrid_core::SheetRange>, #[serde(default)] #[ts(optional, as = "Option<Vec<alephgrid_core::RowHeights>>")] heights: Vec<alephgrid_core::RowHeights>, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    SheetUndo,
    SheetRedo,
    SheetInsertRows { sheet: u32, at: u32, count: u32, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    SheetDeleteRows { sheet: u32, at: u32, count: u32, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    SheetInsertColumns { sheet: u32, at: u32, count: u32, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    SheetDeleteColumns { sheet: u32, at: u32, count: u32, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    /// Make room for cells inside an area, or take the area out: the cells beside it move
    /// right or down, or left or up into its place.
    SheetShiftCells { sheet: u32, area: alephgrid_core::CellArea, how: alephgrid_core::CellShift, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    /// Named cells and ranges (workbook functions are listed by `functions`).
    SheetNames,
    /// `scope` is a sheet index for a sheet-level name; omitted for the whole workbook.
    SheetDefineName { name: String, #[serde(default)] #[ts(optional, as = "Option<u32>")] scope: Option<u32>, refers_to: String },
    /// Rename, rescope or repoint a name; formulas using it follow a rename.
    SheetUpdateName {
        name: String,
        #[serde(default)] #[ts(optional, as = "Option<u32>")] scope: Option<u32>,
        new_name: String,
        #[serde(default)] #[ts(optional, as = "Option<u32>")] new_scope: Option<u32>,
        refers_to: String,
    },
    SheetDeleteName { name: String, #[serde(default)] #[ts(optional, as = "Option<u32>")] scope: Option<u32> },
    /// A cell's input and display, and for an error the cell it comes from.
    SheetCellDetail { sheet: u32, row: u32, column: u32 },
    /// The block of filled cells around a cell (Ctrl+A).
    SheetRegion { sheet: u32, row: u32, column: u32 },
    /// Where a formula typed into a cell fails to parse; `null` when it parses.
    SheetCheckFormula { sheet: u32, row: u32, column: u32, formula: String },
    /// Copy the first row (down) or column (right) of `area` over the rest of it.
    SheetFill { sheet: u32, area: alephgrid_core::CellArea, direction: alephgrid_core::FillDirection, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    /// Drag the fill handle from `source` to `target` (series, counting text or the pattern).
    SheetDragFill { sheet: u32, source: alephgrid_core::CellArea, target: alephgrid_core::CellArea, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    /// Format an area (S.01, S.02): only the properties given change; one undo step.
    SheetStyle { sheet: u32, area: alephgrid_core::CellArea, style: alephgrid_core::StylePatch, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    /// Everything the Format cells dialog sets, as one undo step.
    SheetFormatCells { sheet: u32, area: alephgrid_core::CellArea, format: alephgrid_core::CellFormat, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    /// What the number in a cell looks like under a format code.
    SheetFormatPreview { sheet: u32, row: u32, column: u32, code: String },
    /// The named cell styles: the built-in ones and those of the workbook.
    SheetCellStyles,
    /// Give an area a named style.
    SheetCellStyle { sheet: u32, area: alephgrid_core::CellArea, name: String, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    /// Keep the formats of a cell as a new named style.
    SheetCellStyleSave { name: String, sheet: u32, row: u32, column: u32 },
    /// Delete a style made in the workbook; cells keep their formats.
    SheetCellStyleDelete { name: String },
    /// Whether a sheet shows its gridlines and its row and column headings.
    SheetShows { sheet: u32 },
    /// Show or hide them; what is not given stays.
    SheetShowsSet { sheet: u32, #[serde(default)] #[ts(optional, as = "Option<bool>")] gridlines: Option<bool>, #[serde(default)] #[ts(optional, as = "Option<bool>")] headings: Option<bool> },
    /// Find text in a sheet (S.04), as `find_in_view` does for tables.
    SheetFind { sheet: u32, search: alephgrid_core::SheetSearch, #[serde(default)] #[ts(optional, as = "Option<u64>")] from: u64, #[serde(default)] #[ts(optional, as = "Option<bool>")] backwards: bool, #[serde(default)] #[ts(optional, as = "Option<bool>")] count: bool, #[serde(default)] #[ts(optional, as = "Option<alephgrid_core::CellArea>")] area: Option<alephgrid_core::CellArea> },
    /// Replace in every matching cell of a sheet, as one undo step; replies how many changed.
    /// With `area`, only in those cells.
    SheetReplace { sheet: u32, search: alephgrid_core::SheetSearch, replacement: String, #[serde(default)] #[ts(optional, as = "Option<alephgrid_core::CellArea>")] area: Option<alephgrid_core::CellArea> },
    /// The visible sheets with matches and their counts (S.04, all sheets).
    SheetFindAll { search: alephgrid_core::SheetSearch },
    /// Replace in every visible sheet as one undo step (S.04).
    SheetReplaceAll { search: alephgrid_core::SheetSearch, replacement: String },
    /// What `sheet_replace` (or, without `sheet`, `sheet_replace_all`) would change.
    SheetReplacePreview { #[serde(default)] #[ts(optional, as = "Option<u32>")] sheet: Option<u32>, search: alephgrid_core::SheetSearch, replacement: String, #[serde(default)] #[ts(optional, as = "Option<alephgrid_core::CellArea>")] area: Option<alephgrid_core::CellArea> },
    /// The comments of a sheet (S.11).
    Comments { sheet: u32 },
    /// Comment on a cell, or reply to a thread (S.11).
    AddComment { sheet: u32, row: u32, column: u32, text: String, #[serde(default)] #[ts(optional, as = "Option<String>")] parent: String,
        /// People the text names, from `comment_people`.
        #[serde(default)] #[ts(optional, as = "Option<Vec<String>>")] mentions: Vec<String> },
    /// The people a comment here may name. Empty on a server for one person.
    CommentPeople,
    /// Assign a thread to a person, or with no `to` to nobody.
    AssignComment { sheet: u32, comment: String, #[serde(default)] #[ts(optional, as = "Option<String>")] to: Option<String> },
    EditComment { sheet: u32, comment: String, text: String, #[serde(default)] #[ts(optional, as = "Option<Vec<String>>")] mentions: Option<Vec<String>> },
    ResolveComment { sheet: u32, comment: String, resolved: bool },
    DeleteComment { sheet: u32, comment: String },
    /// Borders on an area (S.01): kind all/outer/inner/top/bottom/left/right/none, weight thin/medium/
    /// thick/dashed/dotted/double, colour `#RRGGBB` or none for that of the text.
    SheetBorder { sheet: u32, area: alephgrid_core::CellArea, kind: String, weight: String, #[serde(default)] #[ts(optional, as = "Option<String>")] color: String, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    /// Sort the rows of a range by columns of it, keeping a header row (S.06).
    SheetSort { sheet: u32, area: alephgrid_core::CellArea, by: Vec<alephgrid_core::SortBy>, #[serde(default)] #[ts(optional, as = "Option<bool>")] header: bool, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    /// The workbook's own lists to sort by.
    SortLists,
    /// Replace them.
    SetSortLists { lists: Vec<alephgrid_core::SortList> },
    /// The charts placed on a sheet (S.09).
    SheetCharts { sheet: u32 },
    /// The numbers of a Table's column in buckets, for a histogram; null when it has none.
    TableBuckets {
        table: String,
        column: String,
        #[serde(default)] #[ts(optional, as = "Option<Vec<alephgrid_core::Filter>>")] filters: Vec<alephgrid_core::Filter>,
        #[serde(default)] #[ts(optional, as = "Option<u32>")] bins: Option<u32>,
        #[serde(default)] #[ts(optional, as = "Option<f64>")] bin_size: Option<f64>,
    },
    /// Records of a Table as points, for a scatter chart (two columns) or a bubble chart (three).
    /// A large Table gives a sample.
    TablePoints {
        table: String,
        columns: Vec<String>,
        #[serde(default)] #[ts(optional, as = "Option<Vec<alephgrid_core::Filter>>")] filters: Vec<alephgrid_core::Filter>,
    },
    /// How a column of a Table is spread, for a box chart: one box for each value of `by`.
    TableBoxes {
        table: String,
        column: String,
        #[serde(default)] #[ts(optional, as = "Option<String>")] by: Option<String>,
        #[serde(default)] #[ts(optional, as = "Option<Vec<alephgrid_core::Filter>>")] filters: Vec<alephgrid_core::Filter>,
    },
    /// The cells of a sheet named by its stable id, for a chart that stands on another sheet.
    ChartCells { sheet_id: u32, area: alephgrid_core::CellArea },
    /// Move a chart to the sheet `to`, or to a new sheet of its own named `new_sheet`. It goes on
    /// reading the cells it reads.
    MoveChart {
        sheet: u32,
        chart: String,
        #[serde(default)] #[ts(optional, as = "Option<u32>")] to: Option<u32>,
        #[serde(default)] #[ts(optional, as = "Option<String>")] new_sheet: Option<String>,
    },
    /// The chart templates kept in the workbook.
    ChartTemplates,
    /// Keep a chart template; one of the same name is replaced.
    SaveChartTemplate { template: alephgrid_core::ChartTemplate },
    DeleteChartTemplate { name: String },
    /// Replace the charts placed on a sheet (S.09).
    SetSheetCharts { sheet: u32, charts: Vec<alephgrid_core::SheetChart> },
    /// Write a summary as one step: a block of cells with a heading row, the names under it,
    /// then the results, on `sheet` or on a new sheet named `new_sheet`. `formulas` replace
    /// the values they stand on; `widths` are the columns' pixels (0 leaves one as it is).
    SheetPlaceSummary {
        #[serde(default)] #[ts(optional, as = "Option<u32>")] sheet: Option<u32>,
        #[serde(default)] #[ts(optional, as = "Option<String>")] new_sheet: Option<String>,
        row: u32,
        column: u32,
        cells: Vec<Vec<alephgrid_core::PastedCell>>,
        #[serde(default)] #[ts(optional, as = "Option<Vec<alephgrid_core::SheetInput>>")] formulas: Vec<alephgrid_core::SheetInput>,
        #[serde(default)] #[ts(optional, as = "Option<Vec<u32>>")] widths: Vec<u32>,
        /// The last row adds up the ones above it: a line goes over it.
        #[serde(default)] #[ts(optional, as = "Option<bool>")] total: bool,
        #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64>,
    },
    /// A sheet's conditional colours and validation rules (S.10).
    SheetRules { sheet: u32 },
    SetSheetRules { sheet: u32, rules: alephgrid_core::SheetRules },
    /// The locks of every sheet that has some.
    SheetLocks,
    /// Lock a sheet or cells of it, or take locks off. Owners only.
    SetSheetLocks {
        sheet: u32,
        locks: alephgrid_core::SheetLocks,
        /// A password an editor can take the lock off with, and other spreadsheets ask for. Empty
        /// takes the one there is away; absent, `locks.has_password` says whether it stays.
        #[serde(default)] #[ts(optional, as = "Option<String>")] password: Option<String>,
    },
    /// Take the lock off a whole sheet: an owner at once, an editor with its password.
    UnprotectSheet { sheet: u32, #[serde(default)] #[ts(optional, as = "Option<String>")] password: Option<String> },
    /// Whether the workbook's sheets are protected: none can be added, deleted, renamed, moved, hidden or shown.
    WorkbookStructure,
    /// Protect the workbook's sheets, or take that off. Owners only.
    SetWorkbookStructure { on: bool },
    /// The values the list rule of a cell offers.
    SheetRuleList { sheet: u32, row: u32, column: u32 },
    /// What entering `value` in a cell would break, and how to tell the person; null for nothing.
    SheetRuleCheck { sheet: u32, row: u32, column: u32, value: String },
    /// Make cells checkboxes, or ordinary cells again.
    SheetCheckboxes { sheet: u32, area: alephgrid_core::CellArea, on: bool },
    /// The cells of an area that hold what their rule does not allow.
    SheetRuleProblems { sheet: u32, area: alephgrid_core::CellArea },
    /// Where the points of the sheet's colour scales and bars are now.
    SheetRuleScales { sheet: u32 },
    /// Move a sheet's tab to where visible sheet `to` is (S.07).
    SheetReorder { sheet: u32, to: u32 },
    /// When the sheets' formulas are calculated, and whether results may be out of date.
    Calculation,
    SetCalculation { options: alephgrid_core::CalculationOptions },
    /// Calculate now: every sheet, or one.
    Calculate { #[serde(default)] #[ts(optional, as = "Option<u32>")] sheet: Option<u32> },
    /// Cells whose values came from other workbooks when a file was imported.
    BookLinks,
    /// Forget the links to one of those workbooks, by its name, or to all; the values stay.
    BookLinksBreak { #[serde(default)] #[ts(optional, as = "Option<String>")] book: Option<String> },
    /// Hide a sheet's tab, list hidden sheets, show one again (S.07).
    SheetHide { sheet: u32 },
    HiddenSheets,
    SheetUnhide { name: String },
    /// Copy a sheet into a new one after it (S.07).
    SheetDuplicate { sheet: u32 },
    /// Colour a sheet's tab, `#RRGGBB` or empty (S.07).
    SheetColor { sheet: u32, color: String },
    /// Freeze the first columns of a sheet (S.05; 0 unfreezes), and the first `rows` rows
    /// when given (frozen rows stay otherwise).
    SheetFreeze { sheet: u32, columns: u32, #[serde(default)] #[ts(optional, as = "Option<u32>")] rows: Option<u32> },
    /// A sheet's frozen panes and the rows and columns that differ from the default (S.05).
    SheetLayout { sheet: u32 },
    /// Set the width or height (grid pixels) of `count` columns or rows from `start` (S.05).
    SheetResize { sheet: u32, axis: alephgrid_core::Axis, start: u32, count: u32, size: u32 },
    /// Hide or show `count` columns or rows from `start` (S.05).
    /// The links on a sheet's cells.
    SheetLinks { sheet: u32 },
    /// Link a cell; an empty target takes the link off. `text` is written in the cell.
    SheetLinkSet { sheet: u32, row: u32, column: u32, target: String, #[serde(default)] #[ts(optional, as = "Option<String>")] text: Option<String> },
    /// The number for the cell `by` that makes the formula in `cell` give `goal`. Changes nothing.
    GoalSeek { cell: alephgrid_core::CellPlace, goal: f64, by: alephgrid_core::CellPlace },
    /// The data tables of a sheet: ranges that show a formula for many values of its inputs.
    SheetDataTables { sheet: u32 },
    /// Make a data table, or change the input cells of the one on the same range.
    SheetDataTableSet { sheet: u32, table: alephgrid_core::DataTable, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    /// Forget a data table; its results stay as values unless `clear`.
    SheetDataTableDelete { sheet: u32, area: alephgrid_core::CellArea, #[serde(default)] #[ts(optional, as = "Option<bool>")] clear: bool },
    /// Work the data tables of a sheet out again.
    SheetDataTablesRecalculate { sheet: u32 },
    /// Named sets of values for cells of a sheet.
    SheetScenarios { sheet: u32 },
    /// Add a scenario, or change the one called `was`.
    SheetScenarioSet { sheet: u32, #[serde(default)] #[ts(optional, as = "Option<String>")] was: Option<String>, scenario: alephgrid_core::Scenario },
    SheetScenarioDelete { sheet: u32, name: String },
    /// Write a scenario's values into its cells.
    SheetScenarioShow { sheet: u32, name: String },
    /// Compare the result cells under every scenario on a new sheet.
    SheetScenarioReport { sheet: u32, results: Vec<alephgrid_core::CellSpot> },
    /// Look for the values that serve an aim best. Changes nothing. `run` is a name the client
    /// makes up, for `solve_progress` and `solve_stop`.
    Solve { sheet: u32, model: alephgrid_core::SolveModel, run: String },
    SolveProgress { run: String },
    /// Ask a run to end: it answers with the best it has.
    SolveStop { run: String },
    /// Make a sheet with a forecast and its chart.
    SheetForecast { sheet: u32, plan: alephgrid_core::ForecastPlan },
    /// Add a subtotal under every run of a value, with groups that fold.
    SheetSubtotals { sheet: u32, plan: alephgrid_core::SubtotalPlan, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    SheetSubtotalsRemove { sheet: u32, area: alephgrid_core::CellArea, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    /// Combine several ranges into one.
    SheetConsolidate { plan: alephgrid_core::ConsolidatePlan },
    /// Filter rows by criteria in cells, in place or as a copy.
    SheetAdvancedFilter { sheet: u32, filter: alephgrid_core::AdvancedFilter, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    /// What the pattern of the results typed in a column gives for its empty cells. Changes
    /// nothing.
    SheetFlashFill { sheet: u32, row: u32, column: u32 },
    /// The pictures on a sheet.
    SheetImages { sheet: u32 },
    /// The shapes, text boxes and icons of a sheet, the lowest first.
    SheetShapes { sheet: u32 },
    /// Add, change, delete or reorder shapes, as one step.
    SheetShapesEdit { sheet: u32, edit: alephgrid_core::ShapeEdit },
    /// The file of a picture.
    ImageData { file: String },
    /// Put a picture on a sheet: `data` is a PNG, JPEG, GIF or WebP file in base64.
    SheetImageAdd { sheet: u32, data: String, place: alephgrid_core::ImagePlace },
    /// Move, size or describe a picture; without `place` it is deleted.
    SheetImageSet { sheet: u32, image: String, #[serde(default)] #[ts(optional, as = "Option<alephgrid_core::ImagePlace>")] place: Option<alephgrid_core::ImagePlace> },
    /// The sparklines of a sheet, with their numbers now.
    SheetSparklines { sheet: u32 },
    /// Draw `data` in the cells of `into`; without `data` and `kind` take out what is drawn there.
    SheetSparklinesSet { sheet: u32, into: alephgrid_core::CellArea, #[serde(default)] #[ts(optional, as = "Option<alephgrid_core::CellArea>")] data: Option<alephgrid_core::CellArea>, #[serde(default)] #[ts(optional, as = "Option<alephgrid_core::SparkKind>")] kind: Option<alephgrid_core::SparkKind> },
    /// The notes on a sheet's cells.
    SheetNotes { sheet: u32 },
    /// Write the note of a cell; an empty text takes it off.
    SheetNoteSet { sheet: u32, row: u32, column: u32, text: String },
    /// What a cell reads and what reads it, one step each way, on all sheets.
    SheetTrace { sheet: u32, row: u32, column: u32 },
    /// The parts of a cell's formula, in the order they are worked out, and what each gives.
    SheetFormulaSteps { sheet: u32, row: u32, column: u32 },
    /// Cells of an area that may hold a mistake.
    SheetChecks { sheet: u32, area: alephgrid_core::CellArea },
    /// Cells by what they are (blanks, formulas, errors, …), in `area` or on the whole sheet.
    /// The region or array is the one around (`row`, `column`).
    SheetSpecial {
        sheet: u32, kind: alephgrid_core::SpecialKind, row: u32, column: u32,
        #[serde(default)] #[ts(optional, as = "Option<alephgrid_core::CellArea>")] area: Option<alephgrid_core::CellArea>,
    },
    /// How many rows repeat an earlier one.
    CountRepeats { place: alephgrid_core::Repeats },
    /// Remove them; the first of each stays.
    RemoveRepeats { place: alephgrid_core::Repeats },
    /// What splitting a column of text makes.
    PreviewSplit { place: alephgrid_core::SplitPlace, by: alephgrid_core::SplitBy },
    /// Split it; `replace` lets the parts write over filled cells. `names`, one for each part,
    /// are what the columns are called instead of what the preview says.
    SplitColumn { place: alephgrid_core::SplitPlace, by: alephgrid_core::SplitBy, #[serde(default)] #[ts(optional, as = "Option<bool>")] replace: bool, #[serde(default)] #[ts(optional, as = "Option<Vec<String>>")] names: Option<Vec<String>> },
    /// The groups of rows and columns that fold away.
    SheetOutline { sheet: u32 },
    /// How a sheet is printed.
    SheetPageSetup { sheet: u32 },
    /// Set it. The whole record is written, as one step.
    SetSheetPageSetup { sheet: u32, setup: alephgrid_core::PageSetup },
    /// Group lines, or take them out of the innermost group that holds them.
    SheetGroup { sheet: u32, axis: alephgrid_core::Axis, start: u32, count: u32, on: bool },
    /// Fold or unfold the group of exactly these lines.
    SheetFold { sheet: u32, axis: alephgrid_core::Axis, start: u32, count: u32, collapsed: bool },
    /// Show the groups down to a level, from 1 (none), and fold the deeper ones.
    SheetFoldLevel { sheet: u32, axis: alephgrid_core::Axis, level: u32 },
    SheetSetHidden { sheet: u32, axis: alephgrid_core::Axis, start: u32, count: u32, hidden: bool },
    /// Merge an area (or unmerge the merges in it) (S.05).
    SheetMerge { sheet: u32, area: alephgrid_core::CellArea, mode: alephgrid_core::MergeMode },
    /// The longest shown texts of a column, for auto-fit (S.05).
    SheetColumnTexts { sheet: u32, column: u32 },
    /// The distinct shown values of a range's column below its header row (S.06).
    SheetRangeValues { sheet: u32, area: alephgrid_core::CellArea, header: bool, column: u32 },
    SheetNumbers { sheet: u32, area: alephgrid_core::CellArea },
    /// Show the data rows of a range whose `column` shows one of `keep`, hide the others;
    /// no `keep` shows them all again (S.06). With `color` it goes by the colour of the cell or
    /// of its text instead. Returns the number of rows hidden.
    SheetFilter { sheet: u32, area: alephgrid_core::CellArea, header: bool, column: u32, #[serde(default)] #[ts(optional, as = "Option<Vec<String>>")] keep: Option<Vec<String>>, #[serde(default)] #[ts(optional, as = "Option<alephgrid_core::ColorFilter>")] color: Option<alephgrid_core::ColorFilter> },
    /// The colours of the cells of a range's column, and of their text.
    SheetRangeColors { sheet: u32, area: alephgrid_core::CellArea, header: bool, column: u32 },
    /// Clear every format of an area; values stay.
    SheetClearFormat { sheet: u32, area: alephgrid_core::CellArea, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    /// Paste `source` of `from_sheet` at (`row`, `column`) of `sheet`, translating formulas.
    SheetPaste {
        from_sheet: u32,
        source: alephgrid_core::CellArea,
        sheet: u32,
        row: u32,
        column: u32,
        #[serde(default = "default_paste_mode")] #[ts(optional, as = "Option<alephgrid_core::PasteMode>")] mode: alephgrid_core::PasteMode,
        #[serde(default)] #[ts(optional, as = "Option<bool>")] transpose: bool,
        /// Layouts (see `SheetInfo::layout`) of the target sheet and of `from_sheet`.
        #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64>,
        #[serde(default)] #[ts(optional, as = "Option<u64>")] source_layout: Option<u64>,
        /// Repeat the copied cells over an area of this size (both, or neither).
        #[serde(default)] #[ts(optional, as = "Option<u32>")] rows: Option<u32>,
        #[serde(default)] #[ts(optional, as = "Option<u32>")] columns: Option<u32>,
        /// The pasted columns take the widths of the copied ones (not with `transpose`).
        #[serde(default)] #[ts(optional, as = "Option<bool>")] widths: bool,
    },
    /// Paste cells copied in another app (read from its HTML table clipboard data or its
    /// text) at (`row`, `column`): values, text kept as text, formats, and (when `mode`
    /// takes formulas) formulas given in R1C1 notation that parse here.
    SheetPasteCells {
        sheet: u32,
        row: u32,
        column: u32,
        cells: Vec<Vec<alephgrid_core::PastedCell>>,
        #[serde(default = "default_paste_mode")] #[ts(optional, as = "Option<alephgrid_core::PasteMode>")] mode: alephgrid_core::PasteMode,
        #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64>,
        /// The highest label of the table columns the cells were copied from (the pasted area
        /// is labelled with it, so agents read it masked; `sheetlabels.rs`).
        #[serde(default)] #[ts(optional, as = "Option<alephgrid_core::Label>")] label: Option<alephgrid_core::Label>,
        #[serde(default)] #[ts(optional, as = "Option<alephgrid_core::Mask>")] mask: Option<alephgrid_core::Mask>,
        /// Where they came from (`orders.ssn`), for the label's note.
        #[serde(default)] #[ts(optional, as = "Option<String>")] source: Option<String>,
        /// The cells of this workbook that the values were copied from; their labels go along.
        #[serde(default)] #[ts(optional, as = "Option<Vec<alephgrid_core::SheetRange>>")] reads: Vec<alephgrid_core::SheetRange>,
        /// Merged cells, borders and column widths that come with them.
        #[serde(default)] #[ts(optional, as = "Option<alephgrid_core::PasteShape>")] shape: Option<alephgrid_core::PasteShape>,
    },
    /// Cut and paste: `source` of `from_sheet` (default: `sheet`) moves to (`row`, `column`)
    /// of `sheet`; references to the moved cells follow them, also to another sheet.
    SheetMove {
        sheet: u32,
        source: alephgrid_core::CellArea,
        row: u32,
        column: u32,
        #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64>,
        #[serde(default)] #[ts(optional, as = "Option<u32>")] from_sheet: Option<u32>,
        /// The layout of `from_sheet` when it is another sheet.
        #[serde(default)] #[ts(optional, as = "Option<u64>")] source_layout: Option<u64>,
    },
    /// Copy a query's first rows into a new sheet. Fails with `too_large` when the result has
    /// more rows than a sheet copy holds, unless `allow_truncation`.
    CreateSheetFromQuery {
        name: String,
        sql: String,
        #[serde(default)] #[ts(optional, as = "Option<Vec<QueryParam>>")] params: Vec<QueryParam>,
        #[serde(default)] #[ts(optional, as = "Option<bool>")] allow_truncation: bool,
    },
    /// Copy the first rows of a table view (its sort and filters) into a new sheet.
    TableToSheet { view_id: u64, name: String },
    /// Saved (live) views of a table, or of every table.
    SavedViews { #[serde(default)] #[ts(optional, as = "Option<String>")] table: String },
    /// Create a saved view, or update the one with id `saved`. (Op parameters cannot be
    /// called `id`: that is the request frame's own id.)
    SaveView {
        #[serde(default)] #[ts(optional, as = "Option<String>")] saved: String,
        name: String,
        spec: ViewSpec,
        #[serde(default)] #[ts(optional, as = "Option<std::collections::BTreeMap<String, f64>>")] widths: std::collections::BTreeMap<String, f64>,
    },
    RenameSavedView { saved: String, name: String },
    DeleteSavedView { saved: String },
    /// Copy a view's current rows into a new table (a snapshot).
    TableFromView { view_id: u64, name: String },
    SheetToTable { sheet: u32, name: String, #[serde(default)] #[ts(optional, as = "Option<u64>")] layout: Option<u64> },
    /// Committed changes after revision `after`, oldest first.
    History { #[serde(default)] #[ts(optional, as = "Option<u64>")] after: u64, #[serde(default = "default_history")] #[ts(optional, as = "Option<usize>")] limit: usize },
    /// Every table with its columns (schema browser, autocomplete).
    Schema,
    /// Write a query's complete result to a file; download it once from
    /// `/api/workbooks/{id}/downloads/{download}`.
    ExportQuery {
        sql: String,
        #[serde(default)] #[ts(optional, as = "Option<Vec<QueryParam>>")] params: Vec<QueryParam>,
        #[serde(default = "default_export_format")] #[ts(optional, as = "Option<ExportFormat>")] format: ExportFormat,
    },
    /// Apply an INSERT, UPDATE or DELETE as one change (record ids, revision, history).
    SqlChange { sql: String, #[serde(default)] #[ts(optional, as = "Option<Vec<QueryParam>>")] params: Vec<QueryParam> },
    SavedQueries,
    QueryVersions { saved: String },
    /// Create a saved query, or update the one with id `saved` (a new version when the SQL
    /// or parameters changed).
    SaveQuery {
        #[serde(default)] #[ts(optional, as = "Option<String>")] saved: String,
        name: String,
        #[serde(default = "default_query_kind")] #[ts(optional, as = "Option<QueryKind>")] kind: QueryKind,
        sql: String,
        #[serde(default)] #[ts(optional, as = "Option<Vec<QueryParam>>")] params: Vec<QueryParam>,
    },
    RenameQuery { saved: String, name: String },
    DeleteQuery { saved: String },
    /// Tables made from queries, with how they were computed and whether they are stale.
    Materialized,
    /// Recompute a table made from a query (all or nothing).
    RefreshMaterialized { table: String },
    /// Cancel this connection's request `request`: removed if it is waiting, interrupted if
    /// it runs. A change that already committed stays committed.
    Cancel { request: u64 },
    /// Recalculate a table's stored formula results in the background (F.09); for retrying
    /// after a failure or cancellation. Replies at once; `table_changed` follows when done.
    Recalculate { table: String },
    /// Cancel the background recalculation of a table's stored results; the last committed
    /// results stay, flagged. False when none runs.
    CancelRecalculation { table: String },
}

/// Default for the most rows copied from a table or query into a sheet (sheets keep every
/// cell in memory). Set with `--sheet-copy-rows`.
pub const SHEET_COPY_ROWS: usize = 100_000;

fn default_limit() -> usize {
    500
}

fn default_demo_rows() -> u64 {
    1_000_000
}

/// Where a summary was written.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct SummaryPlaced {
    pub sheet: alephgrid_core::SheetInfo,
    pub area: alephgrid_core::CellArea,
}

fn default_history() -> usize {
    100
}

fn default_paste_mode() -> alephgrid_core::PasteMode {
    alephgrid_core::PasteMode::All
}

fn default_value_limit() -> usize {
    500
}

fn default_export_format() -> ExportFormat {
    ExportFormat::Csv
}

fn default_steps() -> usize {
    20
}

fn default_feed() -> usize {
    50
}

fn default_query_kind() -> QueryKind {
    QueryKind::Query
}

/// What the connection's principal must be allowed to do in the workbook's space for `op`
/// (7.04). Every operation is listed, so a new one cannot be added without deciding.
pub fn required_caps(op: &Op) -> &'static [Cap] {
    use Op::*;
    const VIEW: &[Cap] = &[Cap::View];
    const EDIT: &[Cap] = &[Cap::Edit];
    const QUERY: &[Cap] = &[Cap::Query];
    const EDIT_QUERY: &[Cap] = &[Cap::Edit, Cap::Query];
    match op {
        Analyze { .. } | Analyses | Dashboards | Dashboard { .. } | Validations { .. } | PreviewTransform { .. } | InspectFormula { .. }
        | ExportNotes { .. } | Drill { .. } | ReplacePreview { .. } | Presentation { .. } | TableRuleValues { .. } | TableRuleMarks { .. } | TableTotals { .. } | SheetSlicers { .. } | SheetPivots { .. } | TableUses { .. } | PivotColumns { .. } | PivotItems { .. } | PivotRows { .. } | Functions | FunctionUsage { .. } | Tables | OpenView { .. }
        | UpdateView { .. } | ViewInfo { .. } | CloseView { .. } | Fetch { .. } | Stats { .. } | ColumnValues { .. } | FindInView { .. } | SheetFind { .. } | SheetFindAll { .. } | SheetReplacePreview { .. } | Comments { .. } | HiddenSheets | SheetRules { .. } | SheetPageSetup { .. } | SheetLinks { .. } | SheetNotes { .. } | SheetSparklines { .. } | SheetImages { .. } | ImageData { .. } | GoalSeek { .. } | SheetDataTables { .. } | SheetScenarios { .. } | Solve { .. } | SolveProgress { .. } | SolveStop { .. } | SheetFlashFill { .. } | SheetTrace { .. } | SheetFormulaSteps { .. } | SheetChecks { .. } | SheetSpecial { .. } | CountRepeats { .. } | PreviewSplit { .. } | SheetOutline { .. } | SheetLocks | WorkbookStructure | SheetRuleList { .. } | SheetRuleCheck { .. } | SheetShapes { .. } | CommentPeople | SheetRuleProblems { .. } | SheetRuleScales { .. } | SheetCharts { .. } | TableBuckets { .. } | TablePoints { .. } | TableBoxes { .. } | ChartTemplates | ChartCells { .. } | SheetLayout { .. } | SheetColumnTexts { .. } | SheetRangeValues { .. } | SheetRangeColors { .. } | SortLists | SheetNumbers { .. } | Sheets | SheetFetch { .. } | SheetNames
        | Calculation | BookLinks | SheetFormatPreview { .. } | SheetCellStyles | SheetShows { .. } | SheetCellDetail { .. } | SheetRegion { .. } | SheetCheckFormula { .. } | SavedViews { .. } | History { .. } | Steps { .. } | AgentFeed { .. } | Schema | SavedQueries
        | QueryVersions { .. } | Materialized | Cancel { .. } | SheetTableFetch { .. } | ViewRecords { .. } | RecordPlaces { .. } | SourceDrafts { .. } | AreaRead { .. } | AreaStats { .. } | AreaEdge { .. } => VIEW,
        TestFunction { definition } if definition.kind == alephgrid_core::FunctionKind::Sql => QUERY,
        // Running Python is publishing-level: it executes the code (in a worker).
        TestFunction { definition } if definition.kind == alephgrid_core::FunctionKind::Python => &[Cap::Publish],
        TestFunction { .. } => VIEW,
        Query { .. } | ViewSql { .. } => QUERY,
        ExportQuery { .. } => &[Cap::Query, Cap::Export],
        PublishFunction { .. } | PinFunctions { .. } | DeleteFunction { .. } | RenameFunction { .. } => &[Cap::Publish],
        AgentWritingSet { .. } | AssistantSet { .. } | SetSheetLocks { .. } | SetWorkbookStructure { .. } => &[Cap::ManageSpace],
        // Who is no owner needs the password as well (`write`).
        UnprotectSheet { .. } => EDIT,
        AddComment { .. } => &[Cap::Comment],
        // Anyone who sees the workbook may ask; what it changes is decided call by call, with
        // the person's role (`direct.rs`).
        AssistantState | AssistantSend { .. } | AssistantStop | AssistantClear => VIEW,
        AssistantSql { .. } => QUERY,
        RefreshFunctions => &[Cap::Edit],
        CreateTableFromQuery { .. } | CreateSheetFromQuery { .. } | SqlChange { .. } | RefreshMaterialized { .. } => EDIT_QUERY,
        SaveAnalysis { .. } | DeleteAnalysis { .. } | SaveDashboard { .. } | DeleteDashboard { .. } | SetValidations { .. }
        | ApplyTransform { .. } | MaterializeAnalysis { .. } | ReplaceApply { .. } | ReplaceUndo { .. } | SavePresentation { .. } | SheetSlicerAdd { .. } | SheetSlicerSet { .. } | PivotCreate { .. } | PivotSet { .. } | PivotMove { .. } | PivotRefresh { .. } | PivotDelete { .. } | RangeToTable { .. } | TableToRange { .. }
        | Edit { .. } | InsertRows { .. } | DeleteRows { .. } | SourceDraftsResolve { .. } | TableFill { .. } | AreaWrite { .. } | StepUndo { .. } | StepRedo { .. } | AgentStop { .. } | AgentResume { .. } | Undo { .. } | AddColumn { .. } | AddFormulaColumn { .. } | UpdateFormula { .. } | CalculatedColumn { .. } | ConvertToValues { .. }
        | DropColumn { .. } | RenameColumn { .. } | CreateDemoTable { .. } | DropTable { .. } | RenameTable { .. } | SheetCreate { .. }
        | SheetRename { .. } | SheetDelete { .. } | SheetSet { .. } | SheetUndo | SheetRedo | SheetInsertRows { .. }
        | SheetDeleteRows { .. } | SheetInsertColumns { .. } | SheetDeleteColumns { .. } | SheetShiftCells { .. } | SetSortLists { .. } | SheetDefineName { .. }
        | SheetUpdateName { .. } | SheetDeleteName { .. } | SheetFill { .. } | SheetDragFill { .. } | SheetStyle { .. } | SheetFreeze { .. } | SheetResize { .. } | SheetSetHidden { .. } | SheetLinkSet { .. } | SheetNoteSet { .. } | SheetImageAdd { .. } | SheetImageSet { .. } | SheetSparklinesSet { .. } | SetSheetPageSetup { .. } | RemoveRepeats { .. } | SplitColumn { .. } | SheetGroup { .. } | SheetFold { .. } | SheetFoldLevel { .. } | SheetMerge { .. } | SheetFilter { .. } | AssignComment { .. } | SheetCheckboxes { .. } | SheetShapesEdit { .. } | EditComment { .. } | ResolveComment { .. } | DeleteComment { .. } | SheetDuplicate { .. } | SheetHide { .. } | SheetReorder { .. } | SetSheetRules { .. } | SetSheetCharts { .. } | MoveChart { .. } | SaveChartTemplate { .. } | DeleteChartTemplate { .. } | SheetPlaceSummary { .. } | SheetUnhide { .. } | SheetSort { .. } | SheetBorder { .. } | SheetColor { .. } | SheetReplace { .. } | SheetReplaceAll { .. } | SheetClearFormat { .. } | SheetPaste { .. } | SheetPasteCells { .. } | SheetMove { .. }
        | SheetFormatCells { .. } | SheetCellStyle { .. } | SheetCellStyleSave { .. } | SheetCellStyleDelete { .. } | SheetShowsSet { .. } | SetCalculation { .. } | Calculate { .. } | BookLinksBreak { .. }
        | TableToSheet { .. } | SaveView { .. } | RenameSavedView { .. } | DeleteSavedView { .. } | TableFromView { .. }
        | SheetToTable { .. } | SaveQuery { .. } | RenameQuery { .. } | DeleteQuery { .. } | Recalculate { .. } | TableViewSet { .. }
        | SheetDataTableSet { .. } | SheetDataTableDelete { .. } | SheetDataTablesRecalculate { .. } | SheetScenarioSet { .. } | SheetScenarioDelete { .. } | SheetScenarioShow { .. } | SheetScenarioReport { .. }
        | SheetForecast { .. } | SheetSubtotals { .. } | SheetSubtotalsRemove { .. } | SheetConsolidate { .. } | SheetAdvancedFilter { .. }
        | CancelRecalculation { .. } => EDIT,
    }
}

/// Where a request runs (see `sched.rs`): `(is_write, class)`; `None` is answered at once.
pub(crate) fn classify(op: &Op) -> Option<(bool, Class)> {
    use Op::*;
    match op {
        Analyses | Dashboards | Dashboard { .. } | Drill { .. } | ExportNotes { .. } | Validations { .. } | PreviewTransform { .. } | InspectFormula { .. } | Presentation { .. } | TableRuleMarks { .. } | SheetSlicers { .. } | SheetPivots { .. } | TableUses { .. } | Functions | FunctionUsage { .. } | Tables | ViewInfo { .. } | Fetch { .. } | Stats { .. } | Comments { .. } | HiddenSheets | SheetRules { .. } | SheetPageSetup { .. } | SheetLinks { .. } | SheetNotes { .. } | SheetSparklines { .. } | SheetImages { .. } | ImageData { .. } | GoalSeek { .. } | SheetDataTables { .. } | SheetScenarios { .. } | SolveProgress { .. } | SolveStop { .. } | SheetTrace { .. } | SheetFormulaSteps { .. } | SheetChecks { .. } | SheetSpecial { .. } | CountRepeats { .. } | PreviewSplit { .. } | SheetOutline { .. } | SheetLocks | WorkbookStructure | SheetRuleList { .. } | SheetRuleCheck { .. } | SheetShapes { .. } | CommentPeople | SheetRuleProblems { .. } | SheetRuleScales { .. } | SheetCharts { .. } | ChartTemplates | ChartCells { .. } | SheetLayout { .. } | SheetColumnTexts { .. } | SheetRangeValues { .. } | SheetRangeColors { .. } | SortLists | SheetNumbers { .. } | Sheets | SheetFetch { .. } | SheetNames | SheetCellDetail { .. } | SheetRegion { .. } | SheetCheckFormula { .. } | SavedViews { .. } | History { .. } | Steps { .. } | AgentFeed { .. }
        | Calculation | BookLinks | SheetFormatPreview { .. } | SheetCellStyles | SheetShows { .. } | Schema | SavedQueries | QueryVersions { .. } | Materialized | ViewSql { .. } | SheetTableFetch { .. } | ViewRecords { .. } | RecordPlaces { .. } | SourceDrafts { .. } | AreaStats { .. } | AreaEdge { .. } => Some((false, Class::Interactive)),
        Solve { .. } | SheetFlashFill { .. } | TableRuleValues { .. } | TableTotals { .. } | PivotColumns { .. } | PivotItems { .. } | PivotRows { .. } | AreaRead { .. } | Analyze { .. } | TableBuckets { .. } | TablePoints { .. } | TableBoxes { .. } | ColumnValues { .. } | FindInView { .. } | SheetFind { .. } | SheetFindAll { .. } | SheetReplacePreview { .. } | ReplacePreview { .. } | TestFunction { .. } | OpenView { .. } | UpdateView { .. } | Query { .. } | ExportQuery { .. } => Some((false, Class::Bulk)),
        CloseView { .. } | Cancel { .. } | CancelRecalculation { .. } | Recalculate { .. } => None,
        // Beside the queue: they wait for a provider, never for the workbook.
        AssistantState | AssistantSend { .. } | AssistantStop | AssistantClear | AssistantSql { .. } => None,
        SheetDataTableSet { .. } | SheetDataTablesRecalculate { .. } | SheetScenarioReport { .. } | SheetForecast { .. } | SheetSubtotals { .. } | SheetSubtotalsRemove { .. } | SheetConsolidate { .. } | SheetAdvancedFilter { .. }
        | MaterializeAnalysis { .. } | ApplyTransform { .. } | ReplaceApply { .. } | ReplaceUndo { .. } | PublishFunction { .. } | PinFunctions { .. } | DeleteFunction { .. } | RenameFunction { .. } | RefreshFunctions | CreateTableFromQuery { .. } | CreateDemoTable { .. } | CreateSheetFromQuery { .. } | TableToSheet { .. }
        | TableFromView { .. } | SheetToTable { .. } | RangeToTable { .. } | TableToRange { .. } | SqlChange { .. } | RefreshMaterialized { .. } => Some((true, Class::Bulk)),
        _ => Some((true, Class::Interactive)),
    }
}

/// The open view an op names, if any. Views belong to the connection that opened them: one
/// session may not read, re-point or close another's view, nor write through it.
fn view_named(op: &Op) -> Option<u64> {
    match op {
        Op::UpdateView { view_id, .. } | Op::ViewInfo { view_id } | Op::CloseView { view_id } | Op::Fetch { view_id, .. }
        | Op::Stats { view_id, .. } | Op::FindInView { view_id, .. } | Op::ViewRecords { view_id, .. } => Some(*view_id),
        _ => view_of(op),
    }
}

/// The view a change reads positions from, if any.
fn view_of(op: &Op) -> Option<u64> {
    match op {
        Op::Edit { view_id, .. } | Op::InsertRows { view_id, .. } | Op::DeleteRows { view_id, .. } | Op::TableFill { view_id, .. } | Op::AreaWrite { view_id, .. }
        | Op::TableToSheet { view_id, .. } | Op::TableFromView { view_id, .. } => Some(*view_id),
        Op::ReplacePreview { spec } | Op::ReplaceApply { spec, .. } => spec.rows.as_ref().map(|r| r.view_id),
        _ => None,
    }
}

/// `SheetSet` → `sheet_set`.
fn op_name(op: &Op) -> String {
    let decl = format!("{op:?}");
    let name: String = decl.chars().take_while(|c| c.is_alphanumeric()).collect();
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// `B2:D10`, or `B2` for one cell.
fn address(row: u32, column: u32, rows: u32, columns: u32) -> String {
    let cell = |r: u32, c: u32| format!("{}{}", alephgrid_core::sheets::column_name(c), r as u64 + 1);
    let first = cell(row, column);
    if rows <= 1 && columns <= 1 {
        return first;
    }
    format!("{first}:{}", cell(row.saturating_add(rows.max(1) - 1), column.saturating_add(columns.max(1) - 1)))
}

/// `B`, or `B:D`.
fn letters(at: u32, count: u32) -> String {
    let name = alephgrid_core::sheets::column_name;
    if count <= 1 { name(at) } else { format!("{}:{}", name(at), name(at.saturating_add(count - 1))) }
}

/// A short sentence for the history. Names and counts only: what was typed or pasted is not
/// repeated, and an operation without a sentence gets its name.
fn summary(op: &Op) -> String {
    let area = |a: &alephgrid_core::CellArea| address(a.row, a.column, a.rows, a.columns);
    let on = |axis: &alephgrid_core::Axis, start: u32, count: u32| match axis {
        alephgrid_core::Axis::Columns => format!("columns {}", letters(start, count)),
        alephgrid_core::Axis::Rows => format!("rows {} to {}", start as u64 + 1, start as u64 + count.max(1) as u64),
    };
    match op {
        Op::Edit { edits, .. } => format!("Changed {}", counted(edits.len() as u64, "table cell")),
        Op::InsertRows { at, count, .. } => format!("Inserted {} at record {}", counted(*count, "record"), at.saturating_add(1)),
        Op::DeleteRows { count, .. } => format!("Deleted {}", counted(*count, "record")),
        Op::TableFill { column, target, .. } => format!("Filled {} of {column:?}", counted(target.len() as u64, "cell")),
        Op::AreaWrite { edits, cells, .. } => format!("Changed {} and {}", counted(edits.len() as u64, "table cell"), counted(cells.len() as u64, "cell")),
        Op::AgentWritingSet { writing } => match writing.mode {
            crate::governance::direct::AgentWriteMode::Direct => match writing.when_tainted {
                Some(crate::governance::direct::TaintedWrites::Apply) => "Let agents' small changes apply at once, also after they read text".into(),
                Some(crate::governance::direct::TaintedWrites::Wait) => "Let agents' small changes apply at once, except after they read text".into(),
                None => "Let agents' small changes apply at once".into(),
            },
            crate::governance::direct::AgentWriteMode::Wait => "Made every change by an agent wait".into(),
        },
        Op::AgentStop { .. } => "Stopped an agent".into(),
        Op::AgentResume { .. } => "Let an agent go on".into(),
        Op::AssistantSet { on } => format!("Turned the assistant {}", if *on { "on" } else { "off" }),
        Op::StepUndo { step: Some(s) } => format!("Undid the change of revision {s}"),
        Op::StepUndo { step: None } => "Undid the last change".into(),
        Op::StepRedo { step: Some(s) } => format!("Redid the change of revision {s}"),
        Op::StepRedo { step: None } => "Redid the last change".into(),
        Op::Undo { revision: Some(r), redo } => format!("{} revision {r}", if *redo { "Put back" } else { "Took back" }),
        Op::Undo { revision: None, redo } => (if *redo { "Put back the last table change" } else { "Took back the last table change" }).to_string(),
        Op::SheetUndo => "Took back the last sheet change".into(),
        Op::SheetRedo => "Put back the last sheet change".into(),
        Op::AddColumn { table, name, .. } => format!("Added column {name:?} to {table:?}"),
        Op::AddFormulaColumn { table, name, .. } => format!("Added calculated column {name:?} to {table:?}"),
        Op::UpdateFormula { table, name, .. } => format!("Changed the formula of {name:?} in {table:?}"),
        Op::CalculatedColumn { input, .. } => format!("Entered a formula in {}", address(input.row, input.column, 1, 1)),
        Op::ConvertToValues { table, name } => format!("Turned calculated column {name:?} of {table:?} into values"),
        Op::DropColumn { table, name } => format!("Deleted column {name:?} of {table:?}"),
        Op::RenameColumn { table, name, new_name } => format!("Renamed column {name:?} of {table:?} to {new_name:?}"),
        Op::DropTable { table } => format!("Deleted table {table:?}"),
        Op::RenameTable { table, new_name, .. } => format!("Renamed table {table:?} to {new_name:?}"),
        Op::CreateDemoTable { rows } => format!("Added a demo table with {}", counted(*rows, "row")),
        Op::CreateTableFromQuery { name, .. } => format!("Made table {name:?} from a query"),
        Op::CreateSheetFromQuery { name, .. } => format!("Made sheet {name:?} from a query"),
        Op::MaterializeAnalysis { name, .. } => format!("Made table {name:?} from an analysis"),
        Op::ApplyTransform { table, name, .. } => format!("Made table {name:?} from {table:?}"),
        Op::RefreshMaterialized { table } => format!("Computed table {table:?} again"),
        Op::SqlChange { sql, .. } => format!("SQL: {}", sql.chars().take(200).collect::<String>()),
        Op::ReplaceApply { spec, .. } => format!("Replaced text in {:?}", spec.table),
        Op::ReplaceUndo { revision } => format!("Took back the replacement of revision {revision}"),
        Op::SetValidations { table, rules } => format!("Set {} for {table:?}", counted(rules.len() as u64, "rule")),
        Op::SavePresentation { table, .. } => format!("Changed how {table:?} is shown"),
        Op::TableViewSet { table, sort, filters, .. } => match (sort.len() as u64, filters.len() as u64) {
            (0, 0) => format!("Cleared the sort and filters of {table:?}"),
            (s, f) => format!("Set {} and {} on {table:?}", counted(s, "sort key"), counted(f, "filter")),
        },
        Op::SaveAnalysis { name, .. } => format!("Saved analysis {name:?}"),
        Op::DeleteAnalysis { .. } => "Deleted an analysis".into(),
        Op::SaveDashboard { name, .. } => format!("Saved dashboard {name:?}"),
        Op::DeleteDashboard { .. } => "Deleted a dashboard".into(),
        Op::SaveQuery { name, .. } => format!("Saved query {name:?}"),
        Op::RenameQuery { name, .. } => format!("Renamed a query to {name:?}"),
        Op::DeleteQuery { .. } => "Deleted a query".into(),
        Op::SaveView { name, .. } => format!("Saved view {name:?}"),
        Op::RenameSavedView { name, .. } => format!("Renamed a view to {name:?}"),
        Op::DeleteSavedView { .. } => "Deleted a view".into(),
        Op::TableFromView { name, .. } => format!("Made table {name:?} from a view"),
        Op::TableToSheet { name, .. } => format!("Copied a table view to sheet {name:?}"),
        Op::RangeToTable { area, name, .. } => format!("Made table {name:?} from {}", address(area.row, area.column, area.rows, area.columns)),
        Op::TableToRange { table } => format!("Turned table {table:?} into cells"),
        Op::PivotCreate { .. } => "Added a pivot table".into(),
        Op::PivotSet { .. } => "Changed a pivot table".into(),
        Op::PivotMove { .. } => "Moved a pivot table".into(),
        Op::PivotRefresh { .. } => "Refreshed a pivot table".into(),
        Op::PivotDelete { .. } => "Deleted a pivot table".into(),
        Op::SheetSlicerAdd { table, column, .. } => format!("Added a slicer for {column:?} of {table:?}"),
        Op::SheetSlicerSet { place, .. } => if place.is_none() { "Deleted a slicer".into() } else { "Changed a slicer".into() },
        Op::SheetToTable { name, .. } => format!("Made table {name:?} from a sheet"),
        Op::PublishFunction { definition } => format!("Published function {:?}", definition.name),
        Op::DeleteFunction { name } => format!("Deleted function {name:?}"),
        Op::RenameFunction { name, new_name } => format!("Renamed function {name:?} to {new_name:?}"),
        Op::PinFunctions { pins } => format!("Chose versions of {}", counted(pins.len() as u64, "function")),
        Op::RefreshFunctions => "Computed the functions again".into(),
        Op::SheetSet { inputs, .. } => match inputs.as_slice() {
            [one] => format!("Changed cell {}", address(one.row, one.column, 1, 1)),
            many => format!("Changed {}", counted(many.len() as u64, "cell")),
        },
        Op::SheetCreate { name } => if name.trim().is_empty() { "Added a sheet".into() } else { format!("Added sheet {name:?}") },
        Op::SheetRename { name, .. } => format!("Renamed a sheet to {name:?}"),
        Op::SheetDelete { .. } => "Deleted a sheet".into(),
        Op::SheetDuplicate { .. } => "Copied a sheet".into(),
        Op::SheetReorder { .. } => "Moved a sheet's tab".into(),
        Op::SetCalculation { options } => (if options.manual { "Set formulas to calculate only when asked" } else { "Set formulas to calculate with every change" }).into(),
        Op::Calculate { .. } => "Calculated the sheets".into(),
        Op::BookLinksBreak { .. } => "Broke links to other workbooks".into(),
        Op::SheetHide { .. } => "Hid a sheet".into(),
        Op::SheetUnhide { name } => format!("Showed sheet {name:?}"),
        Op::SheetColor { .. } => "Coloured a sheet's tab".into(),
        Op::SheetInsertRows { at, count, .. } => format!("Inserted {} of cells above row {}", counted(*count as u64, "row"), *at as u64 + 1),
        Op::SheetDeleteRows { at, count, .. } => format!("Deleted {} of cells from row {}", counted(*count as u64, "row"), *at as u64 + 1),
        Op::SheetInsertColumns { at, count, .. } => format!("Inserted {} before column {}", counted(*count as u64, "column"), letters(*at, 1)),
        Op::SheetDeleteColumns { at, count, .. } => format!("Deleted {} {}", if *count == 1 { "column" } else { "columns" }, letters(*at, *count)),
        Op::SheetShiftCells { area: a, how, .. } => {
            use alephgrid_core::CellShift::*;
            let (did, went) = match how {
                Right => ("Inserted cells at", "right"),
                Down => ("Inserted cells at", "down"),
                Left => ("Deleted the cells", "left"),
                Up => ("Deleted the cells", "up"),
            };
            format!("{did} {} and moved the others {went}", area(a))
        }
        Op::SetSortLists { .. } => "Changed the lists to sort by".into(),
        Op::SheetDefineName { name, .. } => format!("Named a range {name:?}"),
        Op::SheetUpdateName { name, new_name, .. } => if name == new_name { format!("Changed the range named {name:?}") } else { format!("Renamed the range {name:?} to {new_name:?}") },
        Op::SheetDeleteName { name, .. } => format!("Deleted the name {name:?}"),
        Op::SheetFill { area: a, .. } => format!("Filled {}", area(a)),
        Op::SheetDragFill { target, .. } => format!("Filled {}", area(target)),
        Op::SheetStyle { area: a, .. } => format!("Formatted {}", area(a)),
        Op::SheetFormatCells { area: a, .. } => format!("Formatted {}", area(a)),
        Op::SheetCellStyle { area: a, name, .. } => format!("Gave {} the style {name:?}", area(a)),
        Op::SheetCellStyleSave { name, .. } => format!("Made the cell style {name:?}"),
        Op::SheetCellStyleDelete { name } => format!("Deleted the cell style {name:?}"),
        Op::SheetShowsSet { .. } => "Changed what a sheet shows around its cells".into(),
        Op::SheetClearFormat { area: a, .. } => format!("Cleared the formats of {}", area(a)),
        Op::SheetBorder { area: a, .. } => format!("Set the borders of {}", area(a)),
        Op::SheetSort { area: a, .. } => format!("Sorted {}", area(a)),
        Op::SheetFilter { area: a, keep, color, .. } => format!("{} {}", if keep.is_some() || color.is_some() { "Filtered" } else { "Cleared the filter of" }, area(a)),
        Op::SheetMerge { area: a, .. } => format!("Changed the merged cells of {}", area(a)),
        Op::SheetPaste { source, row, column, transpose, .. } => {
            let (rows, columns) = if *transpose { (source.columns, source.rows) } else { (source.rows, source.columns) };
            format!("Pasted into {}", address(*row, *column, rows, columns))
        }
        Op::SheetPasteCells { row, column, cells, .. } => format!("Pasted into {}", address(*row, *column, cells.len() as u32, cells.iter().map(Vec::len).max().unwrap_or(1) as u32)),
        Op::SheetMove { source, row, column, .. } => format!("Moved {} to {}", area(source), address(*row, *column, source.rows, source.columns)),
        Op::SheetReplace { .. } => "Replaced text in a sheet".into(),
        Op::SheetReplaceAll { .. } => "Replaced text in every sheet".into(),
        Op::SheetResize { axis, start, count, .. } => format!("Resized {}", on(axis, *start, *count)),
        Op::SheetLinkSet { row, column, target, .. } => format!("{} {}", if target.trim().is_empty() { "Took the link off" } else { "Linked" }, address(*row, *column, 1, 1)),
        Op::SheetSparklinesSet { into, data, .. } => format!("{} {}", if data.is_none() { "Deleted the sparklines in" } else { "Drew sparklines in" }, address(into.row, into.column, into.rows, into.columns)),
        Op::SheetImageAdd { place, .. } => format!("Put a picture on {}", address(place.row, place.column, 1, 1)),
        Op::SheetImageSet { place, .. } => if place.is_none() { "Deleted a picture".into() } else { "Changed a picture".into() },
        Op::SheetNoteSet { row, column, text, .. } => format!("{} {}", if text.trim().is_empty() { "Deleted the note on" } else { "Wrote a note on" }, address(*row, *column, 1, 1)),
        Op::RemoveRepeats { place } => match place {
            alephgrid_core::Repeats::Table { table, .. } => format!("Removed repeated records of {table:?}"),
            alephgrid_core::Repeats::Cells { area: a, .. } => format!("Removed repeated rows in {}", area(a)),
        },
        Op::SplitColumn { place, .. } => match place {
            alephgrid_core::SplitPlace::Table { table, column } => format!("Split column {column:?} of {table:?}"),
            alephgrid_core::SplitPlace::Cells { area: a, .. } => format!("Split {} into columns", area(a)),
        },
        Op::SheetDataTableSet { table, .. } => format!("Made a data table of {}", area(&table.area)),
        Op::SheetDataTableDelete { area: a, .. } => format!("Removed the data table {}", area(a)),
        Op::SheetDataTablesRecalculate { .. } => "Worked the data tables of a sheet out again".into(),
        Op::SheetScenarioSet { was, scenario, .. } => format!("{} the scenario {:?}", if was.is_some() { "Changed" } else { "Added" }, scenario.name),
        Op::SheetScenarioDelete { name, .. } => format!("Deleted the scenario {name:?}"),
        Op::SheetScenarioShow { name, .. } => format!("Showed the scenario {name:?}"),
        Op::SheetScenarioReport { .. } => "Made a scenario report".into(),
        Op::SheetForecast { .. } => "Made a forecast sheet".into(),
        Op::SheetSubtotals { plan, .. } => format!("Added subtotals to {}", area(&plan.area)),
        Op::SheetSubtotalsRemove { area: a, .. } => format!("Removed the subtotals of {}", area(a)),
        Op::SheetConsolidate { plan } => format!("Consolidated {} at {}", counted(plan.sources.len() as u64, "range"), address(plan.to.row, plan.to.column, 1, 1)),
        Op::SheetAdvancedFilter { filter, .. } => format!("{} {}", if filter.to.is_some() { "Copied filtered rows of" } else { "Filtered" }, area(&filter.area)),
        Op::SheetGroup { axis, start, count, on: grouped, .. } => format!("{} {}", if *grouped { "Grouped" } else { "Ungrouped" }, on(axis, *start, *count)),
        Op::SheetFold { axis, start, count, collapsed, .. } => format!("{} {}", if *collapsed { "Folded" } else { "Unfolded" }, on(axis, *start, *count)),
        Op::SheetFoldLevel { .. } => "Folded groups to a level".into(),
        Op::SheetSetHidden { axis, start, count, hidden, .. } => format!("{} {}", if *hidden { "Hid" } else { "Showed" }, on(axis, *start, *count)),
        Op::SheetFreeze { .. } => "Changed the frozen rows or columns".into(),
        Op::SetSheetCharts { .. } => "Changed the charts of a sheet".into(),
        Op::MoveChart { new_sheet, .. } => (if new_sheet.is_some() { "Moved a chart to a sheet of its own" } else { "Moved a chart to another sheet" }).into(),
        Op::SaveChartTemplate { template } => format!("Saved the chart template {:?}", template.name),
        Op::DeleteChartTemplate { name } => format!("Deleted the chart template {name:?}"),
        Op::SheetPlaceSummary { row, column, cells, .. } => format!("Wrote a summary into {}", address(*row, *column, cells.len() as u32, cells.iter().map(Vec::len).max().unwrap_or(1) as u32)),
        Op::SetSheetRules { .. } => "Changed the rules of a sheet".into(),
        Op::SetSheetPageSetup { .. } => "Changed the page setup of a sheet".into(),
        Op::UnprotectSheet { .. } => "Took the protection off a sheet".into(),
        Op::SetWorkbookStructure { on } => (if *on { "Protected the workbook's sheets" } else { "Took the protection off the workbook's sheets" }).into(),
        Op::SetSheetLocks { locks, .. } => (if locks.sheet { "Locked a sheet" } else { "Changed the locked cells of a sheet" }).into(),
        Op::AddComment { row, column, .. } => format!("Commented on {}", address(*row, *column, 1, 1)),
        Op::EditComment { .. } => "Changed a comment".into(),
        Op::AssignComment { to, .. } => (if to.is_some() { "Assigned a comment" } else { "Took the assignment off a comment" }).into(),
        Op::SheetCheckboxes { area, on, .. } => format!("{} {}", if *on { "Put checkboxes in" } else { "Took the checkboxes off" }, address(area.row, area.column, area.rows, area.columns)),
        Op::SheetShapesEdit { edit, .. } => match (edit.put.len(), edit.remove.len()) {
            (0, 0) => "Changed the order of shapes".into(),
            (0, n) => format!("Deleted {}", counted(n as u64, "shape")),
            (n, _) => format!("Drew or changed {}", counted(n as u64, "shape")),
        },
        Op::ResolveComment { resolved, .. } => (if *resolved { "Resolved a comment" } else { "Reopened a comment" }).into(),
        Op::DeleteComment { .. } => "Deleted a comment".into(),
        other => op_name(other).replace('_', " "),
    }
}

struct Ctx {
    state: Shared,
    principal: Principal,
    space: crate::auth::Space,
    session: u64,
    /// Who makes the request, as changes record it.
    actor: String,
    /// Their role in the workbook now.
    role: SpaceRole,
    allow_sql: bool,
    sheet_copy_rows: usize,
    views: Arc<Mutex<HashSet<u64>>>,
    workbook: String,
    /// Where `export_query` writes: this workbook's export scratch directory.
    export_dir: std::path::PathBuf,
    downloads: Arc<crate::state::Downloads>,
    /// Python tests of a definition being published, run before the writer was taken (8.07).
    tested: Option<alephgrid_core::TestedPython>,
    /// The workbook's database file and the size it may grow to (SEC.11).
    database: std::path::PathBuf,
    max_workbook_bytes: Option<u64>,
    /// Set when the client cancels this request: work that runs outside the reader's
    /// connection (a function's tests, in a worker or a scratch database) stops on it.
    cancel: Arc<AtomicBool>,
}

/// Demo tables a workbook may hold, and rows one may have, when made over the protocol
/// (SEC.11); `--demo-rows` on the command line is the operator's and not capped.
const MAX_DEMO_TABLES: usize = 3;
const MAX_PROTOCOL_DEMO_ROWS: u64 = 10_000_000;

/// Whether an operation adds no data: it takes some away, or only sorts and filters what is
/// shown (allowed when the workbook is at its size limit).
fn only_removes(op: &Op) -> bool {
    use Op::*;
    matches!(
        op,
        DropTable { .. } | DropColumn { .. } | DeleteRows { .. } | SheetDelete { .. } | SheetDeleteRows { .. } | SheetDeleteColumns { .. }
            | DeleteSavedView { .. } | DeleteQuery { .. } | DeleteAnalysis { .. } | DeleteDashboard { .. } | StepUndo { .. } | Undo { .. } | SheetUndo | TableViewSet { .. }
            | AgentWritingSet { .. } | AssistantSet { .. } | AgentStop { .. } | AgentResume { .. }
    )
}

/// Refuse an operation that may add data once the database is at its limit (SEC.11).
fn check_size(op: &Op, ctx: &Ctx) -> Result<()> {
    let Some(limit) = ctx.max_workbook_bytes else { return Ok(()) };
    if only_removes(op) {
        return Ok(());
    }
    let size = crate::state::database_bytes(ctx.database.parent().expect("the database lives in its workbook's directory"));
    if size >= limit {
        bail!(alephgrid_core::limits::TooLarge(format!(
            "this workbook holds {} MiB, its limit is {} MiB; delete tables or rows first, or ask an admin to raise the limit",
            size >> 20,
            limit >> 20
        )));
    }
    Ok(())
}

/// A query result written to a file, ready to download once.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct QueryExport {
    /// Download it from `/api/workbooks/{id}/downloads/{download}` (once, within an hour).
    pub download: String,
    pub file_name: String,
    pub rows: u64,
    pub bytes: u64,
    /// Workbook revision of the snapshot that was exported.
    pub revision: u64,
}

impl Ctx {
    /// Whether the request comes from the holder of a link, who is not told who works here.
    fn by_link(&self) -> bool {
        matches!(self.principal, Principal::Link { .. })
    }
}

fn require_sql(ctx: &Ctx) -> Result<()> {
    if !ctx.allow_sql {
        bail!("SQL is disabled on this server");
    }
    Ok(())
}

fn read(r: &Reader, op: Op, ctx: &Ctx) -> Result<Value> {
    Ok(match op {
        Op::Tables => json!(r.list_tables()?),
        Op::OpenView { spec } => {
            let info = r.open_view(spec)?;
            ctx.views.lock().unwrap().insert(info.view_id);
            json!(info)
        }
        Op::UpdateView { view_id, spec } => json!(r.update_view(view_id, spec)?),
        Op::ViewInfo { view_id } => json!(r.view_info(view_id)?),
        Op::Fetch { view_id, row_start, row_count, column_start, column_count } => {
            json!(r.fetch(view_id, row_start, row_count, column_start, column_count)?)
        }
        Op::Stats { view_id, column, start, end } => json!(r.stats(view_id, &column, start, end)?),
        Op::Comments { sheet } => {
            let mut comments = r.comments(sheet)?;
            if ctx.by_link() {
                crate::auth::sharelinks::without_people(&mut comments, &ctx.actor);
            }
            crate::auth::sharelinks::name_links(&mut comments, &ctx.actor);
            json!(comments)
        }
        Op::HiddenSheets => json!(r.sheets().hidden_sheets()),
        Op::SheetRules { sheet } => json!(r.sheet_rules(sheet)?),
        Op::SheetFormatPreview { sheet, row, column, code } => json!(r.sheets().preview_format(sheet, row, column, &code)?),
        Op::SheetCellStyles => json!(r.sheets().cell_styles()),
        Op::SheetShows { sheet } => json!(r.sheet_shows(sheet)?),
        Op::Calculation => json!(r.calculation()),
        Op::BookLinks => json!(r.book_links()?),
        Op::SheetLinks { sheet } => json!(r.sheets().cell_links(sheet)?),
        Op::GoalSeek { cell, goal, by } => json!(r.goal_seek(cell, goal, by)?),
        Op::SheetDataTables { sheet } => json!(r.data_tables(sheet)?),
        Op::SheetScenarios { sheet } => json!(r.scenarios(sheet)?),
        Op::Solve { sheet, model, run } => json!(r.solve(sheet, &model, &run)?),
        Op::SolveProgress { run } => json!(r.solve_progress(&run)),
        Op::SolveStop { run } => json!(r.stop_solving(&run)),
        Op::SheetFlashFill { sheet, row, column } => json!(r.flash_fill(sheet, row, column)?),
        Op::SheetSlicers { sheet } => json!(r.slicers(sheet)?),
        Op::SheetPivots { sheet } => json!(r.sheet_pivots(sheet)?),
        Op::TableUses { table } => json!(r.table_uses(&table)?),
        Op::PivotColumns { source } => json!(r.pivot_columns(&source)?),
        Op::PivotItems { source, column } => json!(r.pivot_items(&source, &column)?),
        Op::PivotRows { sheet, pivot, row, column } => json!(r.pivot_rows(sheet, &pivot, row, column)?),
        Op::TableRuleValues { table } => json!(r.table_rule_values(&table)?),
        Op::TableRuleMarks { table, records } => json!(r.table_rule_marks(&table, &records)?),
        Op::TableTotals { table } => json!(r.table_totals(&table)?),
        Op::SheetImages { sheet } => json!(r.images(sheet)?),
        Op::SheetShapes { sheet } => json!(r.shapes(sheet)?),
        Op::CommentPeople => json!(crate::integrations::mentions::people(&ctx.state, &ctx.space, &ctx.principal)?),
        Op::ImageData { file } => {
            use base64::Engine as _;
            let (kind, bytes) = r.image_data(&file)?;
            json!(ImageFile { kind, data: base64::engine::general_purpose::STANDARD.encode(bytes) })
        }
        Op::SheetSparklines { sheet } => json!(r.sparklines(sheet)?),
        Op::SheetNotes { sheet } => json!(r.cell_notes(sheet)?),
        Op::SheetTrace { sheet, row, column } => json!(r.sheet_trace(sheet, row, column)?),
        Op::SheetFormulaSteps { sheet, row, column } => json!(r.sheet_formula_steps(sheet, row, column)?),
        Op::SheetChecks { sheet, area } => json!(r.sheet_checks(sheet, area)?),
        Op::SheetSpecial { sheet, kind, row, column, area } => json!(r.sheet_special(sheet, kind, row, column, area)?),
        Op::CountRepeats { place } => json!(r.count_repeats(&place)?),
        Op::PreviewSplit { place, by } => json!(r.preview_split(&place, &by)?),
        Op::SheetOutline { sheet } => json!(r.sheet_outline(sheet)?),
        Op::SheetPageSetup { sheet } => json!(r.sheet_page_setup(sheet)?),
        Op::SheetLocks => json!(crate::governance::protection::locks_for(r.sheet_locks()?, ctx.role, &ctx.actor)),
        Op::WorkbookStructure => json!(r.structure_locked()?),
        Op::SheetRuleList { sheet, row, column } => json!(r.sheet_rule_list(sheet, row, column)?),
        Op::SheetRuleCheck { sheet, row, column, value } => json!(r.sheet_rule_check(sheet, row, column, &value)?),
        Op::SheetRuleProblems { sheet, area } => json!(r.sheet_rule_problems(sheet, area)?),
        Op::SheetRuleScales { sheet } => json!(r.sheet_rule_scales(sheet)?),
        Op::SheetCharts { sheet } => json!(r.sheet_charts(sheet)?),
        Op::TableBuckets { table, column, filters, bins, bin_size } => json!(r.table_buckets(&table, &column, &filters, bins, bin_size)?),
        Op::TablePoints { table, columns, filters } => json!(r.table_points(&table, &columns, &filters)?),
        Op::TableBoxes { table, column, by, filters } => json!(r.table_boxes(&table, &column, by.as_deref(), &filters)?),
        Op::ChartCells { sheet_id, area } => json!(r.chart_cells(sheet_id, &area)?),
        Op::ChartTemplates => json!(r.chart_templates()?),
        Op::SheetLayout { sheet } => json!(r.sheets().layout(sheet)?),
        Op::SheetColumnTexts { sheet, column } => json!(r.sheets().column_texts(sheet, column)?),
        Op::SheetRangeValues { sheet, area, header, column } => json!(r.sheets().range_values(sheet, &area, header, column)?),
        Op::SheetRangeColors { sheet, area, header, column } => json!(r.sheets().range_colors(sheet, &area, header, column)?),
        Op::SortLists => json!(r.sort_lists()?),
        Op::SheetNumbers { sheet, area } => json!(r.sheets().range_numbers(sheet, &area)?),
        Op::SheetFind { sheet, search, from, backwards, count, area } => json!(r.sheets().find(sheet, &search, from, backwards, count, area)?),
        Op::SheetReplacePreview { sheet, search, replacement, area } => json!(r.sheets().replace_preview(sheet, &search, &replacement, area)?),
        Op::SheetFindAll { search } => json!(r.sheets().find_all_sheets(&search)?),
        Op::FindInView { view_id, text, match_case, from, backwards, count, columns, rows } => json!(r.find_in_view(view_id, &text, match_case, from, backwards, count, &alephgrid_core::FindWithin { columns, rows })?),
        Op::ColumnValues { spec, column, search, limit } => json!(r.column_values(&spec, &column, &search, limit)?),
        Op::ViewSql { spec } => {
            require_sql(ctx)?;
            json!(r.view_sql(&spec)?)
        }
        Op::Query { sql, params, limit } => {
            require_sql(ctx)?;
            json!(r.run_query(&sql, &params, limit)?)
        }
        Op::ExportQuery { sql, params, format } => {
            require_sql(ctx)?;
            let dir = ctx.export_dir.join(crate::state::new_id());
            std::fs::create_dir_all(&dir)?;
            let path = dir.join(format!("result.{}", format.extension()));
            match r.export_query(&sql, &params, &path, format) {
                Ok((rows, revision)) => {
                    let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    let file_name = format!("query.{}", format.extension());
                    let download = ctx.downloads.register(&ctx.workbook, dir, path, &file_name);
                    json!(QueryExport { download, file_name, rows, bytes, revision })
                }
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err(e);
                }
            }
        }
        Op::Analyze { spec } => json!(r.analyze(&spec)?),
        Op::Analyses => json!(r.analyses()?),
        Op::Dashboards => json!(r.dashboards()?),
        Op::Dashboard { dashboard } => json!(r.dashboard_results(&dashboard)?),
        Op::Drill { spec, row } => json!(r.drill(&spec, &row)?),
        Op::ExportNotes { ods } => json!(r.export_notes(ods)?),
        Op::Validations { table } => json!(r.validations(&table)?),
        Op::PreviewTransform { table, transform } => json!(r.preview_transform(&table, &transform)?),
        Op::InspectFormula { table, column } => json!(r.inspect_formula(&table, &column)?),
        Op::ReplacePreview { spec } => json!(r.replace_preview(&spec)?),
        Op::Presentation { table } => json!(r.presentation(&table)?),
        Op::TestFunction { definition } => {
            if definition.kind == alephgrid_core::FunctionKind::Sql { require_sql(ctx)?; }
            json!(r.test_function(&definition, &ctx.cancel)?)
        }
        Op::Functions => json!(r.functions()?),
        Op::FunctionUsage { name } => json!(r.function_usage(&name)?),
        Op::Schema => json!(r.schema()?),
        Op::SavedQueries => json!(r.saved_queries()?),
        Op::QueryVersions { saved } => json!(r.query_versions(&saved)?),
        Op::Materialized => json!(r.materialized()?),
        // Tables' shared views may be used by every connection that was told their id.
        Op::Sheets => {
            let sheets = r.sheets_with_tables()?;
            ctx.views.lock().unwrap().extend(sheets.iter().flat_map(|s| s.tables.iter().flatten()).map(|t| t.view_id));
            json!(sheets)
        }
        Op::SheetTableFetch { sheet, row_start, row_count, column_start, column_count } => {
            let blocks = r.fetch_sheet_tables(sheet, row_start, row_count, column_start, column_count)?;
            ctx.views.lock().unwrap().extend(blocks.iter().map(|b| b.view_id));
            json!(blocks)
        }
        Op::SourceDrafts { table } => json!(crate::governance::sources::with_authors(&ctx.state, r.source_drafts(&table)?, &ctx.actor)),
        Op::RecordPlaces { table, records } => json!(r.record_places(&table, &records)?),
        Op::ViewRecords { view_id, start, count } => json!(r.view_records(view_id, start, count)?),
        Op::AreaRead { sheet, range } => {
            let area = r.area_read(sheet, range)?;
            ctx.views.lock().unwrap().extend(area.tables.iter().map(|b| b.view_id));
            json!(area)
        }
        Op::AreaStats { sheet, range } => json!(r.area_stats(sheet, range)?),
        Op::AreaEdge { sheet, row, column, direction } => json!(r.area_edge(sheet, row, column, direction)?),
        Op::SheetFetch { sheet, row_start, row_count, column_start, column_count } => json!(r.sheets().fetch_from(sheet, row_start, row_count, column_start, column_count)?),
        Op::SheetNames => json!(r.sheets().names()),
        Op::SheetCellDetail { sheet, row, column } => json!(r.sheets().cell_detail(sheet, row, column)?),
        Op::SheetRegion { sheet, row, column } => json!(r.sheets().current_region(sheet, row, column)?),
        Op::SheetCheckFormula { sheet, row, column, formula } => json!(r.check_sheet_formula(sheet, row, column, &formula)?),
        Op::SavedViews { table } => json!(r.saved_views(Some(table.as_str()).filter(|t| !t.is_empty()))?),
        Op::History { after, limit } => json!(r.history(after, limit.min(1000))?),
        Op::AgentFeed { limit } => {
            let mut feed = json!(crate::governance::direct::feed(&ctx.state, &ctx.workbook, r, &ctx.actor, limit)?);
            if r.hides_formulas() {
                crate::governance::protection::without_formulas(&mut feed);
            }
            feed
        },
        Op::Steps { limit } => {
            let mut steps = r.steps(Some(&ctx.actor), limit.min(1000))?;
            // What a link's holder can undo and redo is their own. The list of everyone's
            // changes tells who works here.
            if ctx.by_link() {
                steps.steps.clear();
            }
            json!(steps)
        }
        other => bail!("{} is not a read", op_name(&other)),
    })
}

/// What people hear about once a change to comments is saved.
fn comment_after(op: &Op) -> Option<crate::integrations::mentions::After> {
    use crate::integrations::mentions::After;
    Some(match op {
        Op::AddComment { sheet, mentions, .. } if !mentions.is_empty() => After::Named { sheet: *sheet },
        Op::EditComment { sheet, mentions: Some(m), .. } if !m.is_empty() => After::Named { sheet: *sheet },
        Op::AssignComment { sheet, to: Some(_), .. } => After::Assigned { sheet: *sheet },
        Op::DeleteComment { comment, .. } => After::Deleted { comment: comment.clone() },
        _ => return None,
    })
}

/// A change, inside the caller's [`Workbook::mutate`] transaction. Returns the reply and
/// the event to broadcast (its revision is filled in after commit).
fn write(wb: &mut Workbook, op: Op, ctx: &Ctx) -> Result<(Value, Option<Event>)> {
    let origin = ctx.session;
    let changed = |table: String| Some(Event::TableChanged { table, origin, revision: 0 });
    let tables = || Some(Event::TablesChanged { origin, revision: 0 });
    let sheet_changed = |sheet: u32| Some(Event::SheetChanged { sheet: Some(sheet), origin, revision: 0 });
    check_size(&op, ctx)?;
    let redo_step = matches!(op, Op::StepRedo { .. });
    Ok(match op {
        Op::SaveAnalysis { saved, name, spec, chart, chart_kind } => (json!(wb.save_analysis_as(saved.as_deref(), &name, spec, chart, chart_kind)?),Some(Event::Resync { revision: None })),
        Op::SetValidations { table, rules } => (json!(wb.set_validations(&table, rules)?), Some(Event::TableChanged { table, origin, revision: 0 })),
        Op::ApplyTransform { table, transform, name } => (json!(wb.apply_transform(&table, &transform, &name)?), Some(Event::TablesChanged { origin, revision: 0 })),
        Op::SaveDashboard { saved, name, tiles, slicers } => (json!(wb.save_dashboard(saved.as_deref(), &name, tiles, slicers)?), Some(Event::Resync { revision: None })),
        Op::DeleteDashboard { dashboard } => { wb.delete_dashboard(&dashboard)?; (Value::Null, Some(Event::Resync { revision: None })) },
        Op::DeleteAnalysis { analysis } => { wb.delete_analysis(&analysis)?; (Value::Null,Some(Event::Resync { revision: None })) },
        Op::MaterializeAnalysis { name, spec } => (json!(wb.materialize_analysis(&name,&spec)?),tables()),
        Op::ReplaceApply { spec, revision } => {let out=wb.replace_apply(&spec,revision)?;let event=changed(out.table.clone());(json!(out),event)},
        Op::ReplaceUndo { revision } => {let out=wb.replace_undo(revision)?;let event=changed(out.table.clone());(json!(out),event)},
        Op::SavePresentation { table, presentation } => (json!(wb.save_presentation(&table,presentation)?),Some(Event::Resync { revision: None })),
        Op::PublishFunction { definition } => {
            if definition.kind == alephgrid_core::FunctionKind::Sql { require_sql(ctx)?; }
            (json!(wb.publish_function_tested(definition, ctx.tested.clone())?), Some(Event::Resync { revision: None }))
        }
        Op::RefreshFunctions => (json!(wb.refresh_functions()?), Some(Event::Resync { revision: None })),
        Op::DeleteFunction { name } => { wb.delete_function(&name)?; (Value::Null, Some(Event::Resync { revision: None })) }
        Op::RenameFunction { name, new_name } => (json!(wb.rename_function(&name, &new_name)?), Some(Event::Resync { revision: None })),
        Op::PinFunctions { pins } => {
            if wb.functions()?.iter().any(|f| pins.contains_key(&f.name) && f.versions.iter().any(|v| v.definition.kind == alephgrid_core::FunctionKind::Sql)) { require_sql(ctx)?; }
            (json!(wb.pin_functions(&pins)?), Some(Event::Resync { revision: None }))
        }
        Op::Edit { view_id, edits, generation, view_rev, copied } => {
            expect_edit_positions(wb, view_id, &edits, generation, view_rev)?;
            wb.expect_copies_fit(view_id, &edits, &copied)?;
            let out = wb.edit(view_id, &edits)?;
            let event = edited(&out, origin);
            (json!(out), event)
        }
        Op::TableFill { view_id, column, source, target, up, series } => {
            let out = wb.table_fill(view_id, &column, &source, &target, up, series)?;
            let event = edited(&out, origin);
            (json!(out), event)
        }
        Op::AreaWrite { sheet, view_id, edits, cells, layout, generation, view_rev, copied, reads } => {
            expect_layout(wb, sheet, layout)?;
            expect_edit_positions(wb, view_id, &edits, generation, view_rev)?;
            wb.expect_copies_fit(view_id, &edits, &copied)?;
            let out = wb.area_write_from(sheet, view_id, &edits, &cells, &reads)?;
            let event = edited(&out.edit, origin);
            (json!(out), event)
        }
        Op::InsertRows { view_id, at, count, generation, view_rev } => {
            if let Some(g) = generation {
                wb.expect_generation(view_id, g)?;
            }
            wb.expect_view_rev(view_id, view_rev)?;
            (Value::Null, changed(wb.insert_rows(view_id, at, count)?))
        }
        Op::DeleteRows { view_id, start, count, records: Some(records), .. } => {
            if records.len() as u64 != count {
                bail!("{count} rows were to be deleted, but {} are named", records.len());
            }
            (Value::Null, changed(wb.delete_records(view_id, start, &records)?))
        }
        Op::DeleteRows { view_id, start, count, records: None, generation, view_rev } => {
            if let Some(g) = generation {
                wb.expect_generation(view_id, g)?;
            }
            wb.expect_view_rev(view_id, view_rev)?;
            wb.expect_fixed_positions(view_id)?;
            (Value::Null, changed(wb.delete_rows(view_id, start, count)?))
        }
        Op::Undo { revision, redo } => {
            let before = tab_names(wb);
            let out = wb.undo_change(revision, redo)?;
            // A step may hold more than rows of a table.
            let restructured = before != tab_names(wb);
            let event = out.as_ref().map(|o| if restructured || o.table.is_empty() { Event::Resync { revision: None } } else { Event::TableChanged { table: o.table.clone(), origin, revision: 0 } });
            (json!(out), event)
        }
        Op::AgentWritingSet { writing } => (json!(crate::governance::direct::set_writing(&ctx.state, wb, &ctx.workbook, writing)?), Some(Event::AgentsChanged { origin, revision: 0 })),
        Op::AgentStop { connection } => {
            crate::governance::direct::known_agent(&ctx.state, &ctx.workbook, &connection)?;
            crate::governance::direct::set_stopped(wb, &connection, Some(&ctx.actor))?;
            (Value::Null, Some(Event::AgentsChanged { origin, revision: 0 }))
        }
        Op::AssistantSet { on } => {
            crate::governance::assistant::set_on(&ctx.state, wb, &ctx.workbook, on)?;
            (Value::Null, Some(Event::AgentsChanged { origin, revision: 0 }))
        }
        Op::AgentResume { connection } => (json!(crate::governance::direct::set_stopped(wb, &connection, None)?), Some(Event::AgentsChanged { origin, revision: 0 })),
        Op::StepUndo { step } | Op::StepRedo { step } => {
            let out = wb.undo_step(step, redo_step)?;
            let event = match &out {
                Some(o) => Some(step_event(wb, o, origin)?),
                None => None,
            };
            (json!(out), event)
        }
        Op::SourceDraftsResolve { table, items, keep_mine } => {
            let left = crate::governance::sources::with_authors(&ctx.state, wb.resolve_drafts(&table, items.as_deref(), keep_mine)?, &ctx.actor);
            (json!(left), Some(Event::CellsChanged { table, origin, revision: 0 }))
        }
        Op::AddColumn { table, name, sql_type } => {
            wb.add_column(&table, &name, &sql_type)?;
            (Value::Null, changed(table))
        }
        Op::AddFormulaColumn { table, name, formula, language } => {
            // A SQL formula is a DuckDB expression: SQL, so gated with it (SEC.10).
            if language == alephgrid_core::FormulaLanguage::Sql {
                require_sql(ctx)?;
            }
            let formula = wb.column_formula(&table, &formula, language)?;
            wb.add_formula_column_as(&table, &name, &formula, language)?;
            (Value::Null, changed(table))
        }
        Op::UpdateFormula { table, name, formula } => {
            let language = wb.formula_language(&table, &name)?;
            if language == alephgrid_core::FormulaLanguage::Sql {
                require_sql(ctx)?;
            }
            let formula = wb.column_formula(&table, &formula, language)?;
            wb.update_formula(&table, &name, &formula)?;
            (Value::Null, changed(table))
        }
        Op::CalculatedColumn { sheet, input, layout } => {
            expect_layout(wb, sheet, layout)?;
            match wb.set_calculated_column(sheet, input.row, input.column, &input.value)? {
                Some(c) => (json!(c), changed(c.table)),
                None => {
                    let inputs = [input];
                    wb.check_sheet_inputs(sheet, &inputs)?;
                    wb.set_sheet_cells(sheet, &inputs)?;
                    (Value::Null, sheet_changed(sheet))
                }
            }
        }
        Op::ConvertToValues { table, name } => {
            wb.convert_to_values(&table, &name)?;
            (Value::Null, changed(table))
        }
        Op::DropColumn { table, name } => {
            wb.drop_column(&table, &name)?;
            (Value::Null, changed(table))
        }
        Op::RenameColumn { table, name, new_name } => {
            wb.rename_column(&table, &name, &new_name)?;
            (Value::Null, changed(table))
        }
        Op::CreateTableFromQuery { name, sql, params, saved, version } => {
            require_sql(ctx)?;
            let origin = Some(saved.as_str()).filter(|s| !s.is_empty()).map(|s| (s, version));
            (json!(wb.create_table_from_query_with(&name, &sql, &params, origin)?), tables())
        }
        Op::CreateDemoTable { rows } => {
            let demos = wb.list_tables()?.iter().filter(|t| t.name.starts_with("flights")).count();
            if demos >= MAX_DEMO_TABLES {
                bail!(alephgrid_core::limits::TooLarge(format!("a workbook holds at most {MAX_DEMO_TABLES} demo tables; drop one first")));
            }
            (json!(wb.create_demo_table(rows.min(MAX_PROTOCOL_DEMO_ROWS))?), tables())
        }
        Op::DropTable { table } => {
            wb.drop_table(&table)?;
            (Value::Null, tables())
        }
        Op::RenameTable { table, new_name, sheet } => (json!(if sheet { wb.rename_table_and_sheet(&table, &new_name)? } else { wb.rename_table(&table, &new_name)? }), tables()),
        Op::SheetCreate { name } => {
            let name = if name.trim().is_empty() { "Sheet".to_string() } else { name };
            (json!(wb.with_sheets(|s| s.create(&name))?), tables())
        }
        Op::SheetRename { sheet, name, layout } => {
            expect_layout(wb, sheet, layout)?;
            let old = wb.sheets().name_of(sheet)?;
            wb.with_sheets(|s| s.rename(sheet, &name))?;
            let new = wb.sheets().name_of(sheet)?;
            if old != new {
                wb.rule_formulas_renamed(&old, &new)?;
            }
            (Value::Null, tables())
        }
        Op::SheetDelete { sheet, layout } => {
            expect_layout(wb, sheet, layout)?;
            wb.delete_sheet(sheet)?;
            (Value::Null, tables())
        }
        Op::SheetSet { sheet, inputs, heights, layout, reads } => {
            expect_layout(wb, sheet, layout)?;
            wb.check_sheet_inputs(sheet, &inputs)?;
            if reads.is_empty() {
                wb.set_sheet_cells_with(sheet, &inputs, &heights)?;
            } else {
                wb.set_sheet_cells_from(sheet, &inputs, &heights, &reads)?;
            }
            (json!(wb.sheets().info(sheet)?), sheet_changed(sheet))
        }
        Op::SheetUndo | Op::SheetRedo => {
            let before = tab_names(wb);
            // Records, table places and comments that belong to the step go with it.
            let step = wb.undo_sheet_step(matches!(op, Op::SheetRedo))?;
            let after = tab_names(wb);
            // Undoing a sheet creation, rename or deletion changes the tab list too.
            let event = if before != after {
                Event::TablesChanged { origin, revision: 0 }
            } else if let Some(table) = step.table {
                Event::TableChanged { table, origin, revision: 0 }
            } else {
                Event::SheetChanged { sheet: None, origin, revision: 0 }
            };
            (json!(step.changed), step.changed.then_some(event))
        }
        Op::SheetShiftCells { sheet, area, how, layout } => {
            expect_layout(wb, sheet, layout)?;
            wb.shift_sheet_cells(sheet, area, how)?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::SetSortLists { lists } => {
            wb.set_sort_lists(lists)?;
            (Value::Null, None)
        }
        Op::SheetInsertRows { sheet, at, count, layout } => {
            expect_layout(wb, sheet, layout)?;
            let before = wb.comments(sheet)?;
            wb.with_sheets(|s| s.insert_rows(sheet, at, count))?;
            wb.shift_comments(sheet, alephgrid_core::comments::Axis::Rows, at, count as i64)?;
            wb.note_comment_step(vec![(sheet, before)])?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::SheetDeleteRows { sheet, at, count, layout } => {
            expect_layout(wb, sheet, layout)?;
            let before = wb.comments(sheet)?;
            wb.with_sheets(|s| s.delete_rows(sheet, at, count))?;
            wb.shift_comments(sheet, alephgrid_core::comments::Axis::Rows, at, -(count as i64))?;
            wb.note_comment_step(vec![(sheet, before)])?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::SheetInsertColumns { sheet, at, count, layout } => {
            expect_layout(wb, sheet, layout)?;
            let before = wb.comments(sheet)?;
            wb.change_sheet_columns(sheet, at, count as i64)?;
            wb.shift_comments(sheet, alephgrid_core::comments::Axis::Columns, at, count as i64)?;
            wb.note_comment_step(vec![(sheet, before)])?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::SheetDeleteColumns { sheet, at, count, layout } => {
            expect_layout(wb, sheet, layout)?;
            let before = wb.comments(sheet)?;
            wb.change_sheet_columns(sheet, at, -(count as i64))?;
            wb.shift_comments(sheet, alephgrid_core::comments::Axis::Columns, at, -(count as i64))?;
            wb.note_comment_step(vec![(sheet, before)])?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::SheetDefineName { name, scope, refers_to } => {
            wb.with_sheets(|s| s.define_name(&name, scope, &refers_to))?;
            (json!(wb.sheets().names()), Some(Event::SheetChanged { sheet: None, origin, revision: 0 }))
        }
        Op::SheetUpdateName { name, scope, new_name, new_scope, refers_to } => {
            wb.with_sheets(|s| s.update_name(&name, scope, &new_name, new_scope, &refers_to))?;
            (json!(wb.sheets().names()), Some(Event::SheetChanged { sheet: None, origin, revision: 0 }))
        }
        Op::SheetDeleteName { name, scope } => {
            wb.with_sheets(|s| s.delete_name(&name, scope))?;
            (json!(wb.sheets().names()), Some(Event::SheetChanged { sheet: None, origin, revision: 0 }))
        }
        Op::AddComment { sheet, row, column, text, parent, mentions } => {
            crate::integrations::mentions::check(&ctx.state, &ctx.space, &ctx.principal, &mentions)?;
            let mut made = wb.add_comment(sheet, row, column, &text, Some(parent.as_str()).filter(|p| !p.is_empty()))?;
            if !mentions.is_empty() {
                made = wb.set_comment_mentions(sheet, &made.id, &mentions)?;
            }
            (json!(made), sheet_changed(sheet))
        }
        Op::AssignComment { sheet, comment, to } => {
            crate::integrations::mentions::check(&ctx.state, &ctx.space, &ctx.principal, to.as_slice())?;
            (json!(wb.assign_comment(sheet, &comment, to.as_deref())?), sheet_changed(sheet))
        }
        Op::EditComment { sheet, comment, text, mentions } => {
            wb.edit_comment(&comment, &text)?;
            let named = match &mentions {
                Some(m) => {
                    crate::integrations::mentions::check(&ctx.state, &ctx.space, &ctx.principal, m)?;
                    json!(wb.set_comment_mentions(sheet, &comment, m)?)
                }
                None => Value::Null,
            };
            (named, sheet_changed(sheet))
        }
        Op::SheetCheckboxes { sheet, area, on } => (json!(wb.set_checkboxes(sheet, area, on)?), sheet_changed(sheet)),
        Op::SheetShapesEdit { sheet, edit } => (json!(wb.edit_shapes(sheet, edit)?), sheet_changed(sheet)),
        Op::ResolveComment { sheet, comment, resolved } => { wb.resolve_comment(&comment, resolved)?; (Value::Null, sheet_changed(sheet)) }
        Op::DeleteComment { sheet, comment } => { wb.delete_comment(&comment)?; (Value::Null, sheet_changed(sheet)) }
        Op::SheetBorder { sheet, area, kind, weight, color, layout } => {
            expect_layout(wb, sheet, layout)?;
            wb.refuse_area_over_tables(sheet, area.column, area.columns, "a border")?;
            wb.with_sheets(|s| s.set_border_line(sheet, area, &kind, &weight, &color))?;
            (json!(wb.sheets().info(sheet)?), sheet_changed(sheet))
        }
        Op::SheetSort { sheet, area, by, header, layout } => {
            expect_layout(wb, sheet, layout)?;
            wb.expect_sortable(sheet)?;
            wb.refuse_area_over_tables(sheet, area.column, area.columns, "sorting cells")?;
            wb.with_sheets(|s| s.sort_range(sheet, area, &by, header))?;
            (json!(wb.sheets().info(sheet)?), sheet_changed(sheet))
        }
        Op::SheetResize { sheet, axis, start, count, size } => {
            wb.with_sheets(|s| s.resize(sheet, axis, start, count, size))?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::SheetLinkSet { sheet, row, column, target, text } => {
            wb.refuse_area_over_tables(sheet, column, 1, "linking a cell")?;
            if let Some(value) = &text {
                wb.check_sheet_inputs(sheet, &[SheetInput { row, column, value: value.clone(), base: None }])?;
            }
            wb.with_sheets(|s| s.set_cell_link(sheet, row, column, &target, text.as_deref()))?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::SheetSparklinesSet { sheet, into, data, kind } => {
            let draw = match (&data, kind) {
                (Some(data), Some(kind)) => Some((data, kind)),
                (None, None) => None,
                _ => anyhow::bail!("a sparkline needs both its numbers and how to draw them"),
            };
            wb.refuse_area_over_tables(sheet, into.column, into.columns, "drawing in cells")?;
            wb.set_sparklines(sheet, &into, draw)?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::SheetImageAdd { sheet, data, place } => {
            use base64::Engine as _;
            if data.len() > alephgrid_core::MAX_IMAGE_BYTES / 3 * 4 + 8 {
                anyhow::bail!("a picture takes at most {} MB", alephgrid_core::MAX_IMAGE_BYTES >> 20);
            }
            let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| anyhow::anyhow!("the picture did not arrive whole"))?;
            if place.in_cell {
                wb.refuse_area_over_tables(sheet, place.column, 1, "a picture in a cell")?;
            }
            (json!(wb.add_image(sheet, &bytes, place)?), sheet_changed(sheet))
        }
        Op::PivotCreate { sheet, row, column, spec, layout } => {
            if let Some(s) = sheet {
                expect_layout(wb, s, layout)?;
            }
            let made = wb.create_pivot(sheet, (row, column), spec)?;
            let event = if sheet.is_none() { tables() } else { sheet_changed(made.sheet) };
            (json!(made), event)
        }
        Op::PivotSet { sheet, pivot, spec } => (json!(wb.set_pivot(sheet, &pivot, spec)?), sheet_changed(sheet)),
        Op::PivotMove { sheet, pivot, to, row, column, layout } => {
            expect_layout(wb, to, layout)?;
            // Two sheets may have changed: clients read again.
            (json!(wb.move_pivot(sheet, &pivot, to, (row, column))?), if to == sheet { sheet_changed(sheet) } else { tables() })
        }
        Op::PivotRefresh { sheet, pivot } => (json!(wb.refresh_pivots(sheet, pivot.as_deref())?), sheet_changed(sheet)),
        Op::PivotDelete { sheet, pivot } => {
            wb.delete_pivot(sheet, &pivot)?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::SheetSlicerAdd { sheet, table, column, place } => (json!(wb.add_slicer(sheet, &table, &column, place)?), sheet_changed(sheet)),
        Op::SheetSlicerSet { sheet, slicer, place } => {
            wb.set_slicer(sheet, &slicer, place)?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::RangeToTable { sheet, area, name, header, layout } => {
            expect_layout(wb, sheet, layout)?;
            (json!(wb.range_to_table(sheet, area, &name, header)?), tables())
        }
        Op::TableToRange { table } => (json!(wb.table_to_range(&table)?), tables()),
        Op::SheetImageSet { sheet, image, place } => {
            if let Some(p) = place.as_ref().filter(|p| p.in_cell) {
                wb.refuse_area_over_tables(sheet, p.column, 1, "a picture in a cell")?;
            }
            wb.set_image(sheet, &image, place)?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::SheetNoteSet { sheet, row, column, text } => {
            wb.set_cell_note(sheet, row, column, &text)?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::RemoveRepeats { place } => {
            let out = wb.remove_repeats(&place)?;
            let event = match place {
                _ if out.repeated == 0 => None,
                alephgrid_core::Repeats::Table { table, .. } => changed(table),
                alephgrid_core::Repeats::Cells { sheet, .. } => sheet_changed(sheet),
            };
            (json!(out), event)
        }
        Op::SplitColumn { place, by, replace, names } => {
            let out = wb.split_column(&place, &by, replace, names.as_deref())?;
            (json!(out), match place { alephgrid_core::SplitPlace::Table { .. } => tables(), alephgrid_core::SplitPlace::Cells { sheet, .. } => sheet_changed(sheet) })
        }
        Op::SheetDataTableSet { sheet, table, layout } => {
            expect_layout(wb, sheet, layout)?;
            (json!(wb.set_data_table(sheet, table)?), sheet_changed(sheet))
        }
        Op::SheetDataTableDelete { sheet, area, clear } => (json!(wb.delete_data_table(sheet, area, clear)?), sheet_changed(sheet)),
        Op::SheetDataTablesRecalculate { sheet } => (json!(wb.recalculate_data_tables(sheet)?), sheet_changed(sheet)),
        Op::SheetScenarioSet { sheet, was, scenario } => (json!(wb.set_scenario(sheet, was.as_deref(), scenario)?), sheet_changed(sheet)),
        Op::SheetScenarioDelete { sheet, name } => (json!(wb.delete_scenario(sheet, &name)?), sheet_changed(sheet)),
        Op::SheetScenarioShow { sheet, name } => {
            wb.show_scenario(sheet, &name)?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::SheetScenarioReport { sheet, results } => (json!(wb.report_scenarios(sheet, &results)?), tables()),
        Op::SheetForecast { sheet, plan } => (json!(wb.forecast_sheet(sheet, &plan)?), tables()),
        Op::SheetSubtotals { sheet, plan, layout } => {
            expect_layout(wb, sheet, layout)?;
            (json!(wb.add_subtotals(sheet, &plan)?), sheet_changed(sheet))
        }
        Op::SheetSubtotalsRemove { sheet, area, layout } => {
            expect_layout(wb, sheet, layout)?;
            (json!(wb.remove_subtotals(sheet, &area)?), sheet_changed(sheet))
        }
        Op::SheetConsolidate { plan } => (json!(wb.consolidate(&plan)?), sheet_changed(plan.to.sheet)),
        Op::SheetAdvancedFilter { sheet, filter, layout } => {
            expect_layout(wb, sheet, layout)?;
            let on = filter.to.map_or(sheet, |to| to.sheet);
            (json!(wb.advanced_filter(sheet, &filter)?), sheet_changed(on))
        }
        Op::SheetGroup { sheet, axis, start, count, on } => {
            let outline = if on { wb.group_lines(sheet, axis, start, count)? } else { wb.ungroup_lines(sheet, axis, start, count)? };
            (json!(outline), sheet_changed(sheet))
        }
        Op::SheetFold { sheet, axis, start, count, collapsed } => (json!(wb.fold_group(sheet, axis, start, count, collapsed)?), sheet_changed(sheet)),
        Op::SheetFoldLevel { sheet, axis, level } => (json!(wb.fold_to_level(sheet, axis, level)?), sheet_changed(sheet)),
        Op::SheetSetHidden { sheet, axis, start, count, hidden } => {
            wb.with_sheets(|s| s.set_hidden(sheet, axis, start, count, hidden))?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::SheetMerge { sheet, area, mode } => {
            wb.refuse_area_over_tables(sheet, area.column, area.columns, "merging")?;
            wb.with_sheets(|s| s.merge(sheet, &area, mode))?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::SheetFilter { sheet, area, header, column, keep, color } => {
            if (keep.is_some() || color.is_some()) && !wb.sheet_tables(Some(sheet))?.is_empty() {
                bail!("filtering cells hides whole rows of the sheet, and with them records of the table on it; filter the table instead, or move the cells to another sheet");
            }
            let n = wb.with_sheets(|s| match &color {
                Some(by) => s.filter_range_by_color(sheet, &area, header, column, by),
                None => s.filter_range(sheet, &area, header, column, keep.as_deref()),
            })?;
            (json!(n), sheet_changed(sheet))
        }
        Op::SetSheetCharts { sheet, charts } => {
            wb.set_sheet_charts(sheet, charts)?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::MoveChart { sheet, chart, to, new_sheet } => {
            let (to, own) = match (to, new_sheet) {
                (Some(to), None) => (to, false),
                (None, Some(name)) => (wb.with_sheets(|s| s.create(&name))?.index, true),
                _ => bail!("a chart moves to one sheet: one that is there, or a new one"),
            };
            wb.move_chart(sheet, &chart, to, own)?;
            (json!(wb.sheets().info(to)?), Some(Event::Resync { revision: None }))
        }
        Op::SaveChartTemplate { template } => {
            wb.save_chart_template(template)?;
            (Value::Null, None)
        }
        Op::DeleteChartTemplate { name } => {
            wb.delete_chart_template(&name)?;
            (Value::Null, None)
        }
        Op::SheetPlaceSummary { sheet, new_sheet, row, column, cells, formulas, widths, total, layout } => {
            let width = cells.iter().map(Vec::len).max().unwrap_or(0) as u32;
            if cells.len() < 3 || width == 0 || widths.len() > width as usize {
                bail!("a summary has a heading, the names of its columns and at least one row");
            }
            let (sheet, added) = match (sheet, new_sheet) {
                (Some(s), None) => {
                    expect_layout(wb, s, layout)?;
                    (s, false)
                }
                (None, Some(name)) => (wb.with_sheets(|s| s.create(&name))?.index, true),
                _ => bail!("a summary goes on one sheet: an open one, or a new one"),
            };
            let inside = |i: &alephgrid_core::SheetInput| i.row >= row && i.column >= column && ((i.row - row) as usize) < cells.len() && i.column - column < width;
            if !formulas.iter().all(inside) {
                bail!("a summary's formulas stay inside its cells");
            }
            let values: Vec<alephgrid_core::SheetInput> = cells.iter().enumerate()
                .flat_map(|(r, line)| line.iter().enumerate().map(move |(c, p)| alephgrid_core::SheetInput { row: row.saturating_add(r as u32), column: column.saturating_add(c as u32), value: p.value.clone(), base: None }))
                .collect();
            wb.check_sheet_inputs(sheet, &values)?;
            wb.check_sheet_inputs(sheet, &formulas)?;
            wb.refuse_area_over_tables(sheet, column, width, "this summary")?;
            let area = wb.with_sheets(|s| {
                let area = s.paste_cells(sheet, (row, column), &cells, alephgrid_core::PasteMode::All)?;
                let line = |r: u32| alephgrid_core::CellArea { row: r, column, rows: 1, columns: width };
                s.set_border(sheet, line(row + 1), "bottom", "thin")?;
                if total {
                    s.set_border(sheet, line(row + cells.len() as u32 - 1), "top", "thin")?;
                }
                for (i, size) in widths.iter().enumerate().filter(|(_, w)| **w > 0) {
                    s.resize(sheet, alephgrid_core::Axis::Columns, column + i as u32, 1, *size)?;
                }
                Ok(area)
            })?;
            if !formulas.is_empty() {
                wb.set_sheet_cells(sheet, &formulas)?;
            }
            (json!(SummaryPlaced { sheet: wb.sheets().info(sheet)?, area }), if added { tables() } else { sheet_changed(sheet) })
        }
        Op::SetSheetLocks { sheet, locks, password } => {
            let locks = crate::governance::protection::checked(&ctx.state, &ctx.space, &ctx.principal, &ctx.workbook, locks, password)?;
            wb.set_sheet_locks(sheet, locks)?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::UnprotectSheet { sheet, password } => {
            crate::governance::protection::expect_may_unprotect(wb, &ctx.state, &ctx.space, ctx.role, &ctx.actor, &ctx.workbook, sheet, password.as_deref())?;
            let mut locks = wb.sheet_locks(sheet)?;
            locks.sheet = false;
            locks.password = None;
            wb.set_sheet_locks(sheet, locks)?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::SetWorkbookStructure { on } => {
            wb.set_structure_locked(on)?;
            (Value::Null, tables())
        }
        Op::SetSheetPageSetup { sheet, setup } => {
            wb.set_sheet_page_setup(sheet, setup)?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::SetSheetRules { sheet, rules } => {
            wb.set_sheet_rules(sheet, rules)?;
            (Value::Null, sheet_changed(sheet))
        }
        Op::SheetReorder { sheet, to } => {
            wb.with_sheets(|s| s.move_tab(sheet, to))?;
            (Value::Null, Some(Event::Resync { revision: None }))
        }
        Op::SheetHide { sheet } => {
            wb.with_sheets(|s| s.hide_sheet(sheet))?;
            (Value::Null, Some(Event::Resync { revision: None }))
        }
        Op::SheetUnhide { name } => {
            wb.with_sheets(|s| s.unhide_sheet(&name))?;
            (Value::Null, Some(Event::Resync { revision: None }))
        }
        Op::SheetDuplicate { sheet } => {
            let info = wb.with_sheets(|s| s.duplicate(sheet))?;
            wb.copy_sheet_things(sheet, info.index)?;
            (json!(info), Some(Event::Resync { revision: None }))
        }
        Op::SheetColor { sheet, color } => {
            wb.with_sheets(|s| s.set_tab_color(sheet, &color))?;
            (json!(wb.sheets().info(sheet)?), sheet_changed(sheet))
        }
        Op::SheetFreeze { sheet, columns, rows } => {
            wb.with_sheets(|s| match rows {
                Some(rows) => s.freeze(sheet, rows, columns),
                None => s.freeze_columns(sheet, columns),
            })?;
            (json!(wb.sheets().info(sheet)?), sheet_changed(sheet))
        }
        Op::SheetReplaceAll { search, replacement } => {
            let n = wb.with_sheets(|s| s.replace_all_sheets(&search, &replacement))?;
            (json!(n), Some(Event::SheetChanged { sheet: None, origin, revision: 0 }))
        }
        Op::SheetReplace { sheet, search, replacement, area } => {
            let n = wb.with_sheets(|s| s.replace_within(sheet, &search, &replacement, area))?;
            (json!(n), sheet_changed(sheet))
        }
        Op::SheetStyle { sheet, area, style, layout } => {
            expect_layout(wb, sheet, layout)?;
            wb.refuse_area_over_tables(sheet, area.column, area.columns, "a cell format")?;
            wb.with_sheets(|s| s.set_style(sheet, area, &style))?;
            (json!(wb.sheets().info(sheet)?), sheet_changed(sheet))
        }
        Op::SheetFormatCells { sheet, area, format, layout } => {
            expect_layout(wb, sheet, layout)?;
            wb.refuse_area_over_tables(sheet, area.column, area.columns, "a cell format")?;
            wb.with_sheets(|s| s.format_cells(sheet, area, &format))?;
            (json!(wb.sheets().info(sheet)?), sheet_changed(sheet))
        }
        Op::SheetCellStyle { sheet, area, name, layout } => {
            expect_layout(wb, sheet, layout)?;
            wb.refuse_area_over_tables(sheet, area.column, area.columns, "a cell style")?;
            wb.with_sheets(|s| s.apply_cell_style(sheet, area, &name))?;
            (json!(wb.sheets().info(sheet)?), sheet_changed(sheet))
        }
        Op::SheetCellStyleSave { name, sheet, row, column } => {
            wb.with_sheets(|s| s.save_cell_style(&name, sheet, row, column))?;
            (json!(wb.sheets().cell_styles()), sheet_changed(sheet))
        }
        Op::SheetCellStyleDelete { name } => {
            wb.with_sheets(|s| s.delete_cell_style(&name))?;
            (json!(wb.sheets().cell_styles()), Some(Event::SheetChanged { sheet: None, origin, revision: 0 }))
        }
        Op::SetCalculation { options } => (json!(wb.set_calculation(options)?), Some(Event::SheetChanged { sheet: None, origin, revision: 0 })),
        Op::Calculate { sheet } => (json!(wb.calculate(sheet)?), Some(Event::SheetChanged { sheet: None, origin, revision: 0 })),
        Op::BookLinksBreak { book } => (json!(wb.break_book_links(book.as_deref())?), Some(Event::SheetChanged { sheet: None, origin, revision: 0 })),
        Op::SheetShowsSet { sheet, gridlines, headings } => (json!(wb.set_sheet_shows(sheet, gridlines, headings)?), sheet_changed(sheet)),
        Op::SheetClearFormat { sheet, area, layout } => {
            expect_layout(wb, sheet, layout)?;
            wb.refuse_area_over_tables(sheet, area.column, area.columns, "clearing formats")?;
            wb.with_sheets(|s| s.clear_format(sheet, area))?;
            (json!(wb.sheets().info(sheet)?), sheet_changed(sheet))
        }
        Op::SheetFill { sheet, area, direction, layout } => {
            expect_layout(wb, sheet, layout)?;
            wb.refuse_area_over_tables(sheet, area.column, area.columns, "this fill")?;
            wb.with_sheets(|s| s.fill(sheet, area, direction))?;
            (json!(wb.sheets().info(sheet)?), sheet_changed(sheet))
        }
        Op::SheetDragFill { sheet, source, target, layout } => {
            expect_layout(wb, sheet, layout)?;
            wb.refuse_area_over_tables(sheet, target.column, target.columns, "this fill")?;
            wb.with_sheets(|s| s.drag_fill(sheet, source, target))?;
            (json!(wb.sheets().info(sheet)?), sheet_changed(sheet))
        }
        Op::SheetPaste { from_sheet, source, sheet, row, column, mode, transpose, layout, source_layout, rows, columns, widths } => {
            expect_layout(wb, sheet, layout)?;
            expect_layout(wb, from_sheet, source_layout)?;
            // Under a table there are no ordinary cells to copy: nothing would arrive.
            wb.refuse_area_over_tables(from_sheet, source.column, source.columns, "copying cells")?;
            let size = match (rows, columns) {
                (Some(r), Some(c)) => Some((r, c)),
                (None, None) => None,
                _ => bail!("give both rows and columns to repeat the copied cells over"),
            };
            wb.refuse_area_over_tables(sheet, column, size.map_or(if transpose { source.rows } else { source.columns }, |s| s.1), "this paste")?;
            let area = wb.with_sheets(|s| if widths && !transpose {
                s.paste_with_widths(from_sheet, source, sheet, (row, column), mode, size)
            } else {
                s.paste_over(from_sheet, source, sheet, (row, column), mode, transpose, size)
            })?;
            // A labelled range copied elsewhere carries its label (sheetlabels.rs).
            if mode != alephgrid_core::PasteMode::Formats {
                let from = wb.sheets().name_of(from_sheet)?;
                // Pasted as values, a formula's result needs the label of what it read.
                let how = if mode == alephgrid_core::PasteMode::Values { alephgrid_core::Taken::Values } else { alephgrid_core::Taken::Cells };
                if let Some((label, mask)) = wb.label_of_values(from_sheet, &source, how)? {
                    let to = wb.sheets().name_of(sheet)?;
                    let dst = (area.row, area.column, area.row + area.rows.max(1) - 1, area.column + area.columns.max(1) - 1);
                    let note = format!("copied from {from}!{}", alephgrid_core::sheets::column_name(source.column));
                    wb.label_sheet_range(&to, dst, label, mask, &note, wb.actor_name().as_deref().unwrap_or("someone"), &crate::auth::random_id())?;
                }
            }
            (json!(area), sheet_changed(sheet))
        }
        Op::SheetPasteCells { sheet, row, column, cells, mode, layout, label, mask, source, shape, reads } => {
            expect_layout(wb, sheet, layout)?;
            // Allowed values are checked for what is written (nothing, for formats only).
            if mode != alephgrid_core::PasteMode::Formats {
                let inputs: Vec<alephgrid_core::SheetInput> = cells.iter().enumerate()
                    .flat_map(|(r, line)| line.iter().enumerate().map(move |(c, p)| alephgrid_core::SheetInput { row: row + r as u32, column: column + c as u32, value: p.value.clone(), base: None }))
                    .collect();
                wb.check_sheet_inputs(sheet, &inputs)?;
            }
            let width = cells.iter().map(Vec::len).max().unwrap_or(0) as u32;
            wb.refuse_area_over_tables(sheet, column, width, "this paste")?;
            let area = wb.with_sheets(|s| s.paste_shaped(sheet, (row, column), &cells, mode, &shape.unwrap_or_default()))?;
            // Values copied from labelled table columns keep their label here (sheetlabels.rs).
            if let (Some(label), true) = (label.filter(|l| *l > alephgrid_core::Label::Internal), mode != alephgrid_core::PasteMode::Formats) {
                let to = wb.sheets().name_of(sheet)?;
                let dst = (area.row, area.column, area.row + area.rows.max(1) - 1, area.column + area.columns.max(1) - 1);
                let note = format!("pasted from {}", source.as_deref().unwrap_or("labelled table columns").chars().take(150).collect::<String>());
                let salt = format!("{}{}", crate::auth::random_id(), crate::auth::random_id());
                wb.label_sheet_range(&to, dst, label, mask.unwrap_or_default(), &note, wb.actor_name().as_deref().unwrap_or("someone"), &salt)?;
            }
            if mode != alephgrid_core::PasteMode::Formats {
                let found = wb.label_of_copied(&reads)?;
                wb.carry_label(found, sheet, &area, "copied from masked cells")?;
            }
            (json!(area), sheet_changed(sheet))
        }
        Op::SheetMove { sheet, source, row, column, layout, from_sheet, source_layout } => {
            let from = from_sheet.unwrap_or(sheet);
            expect_layout(wb, sheet, layout)?;
            if from != sheet {
                expect_layout(wb, from, source_layout)?;
            }
            let before = wb.comments(sheet)?;
            let before_from = if from != sheet { Some(wb.comments(from)?) } else { None };
            // One transaction: the target is written, then the source cleared; a failure
            // anywhere rolls both back.
            wb.refuse_area_over_tables(from, source.column, source.columns, "moving cells")?;
            wb.refuse_area_over_tables(sheet, column, source.columns, "moving cells")?;
            let area = wb.with_sheets(|s| s.move_cells(from, source, sheet, (row, column)))?;
            wb.move_comments(from, source, sheet, (row, column))?;
            let mut noted = vec![(sheet, before)];
            if let Some(b) = before_from {
                noted.push((from, b));
            }
            wb.note_comment_step(noted)?;
            let event = if from == sheet { sheet_changed(sheet) } else { Some(Event::SheetChanged { sheet: None, origin, revision: 0 }) };
            (json!(area), event)
        }
        Op::CreateSheetFromQuery { name, sql, params, allow_truncation } => {
            require_sql(ctx)?;
            (json!(wb.create_sheet_from_query_with(&name, &sql, &params, ctx.sheet_copy_rows, allow_truncation)?), tables())
        }
        Op::SqlChange { sql, params } => {
            require_sql(ctx)?;
            let out = wb.sql_change(&sql, &params)?;
            let table = out.table.clone();
            (json!(out), changed(table))
        }
        Op::SaveQuery { saved, name, kind, sql, params } => {
            require_sql(ctx)?;
            let id = Some(saved.as_str()).filter(|i| !i.is_empty());
            (json!(wb.save_query(id, &name, kind, &sql, &params)?), Some(Event::QueriesChanged { origin, revision: 0 }))
        }
        Op::RenameQuery { saved, name } => (json!(wb.rename_query(&saved, &name)?), Some(Event::QueriesChanged { origin, revision: 0 })),
        Op::DeleteQuery { saved } => {
            wb.delete_query(&saved)?;
            (Value::Null, Some(Event::QueriesChanged { origin, revision: 0 }))
        }
        Op::RefreshMaterialized { table } => {
            require_sql(ctx)?;
            (json!(wb.refresh_materialized(&table)?), changed(table))
        }
        Op::TableViewSet { table, sort, filters, base_view_rev } => {
            let current = wb.sheet_table(&table)?.ok_or_else(|| crate::auth::not_found(format!("table {table:?} not found")))?;
            if current.view_rev != base_view_rev {
                bail!(alephgrid_core::Conflict::values(format!("someone else changed the sort or filters of {table:?}; nothing was changed")));
            }
            let set = wb.set_table_view(&table, ViewSpec { sort, filters, ..current.view })?;
            let event = (set.view_rev != current.view_rev).then(|| Event::TableViewChanged { table, view: set.view.clone(), view_rev: set.view_rev, origin, revision: 0 });
            (json!(set), event)
        }
        Op::SaveView { saved, name, spec, widths } => {
            let id = Some(saved.as_str()).filter(|i| !i.is_empty());
            let table = spec.table.clone();
            (json!(wb.save_view(id, &name, spec, widths)?), Some(Event::ViewsChanged { table, origin, revision: 0 }))
        }
        Op::RenameSavedView { saved, name } => {
            let v = wb.rename_saved_view(&saved, &name)?;
            let table = v.spec.table.clone();
            (json!(v), Some(Event::ViewsChanged { table, origin, revision: 0 }))
        }
        Op::DeleteSavedView { saved } => {
            let table = wb.saved_views(None)?.into_iter().find(|v| v.id == saved).map(|v| v.spec.table).unwrap_or_default();
            wb.delete_saved_view(&saved)?;
            (Value::Null, Some(Event::ViewsChanged { table, origin, revision: 0 }))
        }
        Op::TableFromView { view_id, name } => (json!(wb.table_from_view(view_id, &name)?), tables()),
        Op::TableToSheet { view_id, name } => (json!(wb.sheet_from_view(view_id, &name, ctx.sheet_copy_rows)?), tables()),
        Op::SheetToTable { sheet, name, layout } => {
            expect_layout(wb, sheet, layout)?;
            (json!(wb.sheet_to_table(sheet, &name)?), tables())
        }
        other => bail!("{} is not a change", op_name(&other)),
    })
}

fn tab_names(wb: &Workbook) -> Vec<String> {
    wb.sheets().list().into_iter().map(|s| s.name).collect()
}

/// The event of a step undone or redone: the widest of what it changed. Sheet cells changed
/// beside a table get their own event (see `announce`).
pub(crate) fn step_event(wb: &Workbook, o: &alephgrid_core::StepOutcome, origin: u64) -> Result<Event> {
    Ok(match o.tables.as_slice() {
        // Everything may differ (a version was restored, or that was undone).
        _ if o.tabs && o.columns => Event::Resync { revision: None },
        _ if o.tabs => Event::TablesChanged { origin, revision: 0 },
        [] => Event::SheetChanged { sheet: None, origin, revision: 0 },
        [table] if o.columns || o.table.is_some() => Event::TableChanged { table: table.clone(), origin, revision: 0 },
        [table] => match wb.sheet_table(table)? {
            Some(t) if !o.views.is_empty() => Event::TableViewChanged { table: t.table, view: t.view, view_rev: t.view_rev, origin, revision: 0 },
            _ => Event::TableChanged { table: table.clone(), origin, revision: 0 },
        },
        _ => Event::Resync { revision: None },
    })
}

/// The event of a change to a table's cells.
fn edited(out: &alephgrid_core::EditOutcome, origin: u64) -> Option<Event> {
    let table = out.table.clone();
    Some(if out.rows_appended > 0 { Event::TableChanged { table, origin, revision: 0 } } else { Event::CellsChanged { table, origin, revision: 0 } })
}

/// Edits that name rows by position (new rows, or rows not read yet) must have been made
/// against the order the rows have now.
fn expect_edit_positions(wb: &Workbook, view: u64, edits: &[CellEdit], generation: Option<i64>, view_rev: Option<u64>) -> Result<()> {
    if edits.iter().all(|e| e.record.is_some()) {
        return Ok(());
    }
    if let Some(g) = generation {
        wb.expect_generation(view, g)?;
    }
    wb.expect_view_rev(view, view_rev)?;
    wb.expect_fixed_positions(view)
}

/// Refuse a sheet change computed against another layout of `sheet` (see `SheetInfo::layout`).
fn expect_layout(wb: &Workbook, sheet: u32, layout: Option<u64>) -> Result<()> {
    match layout {
        Some(l) => wb.sheets().expect_layout(sheet, l),
        None => Ok(()),
    }
}

/// Broadcast what a committed change did: its own event (or [`Event::Committed`]), then
/// tables and sheet cells that changed through formulas reading it. Returns whether the
/// change restructured something (for the home-screen summary).
pub(crate) fn announce(
    events: &tokio::sync::broadcast::Sender<Event>,
    c: &alephgrid_core::Committed,
    event: Option<Event>,
    derived: Vec<(String, bool)>,
    sheets: bool,
    origin: u64,
) -> bool {
    let Some(ev) = event else {
        let _ = events.send(Event::Committed { origin, revision: c.revision });
        return false;
    };
    let ev = with_revision(ev, c.revision);
    let structural = ev.changes_structure();
    let primary = match &ev {
        Event::CellsChanged { table, .. } | Event::TableChanged { table, .. } => Some(table.clone()),
        _ => None,
    };
    let resync = matches!(ev, Event::Resync { .. });
    let _ = events.send(ev);
    // Origin 0: no session has applied these changes itself.
    for (table, restructured) in derived.into_iter().filter(|(t, r)| !resync && (*r || primary.as_ref() != Some(t))) {
        let ev = if restructured || structural {
            Event::TableChanged { table, origin: 0, revision: c.revision }
        } else {
            Event::CellsChanged { table, origin: 0, revision: c.revision }
        };
        let _ = events.send(ev);
    }
    // Sheet cells that read the changed tables have new values.
    if sheets && !resync {
        let _ = events.send(Event::SheetChanged { sheet: None, origin: 0, revision: c.revision });
    }
    structural
}

pub(crate) fn with_revision(ev: Event, rev: u64) -> Event {
    match ev {
        Event::CellsChanged { table, origin, .. } => Event::CellsChanged { table, origin, revision: rev },
        Event::TableChanged { table, origin, .. } => Event::TableChanged { table, origin, revision: rev },
        Event::TablesChanged { origin, .. } => Event::TablesChanged { origin, revision: rev },
        Event::SheetChanged { sheet, origin, .. } => Event::SheetChanged { sheet, origin, revision: rev },
        Event::TableViewChanged { table, view, view_rev, origin, .. } => Event::TableViewChanged { table, view, view_rev, origin, revision: rev },
        Event::ViewsChanged { table, origin, .. } => Event::ViewsChanged { table, origin, revision: rev },
        Event::QueriesChanged { origin, .. } => Event::QueriesChanged { origin, revision: rev },
        Event::AgentsChanged { origin, .. } => Event::AgentsChanged { origin, revision: rev },
        Event::Resync { .. } => Event::Resync { revision: Some(rev) },
        other => other,
    }
}

/// Machine-readable code for an error reply, if the error has one.
pub fn error_code(e: &anyhow::Error) -> Option<&'static str> {
    for c in e.chain() {
        if let Some(j) = c.downcast_ref::<JobError>() {
            return Some(j.code());
        }
        if let Some(d) = c.downcast_ref::<crate::auth::Denied>() {
            return Some(d.code());
        }
        if c.downcast_ref::<crate::quota::QuotaExceeded>().is_some() {
            return Some("quota");
        }
        if c.downcast_ref::<alephgrid_core::limits::TooLarge>().is_some() {
            return Some("too_large");
        }
        if c.downcast_ref::<alephgrid_core::Conflict>().is_some() {
            return Some("conflict");
        }
        if c.downcast_ref::<alephgrid_core::NotAllowed>().is_some() {
            return Some("not_allowed");
        }
        if c.downcast_ref::<alephgrid_core::IsChange>().is_some() {
            return Some("sql_change");
        }
        if c.downcast_ref::<alephgrid_core::BadParameter>().is_some() {
            return Some("bad_parameter");
        }
        if c.downcast_ref::<alephgrid_core::SchemaChanged>().is_some() {
            return Some("schema_changed");
        }
        if let Some(f) = c.downcast_ref::<crate::runtime::RuntimeFailure>() {
            return Some(match f.kind {
                crate::runtime::FailureKind::Capacity => "capacity",
                crate::runtime::FailureKind::Quota => "quota",
                _ => "unavailable",
            });
        }
    }
    let text = format!("{e:#}");
    if text.contains("this workbook was closed") || text.contains("shutting down") {
        return Some("unavailable");
    }
    None
}

/// `text` with the data directory (as configured and as resolved) replaced by `<data>`. A
/// relative one may be a plain word, such as `data`: it is replaced only where a path starts.
pub fn redact(text: &str, data_dir: &std::path::Path) -> String {
    let mut out = text.to_string();
    let mut forms = vec![data_dir.to_string_lossy().to_string()];
    if let Ok(c) = data_dir.canonicalize() {
        forms.push(c.to_string_lossy().to_string());
        // Windows resolves to `\\?\C:\…`, and the engine writes some paths with `/`.
        // A message that quotes a name doubles its backslashes.
        #[cfg(windows)]
        for f in forms.clone() {
            let plain = f.trim_start_matches(r"\\?\").to_string();
            forms.push(plain.replace('\\', "/"));
            forms.push(plain.replace('\\', r"\\"));
            forms.push(plain);
        }
    }
    forms.sort_by_key(|f| std::cmp::Reverse(f.len()));
    for f in forms.iter().filter(|f| f.len() > 1) {
        out = if std::path::Path::new(f).is_absolute() { out.replace(f.as_str(), "<data>") } else { redact_relative(&out, f) };
    }
    out
}

fn redact_relative(text: &str, dir: &str) -> String {
    let dir = dir.trim_end_matches(['/', '\\']);
    if dir.len() < 2 {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for (at, _) in text.match_indices(dir) {
        let end = at + dir.len();
        let within_a_word = text[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
        if !within_a_word && text[end..].starts_with(['/', '\\']) {
            out.push_str(&text[done..at]);
            out.push_str("<data>");
            done = end;
        }
    }
    out.push_str(&text[done..]);
    out
}

// ------------------------------------------------------------------ outbox

/// A session's unsent frames, bounded in bytes. Replies always queue; events are dropped
/// (and a `resync` sent later) once the queue is above the pause mark; past the maximum the
/// session is closed. The read loop stops reading requests while the queue is above the
/// pause mark, so a client that does not read its replies cannot make the server buffer
/// without limit.
pub struct Outbox {
    queue: Mutex<VecDeque<String>>,
    bytes: AtomicUsize,
    peak: AtomicUsize,
    lagged: AtomicBool,
    /// The latest revision this session was told about (or would have been, had its events
    /// not been dropped).
    latest: std::sync::atomic::AtomicU64,
    pub too_slow: AtomicBool,
    pause: usize,
    max: usize,
    ready: Notify,
    drained: Notify,
}

impl Outbox {
    fn new(pause: usize, max: usize) -> Outbox {
        Outbox {
            queue: Mutex::new(VecDeque::new()),
            bytes: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            lagged: AtomicBool::new(false),
            latest: std::sync::atomic::AtomicU64::new(0),
            too_slow: AtomicBool::new(false),
            pause,
            max,
            ready: Notify::new(),
            drained: Notify::new(),
        }
    }

    fn push(&self, text: String, reply: bool) {
        let len = text.len();
        let now = self.bytes.load(Ordering::SeqCst);
        // Once events are dropped, later ones are too until the resync goes out: the
        // client refreshes everything then.
        if !reply && (now + len > self.pause || self.lagged.load(Ordering::SeqCst)) {
            self.lagged.store(true, Ordering::SeqCst);
            return;
        }
        let total = self.bytes.fetch_add(len, Ordering::SeqCst) + len;
        self.peak.fetch_max(total, Ordering::SeqCst);
        if total > self.max {
            self.too_slow.store(true, Ordering::SeqCst);
            self.drained.notify_waiters();
        }
        self.queue.lock().unwrap().push_back(text);
        self.ready.notify_one();
    }

    /// Queue an event for this session alone.
    pub fn event(&self, text: String) {
        self.push(text, false);
    }

    fn pop(&self) -> Option<String> {
        self.queue.lock().unwrap().pop_front()
    }

    fn sent(&self, len: usize) {
        let left = self.bytes.fetch_sub(len, Ordering::SeqCst) - len;
        if left <= self.pause {
            self.drained.notify_waiters();
        }
        if left < self.pause / 2 && self.lagged.swap(false, Ordering::SeqCst) {
            let latest = self.latest.load(Ordering::SeqCst);
            self.push(serde_json::to_string(&Event::Resync { revision: Some(latest) }).unwrap(), true);
        }
    }

    pub fn bytes(&self) -> usize {
        self.bytes.load(Ordering::SeqCst)
    }

    pub fn peak(&self) -> usize {
        self.peak.load(Ordering::SeqCst)
    }
}

/// What `/api/admin/sessions` reports about one connection.
pub struct SessionInfo {
    pub workbook: String,
    /// Whose window it is (`Principal::actor`).
    pub actor: String,
    pub outbox: Arc<Outbox>,
}

/// Recheck a connection's access: its credential is still valid and it still sees the
/// workbook's space. Returns the current principal and role.
fn recheck(state: &Shared, principal: &Principal, workbook: &str) -> Result<(Principal, SpaceRole, crate::auth::Space)> {
    let p = state.auth.still_valid(principal)?;
    let (space, role) = state.enter(&p, workbook, Cap::View)?;
    Ok((p, role, space))
}

/// What a committed change, an export or a publication puts in the audit log (7.10).
fn audit(state: &Shared, p: &Principal, space: &crate::auth::Space, workbook: &str, (op, summary): (&str, String), c: &alephgrid_core::Committed) {
    let (revision, result) = (c.revision, &c.result);
    let detail = json!({ "op": op, "revision": revision, "summary": summary });
    state.auth.record(p, "workbook_changed", space, workbook, detail);
    match op {
        "publish_function" => {
            let versions = result["versions"].as_array().map(|v| v.len()).unwrap_or(0);
            state.auth.record(p, "function_published", space, workbook, json!({ "function": result["name"], "version": versions, "revision": revision }));
        }
        "delete_function" => state.auth.record(p, "function_deleted", space, workbook, json!({ "revision": revision })),
        "rename_function" => state.auth.record(p, "function_renamed", space, workbook, json!({ "revision": revision })),
        "pin_functions" => state.auth.record(p, "functions_pinned", space, workbook, json!({ "revision": revision })),
        _ => {}
    }
}

/// Serve one connection. `lease` keeps the allocation from closing while the session sets
/// up; after that, only its operations count as activity (7.16).
pub async fn serve_socket(socket: WebSocket, state: Shared, lease: crate::state::Lease, principal: Principal, role: SpaceRole, space: crate::auth::Space) {
    let handle = lease.handle();
    let session = state.next_session_id();
    // Subscribe before anything else, so an event during setup (a deletion) is not missed.
    let mut events = handle.events.subscribe();
    handle.session_started();
    let _ = handle.touch(true);
    let outbox = Arc::new(Outbox::new(state.config.outbox_pause_bytes, state.config.outbox_max_bytes));
    state.sessions.lock().unwrap().insert(session, SessionInfo { workbook: handle.id.clone(), actor: principal.actor(), outbox: outbox.clone() });
    state.metrics.inc("alephgrid_websocket_connections_total", &[]);
    let revision = {
        let h = handle.clone();
        tokio::task::spawn_blocking(move || {
            // Keep home-screen counts accurate, including for workbooks made by older versions.
            let _ = h.refresh_summary();
            h.with_reader(|r| r.revision()).unwrap_or(0)
        })
        .await
        .unwrap_or(0)
    };
    let (mut sink, mut stream) = socket.split();
    outbox.latest.fetch_max(revision, Ordering::SeqCst);
    let hello = json!({ "event": "hello", "session": session, "workbook": handle.meta.lock().unwrap().clone(), "revision": revision, "role": role });
    outbox.push(hello.to_string(), true);
    // Results still being worked out from before this session; later ones come as events.
    let waiting = handle.waiting.borrow().len();
    if waiting > 0 {
        outbox.push(serde_json::to_string(&Event::Calculating { waiting, changed: false }).unwrap(), false);
    }
    drop(lease);

    // Writer: sends queued frames in order; closes the socket when told to.
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let writer = {
        let outbox = outbox.clone();
        let mut stop = stop_rx.clone();
        tokio::spawn(async move {
            // Once the session ends, a client that does not read gets this long to take
            // what is queued; then it is abandoned.
            let mut give_up: Option<tokio::time::Instant> = None;
            loop {
                while let Some(text) = outbox.pop() {
                    let len = text.len();
                    // A stop arriving mid-send must not drop this frame (it may be the
                    // closing notice): keep sending it, now with a deadline.
                    let mut send = std::pin::pin!(sink.send(Message::Text(text.into())));
                    let sent = match give_up {
                        Some(t) => tokio::time::timeout_at(t, &mut send).await.ok(),
                        None => tokio::select! {
                            r = &mut send => Some(r),
                            _ = stop.changed() => {
                                let t = tokio::time::Instant::now() + Duration::from_secs(2);
                                give_up = Some(t);
                                tokio::time::timeout_at(t, &mut send).await.ok()
                            }
                        },
                    };
                    match sent {
                        Some(Ok(())) => outbox.sent(len),
                        _ => return,
                    }
                    if outbox.too_slow.load(Ordering::SeqCst) {
                        return;
                    }
                }
                if *stop.borrow() {
                    let deadline = give_up.unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(2));
                    let _ = tokio::time::timeout_at(deadline, sink.send(Message::Close(None))).await;
                    return;
                }
                tokio::select! {
                    _ = outbox.ready.notified() => {}
                    _ = stop.changed() => {}
                }
            }
        })
    };

    // Events from other sessions and from the server.
    if handle.is_closing() {
        // Closed (deleted or stopped) before we subscribed: say so and end.
        let ev = if handle.is_deleted() { Event::WorkbookDeleted { origin: 0 } } else { Event::WorkbookClosed { reason: "stopped".into() } };
        let _ = handle.events.send(ev);
    }
    let forwarder = {
        let outbox = outbox.clone();
        let stop_tx = stop_tx.clone();
        let by_link = matches!(principal, crate::auth::Principal::Link { .. });
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(ev) => {
                        if let Some(r) = ev.revision() {
                            outbox.latest.fetch_max(r, Ordering::SeqCst);
                        }
                        // The holder of a link is not told who else is at work.
                        let ev = match ev {
                            Event::AgentActivity { .. } | Event::ChangesetChanged { .. } if by_link => continue,
                            Event::AgentsChanged { origin, revision } if by_link => Event::Committed { origin, revision },
                            ev => ev,
                        };
                        let end = matches!(ev, Event::WorkbookDeleted { .. } | Event::WorkbookClosed { .. });
                        outbox.push(serde_json::to_string(&ev).unwrap(), end);
                        if end {
                            let _ = stop_tx.send(true);
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        outbox.lagged.store(true, Ordering::SeqCst);
                    }
                    Err(_) => break,
                }
            }
        })
    };

    // Access: rechecked whenever identities or roles change and when the credential expires.
    // Losing it ends the connection; a changed role applies to the next request.
    let access = Arc::new(Mutex::new((principal, role, space)));
    let mut last_touch = std::time::Instant::now();
    let guard = {
        let (outbox, stop_tx, access, state, workbook) = (outbox.clone(), stop_tx.clone(), access.clone(), state.clone(), handle.id.clone());
        let mut changes = state.auth.subscribe();
        let mut stop = stop_rx.clone();
        tokio::spawn(async move {
            loop {
                let p = access.lock().unwrap().0.clone();
                // The session's expiry, or its idle limit if that comes first (EA.3.4).
                let expires = { let s = state.clone(); tokio::task::spawn_blocking(move || s.auth.recheck_by(&p)).await.ok().flatten() };
                let until = expires.map(|e| Duration::from_millis(e.saturating_sub(crate::auth::now_ms()))).unwrap_or(Duration::from_secs(3600));
                tokio::select! {
                    r = changes.changed() => if r.is_err() { break },
                    _ = tokio::time::sleep(until) => {}
                    _ = stop.changed() => break,
                }
                let (p, before, _) = access.lock().unwrap().clone();
                let (s, w) = (state.clone(), workbook.clone());
                let checked = tokio::task::spawn_blocking(move || recheck(&s, &p, &w)).await;
                match checked {
                    Ok(Ok((p, role, space))) => {
                        *access.lock().unwrap() = (p, role, space);
                        if role != before {
                            outbox.push(serde_json::to_string(&Event::RoleChanged { role }).unwrap(), true);
                        }
                    }
                    Ok(Err(e)) if e.chain().any(|c| c.downcast_ref::<crate::auth::Denied>().is_some()) => {
                        let reason = match e.chain().find_map(|c| c.downcast_ref::<crate::auth::Denied>()) {
                            Some(crate::auth::Denied::Unauthenticated) => "signed_out",
                            _ => "no_access",
                        };
                        outbox.push(serde_json::to_string(&Event::AccessRevoked { reason: reason.into() }).unwrap(), true);
                        let _ = stop_tx.send(true);
                        break;
                    }
                    // A failure to check (the control database) is not a revocation; try again.
                    _ => tokio::time::sleep(Duration::from_secs(1)).await,
                }
            }
        })
    };
    let views = Arc::new(Mutex::new(HashSet::new()));
    let cancels: Arc<Mutex<HashMap<u64, watch::Sender<bool>>>> = Arc::new(Mutex::new(HashMap::new()));
    // Set when the session ends (the workbook closed, or the client left): work withdrawn
    // then was not cancelled by the client and must be sent again, so it answers
    // `unavailable`, never `cancelled`.
    let ending = Arc::new(AtomicBool::new(false));
    let mut jobs = tokio::task::JoinSet::new();
    loop {
        // Backpressure: do not read more requests while replies pile up unsent.
        while outbox.bytes() > outbox.pause && !outbox.too_slow.load(Ordering::SeqCst) && !*stop_rx.borrow() {
            tokio::select! {
                _ = outbox.drained.notified() => {}
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
                _ = stop_rx.changed() => {}
            }
        }
        if outbox.too_slow.load(Ordering::SeqCst) {
            tracing::warn!(session, "closing a connection whose client is not reading its replies");
            break;
        }
        let msg = tokio::select! {
            msg = stream.next() => match msg {
                Some(Ok(msg)) => msg,
                _ => break,
            },
            _ = stop_rx.changed() => break,
            Some(_) = jobs.join_next(), if !jobs.is_empty() => continue,
        };
        let text = match msg {
            Message::Text(t) => t.to_string(),
            Message::Close(_) => break,
            _ => continue,
        };
        let envelope: Envelope = match serde_json::from_str(&text) {
            Ok(e) => e,
            Err(e) => {
                let id = serde_json::from_str::<Value>(&text).ok().and_then(|v| v["id"].as_u64());
                outbox.push(json!({ "id": id, "ok": false, "error": format!("bad request: {e}") }).to_string(), true);
                continue;
            }
        };
        let id = envelope.id;
        // Each operation is meaningful activity and keeps the allocation open while it runs.
        let op_lease = crate::state::Lease::new(handle.clone());
        // Authorization of this request: the role as last rechecked, and an expired
        // credential refuses everything (its revocation follows from the guard).
        let (expired, role, space_now) = {
            let a = access.lock().unwrap();
            (a.0.expires_at().is_some_and(|e| e <= crate::auth::now_ms()), a.1, a.2.clone())
        };
        if expired {
            let e = anyhow::Error::new(crate::auth::Denied::Unauthenticated);
            outbox.push(error_reply(id, &e, &state.config.data_dir).to_string(), true);
            continue;
        }
        // Work over the WebSocket keeps the session from going idle.
        if last_touch.elapsed() >= Duration::from_millis(crate::auth::store::TOUCH_MS) {
            last_touch = std::time::Instant::now();
            if let crate::auth::Principal::User { session, .. } = &access.lock().unwrap().0 {
                let (s, h) = (state.clone(), session.clone());
                tokio::task::spawn_blocking(move || s.auth.store.touch_session(&h, 0));
            }
        }
        // The command layer decides (E1): capabilities in the space, and the risk the
        // principal may take (tokens never commit changes).
        let authorized = {
            let a = access.lock().unwrap();
            crate::ops::authorize(&crate::ops::OpCtx { principal: &a.0, role, space: &space_now, mode: crate::ops::Mode::Commit, legacy_writing_tokens: state.auth.config.legacy_writing_tokens }, &envelope.op)
        };
        if let Err(e) = authorized {
            outbox.push(error_reply(id, &e, &state.config.data_dir).to_string(), true);
            continue;
        }
        if let Some(v) = view_named(&envelope.op).filter(|v| !views.lock().unwrap().contains(v)) {
            outbox.push(error_reply(id, &anyhow::anyhow!("unknown view {v}"), &state.config.data_dir).to_string(), true);
            continue;
        }
        // The built-in assistant: answered beside the queue, because it may wait for a provider.
        if matches!(envelope.op, Op::AssistantState | Op::AssistantSend { .. } | Op::AssistantStop | Op::AssistantClear | Op::AssistantSql { .. }) {
            let (state, workbook, op, outbox, principal) = (state.clone(), handle.id.clone(), envelope.op, outbox.clone(), access.lock().unwrap().0.clone());
            let (cancel_tx, mut cancel_rx) = watch::channel(false);
            cancels.lock().unwrap().insert(id, cancel_tx);
            let cancels = cancels.clone();
            jobs.spawn(async move {
                let _lease = op_lease;
                let data_dir = state.config.data_dir.clone();
                let cancelled = async {
                    while !*cancel_rx.borrow() {
                        if cancel_rx.changed().await.is_err() {
                            std::future::pending::<()>().await;
                        }
                    }
                };
                let out = tokio::select! {
                    r = assistant(state, principal, workbook, op) => r,
                    _ = cancelled => Err(anyhow::Error::new(JobError::Cancelled)),
                };
                cancels.lock().unwrap().remove(&id);
                let reply = match out {
                    Ok(v) => json!({ "id": id, "ok": true, "result": v }),
                    Err(e) => error_reply(id, &e, &data_dir),
                };
                outbox.push(reply.to_string(), true);
            });
            continue;
        }
        let Some((is_write, class)) = classify(&envelope.op) else {
            let result = match envelope.op {
                Op::CloseView { view_id } => {
                    views.lock().unwrap().remove(&view_id);
                    let h = handle.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        h.with_reader(|r| {
                            r.close_view(view_id);
                            Ok(())
                        })
                    })
                    .await;
                    Value::Null
                }
                Op::Cancel { request } => {
                    let found = cancels.lock().unwrap().get(&request).map(|c| c.send(true).is_ok()).unwrap_or(false);
                    json!(found)
                }
                Op::CancelRecalculation { table } => json!(handle.cancel_recalculation(&table)),
                Op::Recalculate { table } => {
                    let h = handle.clone();
                    let t = table.clone();
                    let ticket = tokio::task::spawn_blocking(move || h.with_reader(|r| Ok(r.shared().results_queued(&t)))).await;
                    match ticket {
                        Ok(Ok(k)) => {
                            handle.recalculate_later(vec![(table, k)], 0, state.config.job_timeout);
                            json!(true)
                        }
                        _ => json!(false),
                    }
                }
                _ => unreachable!("classified as immediate"),
            };
            outbox.push(json!({ "id": id, "ok": true, "result": result }).to_string(), true);
            continue;
        };
        // Before this waits for the writer: the agent's own change may hold it.
        if let Op::AgentStop { connection } = &envelope.op {
            crate::governance::direct::cancel(&handle.id, connection);
        }
        // Bulk work holds one of the space's job slots while queued and running, and bulk
        // changes are refused once the space is at its storage limit (7.07).
        let slot = if class == Class::Bulk {
            let space_id = access.lock().unwrap().2.id.clone();
            let s = state.clone();
            let checked = tokio::task::spawn_blocking(move || {
                if is_write {
                    s.check_storage(&space_id, 0)?;
                }
                s.job_slot(&space_id)
            })
            .await
            .map_err(anyhow::Error::from)
            .and_then(|r| r);
            match checked {
                Ok(slot) => Some(slot),
                Err(e) => {
                    outbox.push(error_reply(id, &e, &state.config.data_dir).to_string(), true);
                    continue;
                }
            }
        } else {
            None
        };
        let limit = if class == Class::Bulk { state.config.job_timeout } else { state.config.request_timeout };
        let timeout = envelope.timeout_ms.map(Duration::from_millis).unwrap_or(limit).min(limit);
        let job = Job { key: (session, id), class, deadline: Instant::now() + timeout };
        // Queue in arrival order: requests of one connection run in the order sent.
        let lane = if is_write { crate::sched::Lane::Write } else { crate::sched::Lane::Read };
        let ticket = match handle.enqueue(&job, lane) {
            Ok(t) => t,
            Err(e) => {
                outbox.push(error_reply(id, &e, &state.config.data_dir).to_string(), true);
                continue;
            }
        };
        let (cancel_tx, cancel_rx) = watch::channel(false);
        cancels.lock().unwrap().insert(id, cancel_tx);
        // A function's tests see a cancel through a flag. The watcher ends when the request
        // leaves the cancel table (its sender is dropped).
        let cancel_flag = Arc::new(AtomicBool::new(false));
        if matches!(envelope.op, Op::TestFunction { .. }) {
            let (flag, mut rx) = (cancel_flag.clone(), cancel_rx.clone());
            tokio::spawn(async move {
                while !*rx.borrow() {
                    if rx.changed().await.is_err() {
                        return;
                    }
                }
                flag.store(true, Ordering::SeqCst);
            });
        }
        let (principal, space) = {
            let a = access.lock().unwrap();
            (a.0.clone(), a.2.clone())
        };
        let ctx = Ctx {
            state: state.clone(),
            principal: principal.clone(),
            space: space.clone(),
            session,
            actor: principal.actor(),
            role,
            allow_sql: state.config.allow_sql,
            sheet_copy_rows: state.config.sheet_copy_rows,
            views: views.clone(),
            workbook: handle.id.clone(),
            export_dir: state.workbook_scratch(".exports", &handle.id),
            downloads: state.downloads.clone(),
            tested: None,
            database: handle.dir.join("data.duckdb"),
            max_workbook_bytes: state.config.max_workbook_bytes,
            cancel: cancel_flag,
        };
        let data_dir = state.config.data_dir.clone();
        let recalc_timeout = state.config.job_timeout;
        let (handle, outbox, cancels) = (handle.clone(), outbox.clone(), cancels.clone());
        let progress: Option<Box<dyn Fn(f64) + Send>> = (class == Class::Bulk).then(|| {
            let outbox = outbox.clone();
            Box::new(move |p: f64| outbox.push(serde_json::to_string(&Event::Progress { request: id, percentage: p }).unwrap(), false))
                as Box<dyn Fn(f64) + Send>
        });
        let actor = principal.actor();
        let audit_state = state.clone();
        let op = envelope.op;
        let mutation_id = envelope.mutation_id;
        let step_label = envelope.step_label;
        let ending = ending.clone();
        let withdrawn = move |e: anyhow::Error| -> anyhow::Error {
            let cancelled = e.chain().any(|c| matches!(c.downcast_ref::<JobError>(), Some(JobError::Cancelled)));
            if cancelled && ending.load(Ordering::SeqCst) {
                anyhow::anyhow!("this workbook was closed on the server before this ran; reconnect and send it again")
            } else {
                e
            }
        };
        jobs.spawn(async move {
            let _slot = slot;
            let _lease = op_lease;
            let mut ctx = ctx;
            // A Python definition's tests run now, in a worker, not under the writer.
            if let Op::PublishFunction { definition } = &op {
                if let (alephgrid_core::FunctionKind::Python, Some(rt)) = (&definition.kind, handle.functions.runtime_impl()) {
                    let d = definition.clone();
                    let tested = tokio::task::spawn_blocking(move || alephgrid_core::functions::test_python(&d, rt.as_ref(), &AtomicBool::new(false))).await;
                    ctx.tested = tested.ok().and_then(|t| t.ok());
                }
            }
            let reply = if is_write {
                let name = op_name(&op);
                let audit_op = name.clone();
                let summary = summary(&op);
                let audit_summary = summary.clone();
                let view = view_of(&op);
                let after = comment_after(&op);
                let (events, origin) = (handle.events.clone(), session);
                let work = Work::Write(Box::new(move |wb: &mut Workbook| {
                    let mut event = None;
                    let committed = wb.labelled(step_label.as_deref(), |wb| {
                        wb.mutate(
                            Mutation { id: mutation_id.as_deref(), op: &name, actor: Some(&actor), summary },
                            view,
                            |wb| {
                                // A person's changes: a connected Table refuses them, or keeps
                                // them until they are sent to its source (drafts.rs).
                                let (value, ev) = wb.guarding_sources(|wb| wb.with_role(ctx.role.as_str(), |wb| write(wb, op, &ctx)))?;
                                event = ev;
                                Ok(value)
                            },
                        )
                    })?;
                    // Tables whose values changed through formulas that read what changed
                    // (another table's rows, sheet cells) get their own refresh event.
                    let derived: Vec<(String, bool)> = if committed.replayed || event.is_none() {
                        Vec::new()
                    } else {
                        wb.changed_tables(committed.revision).unwrap_or_else(|e| {
                            tracing::warn!("finding tables changed by revision {}: {e:#}", committed.revision);
                            Vec::new()
                        })
                    };
                    let sheets = !committed.replayed && wb.changed_table_cells();
                    // Stored formula results this change made stale, queued at once so views
                    // opened meanwhile show the last results, flagged, without rebuilding.
                    let queued: Vec<(String, u64)> = if committed.replayed {
                        Vec::new()
                    } else {
                        wb.stale_results().unwrap_or_default().into_iter().map(|t| { let k = wb.shared().results_queued(&t); (t, k) }).collect()
                    };
                    // Announced here, on the writer, so events go out in revision order.
                    let structural = if committed.replayed { None } else { Some(announce(&events, &committed, event, derived, sheets, origin)) };
                    Ok((committed, structural, queued))
                }));
                match handle.run_queued(ticket, job, Some(cancel_rx), progress, work).await {
                    Ok((c, structural, queued)) => {
                        if !c.replayed {
                            audit(&audit_state, &principal, &space, &handle.id, (&audit_op, audit_summary), &c);
                            if let Some(after) = after {
                                crate::integrations::mentions::tell(&audit_state, &principal, &space, &handle.id, after, &c.result);
                            }
                            if class == Class::Bulk {
                                audit_state.quota.forget(&space.id);
                            }
                        }
                        handle.recalculate_later(queued, c.revision, recalc_timeout);
                        // New sheet cells or columns may call Python functions not computed yet.
                        handle.compute_functions_later();
                        if let Some(structural) = structural {
                            let h = handle.clone();
                            tokio::task::spawn_blocking(move || {
                                let result = if structural { h.refresh_summary() } else { h.touch(false) };
                                if let Err(e) = result {
                                    tracing::warn!("updating workbook metadata: {e:#}");
                                }
                            });
                        }
                        let mut r = json!({ "id": id, "ok": true, "result": c.result, "revision": c.revision });
                        if c.replayed {
                            r["replayed"] = json!(true);
                        }
                        r
                    }
                    Err(e) => {
                        // A write that ran out of disk leaves its blocks in the file: give
                        // the disk reserve back so the server can still record and restart.
                        audit_state.controller.disk_reserve.note(&e);
                        error_reply(id, &withdrawn(e), &data_dir)
                    }
                }
            } else {
                let downloads = ctx.downloads.clone();
                let exporting = matches!(op, Op::ExportQuery { .. });
                let cancelled = cancel_rx.clone();
                let work = Work::Read(Box::new(move |r: &Reader| ctx.state.read_as(&ctx.principal, &ctx.workbook, ctx.role, r, |r| read(r, op, &ctx))));
                let result = handle.run_queued(ticket, job, Some(cancel_rx), progress, work).await;
                // Leave the cancel table before deciding: a cancel that found the request
                // (and answered `true`) has already set the flag checked below.
                let was_cancelled = {
                    let mut c = cancels.lock().unwrap();
                    c.remove(&id);
                    *cancelled.borrow()
                };
                match result {
                    // A read cancelled while it finished anyway publishes nothing (an export's
                    // file is removed): the client has moved on.
                    Ok(v) if was_cancelled => {
                        if let Some(d) = v.get("download").and_then(Value::as_str) {
                            downloads.discard(d);
                        }
                        error_reply(id, &withdrawn(anyhow::Error::new(JobError::Cancelled)), &data_dir)
                    }
                    Ok(v) => {
                        if exporting {
                            let detail = json!({ "kind": "query", "rows": v["rows"], "bytes": v["bytes"], "revision": v["revision"] });
                            audit_state.auth.record(&principal, "data_exported", &space, &handle.id, detail);
                        }
                        json!({ "id": id, "ok": true, "result": v })
                    }
                    Err(e) => {
                        audit_state.controller.disk_reserve.note(&e);
                        error_reply(id, &withdrawn(e), &data_dir)
                    }
                }
            };
            cancels.lock().unwrap().remove(&id);
            outbox.push(reply.to_string(), true);
        });
    }

    // Queued work of this session is withdrawn and running work interrupted. A change
    // that already committed stays committed (a retry with its mutation id is not applied
    // twice).
    ending.store(true, Ordering::SeqCst);
    for (_, c) in cancels.lock().unwrap().drain() {
        let _ = c.send(true);
    }
    while jobs.join_next().await.is_some() {}
    forwarder.abort();
    guard.abort();
    let _ = stop_tx.send(true);
    if outbox.too_slow.load(Ordering::SeqCst) {
        writer.abort();
    }
    let _ = writer.await;
    state.sessions.lock().unwrap().remove(&session);
    handle.session_ended();
    let leftover: Vec<u64> = views.lock().unwrap().drain().collect();
    if !leftover.is_empty() && !handle.is_closing() {
        let h = handle.clone();
        let _ = tokio::task::spawn_blocking(move || {
            h.with_reader(|r| {
                for v in leftover {
                    r.close_view(v);
                }
                Ok(())
            })
        })
        .await;
    }
    // The home screen shows the workbook as it was left.
    if handle.sessions() == 0 && !handle.is_closing() {
        let _ = crate::preview::refresh(&state, &handle).await;
    }
    // A socket dropped with something unread (a ping sent meanwhile) is reset, and a Windows
    // client then loses what it had not read yet, such as why the workbook closed. Read until
    // the client has answered the close, for a moment at most.
    #[cfg(windows)]
    let _ = tokio::time::timeout(Duration::from_secs(1), async { while let Some(Ok(_)) = stream.next().await {} }).await;
}

/// Answer an operation of the built-in assistant.
async fn assistant(state: Shared, principal: Principal, workbook: String, op: Op) -> Result<Value> {
    use crate::governance::assistant as a;
    if let Op::AssistantSql { question } = &op {
        return Ok(json!(a::sql(&state, &principal, &workbook, question).await?));
    }
    // `send` starts the answer as a task of the runtime this thread belongs to.
    tokio::task::spawn_blocking(move || {
        Ok(match op {
            Op::AssistantState => json!(a::state_of(&state, &principal, &workbook)?),
            Op::AssistantSend { text, look } => json!(a::send(&state, &principal, &workbook, &text, &look)?),
            Op::AssistantStop => json!(a::stop(&state, &principal, &workbook)?),
            Op::AssistantClear => json!(a::clear(&state, &principal, &workbook)?),
            _ => unreachable!("not an operation of the assistant"),
        })
    })
    .await?
}

/// An error reply. Paths inside the server's data directory are not shown to clients.
fn error_reply(id: u64, e: &anyhow::Error, data_dir: &std::path::Path) -> Value {
    let mut r = json!({ "id": id, "ok": false, "error": redact(&format!("{e:#}"), data_dir) });
    if let Some(code) = error_code(e) {
        r["code"] = json!(code);
    }
    // What the change addressed moved: there is nothing to overwrite, only to refresh.
    if e.chain().any(|c| c.downcast_ref::<alephgrid_core::Conflict>().is_some_and(|c| c.moved)) {
        r["moved"] = json!(true);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(revision: u64) -> String {
        serde_json::to_string(&Event::CellsChanged { table: "t".into(), origin: 1, revision }).unwrap()
    }

    #[test]
    fn a_relative_data_folder_is_redacted_only_where_it_is_a_path() {
        let data = std::path::Path::new("data");
        for same in ["B2:C4 holds the results of a data table", "metadata/x", "my_data/x", "data"] {
            assert_eq!(redact(same, data), same);
        }
        assert_eq!(redact("cannot open data/x.duckdb", data), "cannot open <data>/x.duckdb");
        assert_eq!(redact(r"data\x and 'data/y'", data), r"<data>\x and '<data>/y'");
        assert_eq!(redact("./data/x", std::path::Path::new("./data/")), "<data>/x");
    }

    #[test]
    fn an_absolute_data_folder_is_redacted_everywhere() {
        let dir = tempfile::tempdir().unwrap();
        let (given, resolved) = (dir.path().to_path_buf(), dir.path().canonicalize().unwrap());
        for d in [&given, &resolved] {
            let text = format!("cannot open {0}/x.duckdb in {0}: a data table", d.display());
            assert_eq!(redact(&text, &given), "cannot open <data>/x.duckdb in <data>: a data table");
        }
    }

    /// Once a slow client's events are dropped, later ones are dropped too until it has
    /// caught up; then one resync names the latest revision it was not told about.
    #[test]
    fn dropped_events_end_in_one_resync_with_the_latest_revision() {
        let frame = event(1).len();
        let outbox = Outbox::new(frame * 3, frame * 100);
        for r in 1..=3 {
            outbox.latest.fetch_max(r, Ordering::SeqCst);
            outbox.push(event(r), false);
        }
        // Over the pause threshold: 4 is dropped, and 5 too although there would be room.
        outbox.latest.fetch_max(4, Ordering::SeqCst);
        outbox.push(event(4), false);
        assert!(outbox.lagged.load(Ordering::SeqCst));
        let first = outbox.pop().unwrap();
        outbox.sent(first.len());
        outbox.latest.fetch_max(5, Ordering::SeqCst);
        outbox.push(event(5), false);
        // Replies are never dropped.
        outbox.push("{\"id\":9,\"ok\":true}".into(), true);
        let mut out = vec![first];
        while let Some(f) = outbox.pop() {
            outbox.sent(f.len());
            out.push(f);
        }
        let revisions: Vec<Value> = out.iter().map(|f| serde_json::from_str::<Value>(f).unwrap()).collect();
        assert_eq!(
            revisions,
            vec![
                json!({ "event": "cells_changed", "table": "t", "origin": 1, "revision": 1 }),
                json!({ "event": "cells_changed", "table": "t", "origin": 1, "revision": 2 }),
                json!({ "event": "cells_changed", "table": "t", "origin": 1, "revision": 3 }),
                json!({ "id": 9, "ok": true }),
                json!({ "event": "resync", "revision": 5 }),
            ]
        );
        assert!(!outbox.lagged.load(Ordering::SeqCst));
    }
}
