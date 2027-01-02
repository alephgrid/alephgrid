//! The undo log: one list of steps for the whole workbook.
//!
//! Every change someone makes is one step, whatever it touched: records of a table, ordinary
//! cells, a table's sort and filters, its columns, comments that moved along. The step is
//! written to `_rf_steps` in the change's own transaction, so what can be undone is exactly
//! what was committed, also after a restart. Its number is the revision that made it.
//!
//! A step is made of parts. [`Part`]s say what changed outside the sheet engine; copies of
//! table rows are in `_rf_undo` (see `undo.rs`) and a deleted column's values in
//! `_rf_undo_<step>_c`. What changed in the sheet engine is kept as the engine's own diffs.
//! Undoing a step reverses all its parts in one new change (a new revision, in the history);
//! redoing does them again. The step stays the same one and remembers when it was flipped.
//!
//! Undoing is refused with a [`Conflict`], and nothing changes, when a part no longer is as
//! the step left it: later work is never lost and nothing is guessed.
//!
//! * Rows, cells, the sort, the filters, a formula, charts: they must hold what the step left.
//! * Cells of a sheet whose rows, columns or cells moved since (by a step still in force)
//!   have no safe address any more.
//! * Columns are followed: other columns may have been added, renamed or deleted since. Steps
//!   that name a column are rewritten when it is renamed or deleted (see [`Workbook::log_column`]).
//! * A formula that comes back must read the cells that it read before (`comesback.rs`).
//!
//! Undo without a step takes back the caller's own latest step, never someone else's; redo
//! puts back their own step that was undone last, when they changed nothing after it. Steps an agent made
//! for a person are that person's, and carry the agent and its run.
//!
//! A change that cannot be undone (a table made or deleted, one too large to keep) is a step
//! too, with the reason in `blocked`. When it is the caller's latest, undo without a step says that
//! reason and changes nothing: it never takes back an older step in its place. The older steps
//! can still be undone by naming them. The log keeps [`limits::UNDO_STEPS`] steps of people,
//! [`limits::UNDO_ROWS`] copied rows and [`limits::UNDO_CELLS`] sheet cells; the steps used longest ago expire first. An expired step
//! is simply gone: it never stands in the way of the others.
//!
//! Agents' steps have limits of their own ([`limits::UNDO_AGENT_STEPS`] and the ones beside it),
//! so nothing an agent does takes away what a person can undo. An agent's step past them loses
//! its copies and says [`EXPIRED`]; which cells it moved stays known, as older steps still ask.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{anyhow, bail, Result};
use duckdb::{params, Connection, OptionalExt};
use ironcalc::base::{cells_kept, names_kept, Along, NameGiven, StepCell, StepDiffs, StepSheet};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::comesback::{Flip, Found, Rewritten, StepText, TextOf};
use crate::comments::AnchorStep;
use crate::datatables::SheetDataTables;
use crate::sheetlabels::{Held, LabelMove};
use crate::limits;
use crate::model::{Conflict, FormulaLanguage, ViewSpec};
use crate::sheets::SheetChange;
use crate::sheettables::{self, HomeMove};
use crate::sql::{ident, lit};
use crate::storage::{self, ID};
use crate::undo::{self, UndoKind};
use crate::workbook::{Reader, Workbook};

/// Added in format 14. `flips` are the revisions that made, undid and redid the step, `last`
/// the latest of them, `done` whether it is in force. `sheets` is its [`Footprint`] when it
/// changed the sheet engine, `cells` the engine's diffs, `marks` what its cells held after the
/// last flip. No primary key: the engine checks one too eagerly within a transaction.
pub(crate) const V14_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS _rf_steps (
        step BIGINT NOT NULL, actor VARCHAR, agent VARCHAR, run VARCHAR, op VARCHAR NOT NULL, label VARCHAR NOT NULL,
        at_ms BIGINT NOT NULL, flips BIGINT[] NOT NULL, last BIGINT NOT NULL, done BOOLEAN NOT NULL, blocked VARCHAR,
        parts VARCHAR NOT NULL, sheets VARCHAR, cells BLOB, marks BLOB, rows_kept BIGINT NOT NULL, cells_kept BIGINT NOT NULL
    );";

/// Longest name a client may give a step.
pub const LABEL_BYTES: usize = 60;
/// What a deleted column is called in the log, so a later column of the same name is never
/// taken for it.
pub(crate) const GONE: &str = "_rf_gone_";

/// A step as people see it in the undo list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct StepInfo {
    #[ts(type = "number")]
    pub step: u64,
    /// What it did, to follow "Undo": `sort`, `paste`, `add column`.
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub actor: Option<String>,
    /// The agent that made it for its actor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run: Option<String>,
    #[ts(type = "number")]
    pub at_ms: u64,
    /// The latest revision that made, undid or redid it.
    #[ts(type = "number")]
    pub last: u64,
    /// In force; false once it was undone.
    pub done: bool,
    /// Why it cannot be undone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub blocked: Option<String>,
    /// The change as the history words it.
    pub summary: String,
}

/// The undo log, newest step first, and what the caller's Undo and Redo would take.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct StepList {
    pub undo: Option<StepInfo>,
    pub redo: Option<StepInfo>,
    pub steps: Vec<StepInfo>,
}

/// What undoing or redoing a step did.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct StepOutcome {
    #[ts(type = "number")]
    pub step: u64,
    pub label: String,
    /// `undo` or `redo`.
    pub kind: UndoKind,
    /// Tables whose rows, columns or view it changed.
    pub tables: Vec<String>,
    /// Of those, the ones whose sort, filters or hidden columns changed.
    pub views: Vec<String>,
    /// Columns were added, deleted, renamed or put in another order, or a formula changed.
    pub columns: bool,
    /// It changed ordinary cells, comments, charts or rules of sheets.
    pub sheets: bool,
    /// Sheets were added, removed, renamed or moved, or a table was renamed.
    pub tabs: bool,
    /// Table rows deleted, restored or changed.
    #[ts(type = "number")]
    pub rows: u64,
    /// The table whose rows were part of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub table: Option<String>,
    /// The agent that made the step, when one did: people are told whose step went.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent: Option<String>,
}

/// Which of the caller's steps an undo without a step may take (the older operations each
/// know one kind).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kinds {
    All,
    Rows,
    Sheets,
}

/// One thing a step changed outside the sheet engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "part", rename_all = "snake_case")]
pub(crate) enum Part {
    /// The contents of the whole workbook (see `versions.rs`).
    Contents {},
    /// Records of a table: the `_rf_undo` entry that takes the last flip back.
    Rows { table: String, revision: u64 },
    /// A table's sort, filters or hidden columns.
    View { table: String, before: ViewSpec, after: ViewSpec },
    /// The order a table's columns are shown in.
    Order { table: String, before: Vec<String>, after: Vec<String> },
    /// A column added (or deleted). `now` is what it is called since; `order` is how the
    /// columns were shown when this step last took it away.
    Column {
        table: String,
        name: String,
        now: String,
        added: bool,
        sql_type: Option<String>,
        formula: Option<(String, FormulaLanguage)>,
        #[serde(default)]
        order: Vec<String>,
    },
    Rename { table: String, from: String, to: String, now: String },
    Formula { table: String, column: String, before: String, after: String },
    /// A calculated column whose results became plain values. `mark` tells those values from
    /// any others.
    Values { table: String, column: String, sql_type: String, formula: String, language: FormulaLanguage, position: i64, mark: String },
    RenameTable { table: String, from: String, to: String },
    /// Tables whose first column moved with the cells.
    Homes { moves: Vec<HomeMove> },
    Comments { steps: Vec<AnchorStep> },
    /// The first sheet of a workbook that had none, while it is still blank.
    FirstSheet { name: String },
    /// A stored setting of a sheet (its charts, its rules) as it was and as it is.
    Setting { sheet: u32, what: String, key: String, before: Option<String>, after: Option<String> },
    /// Cells of a sheet (by its id) were inserted or deleted and others moved (`cellshift.rs`).
    Shift { sheet: u32, area: crate::CellArea, how: crate::CellShift },
    /// Labels that went along with their cells (`sheetlabels.rs`): what moved, in order, the
    /// labels that are different for it, and those it could have changed and did not.
    Labels { moves: Vec<LabelMove>, before: Vec<Held>, after: Vec<Held>, #[serde(default)] kept: Vec<Held> },
    /// Changes that wait to be sent to a connected Table's source (`drafts.rs`).
    Drafts { table: String, link: String, before: Vec<crate::drafts::DraftRow>, after: Vec<crate::drafts::DraftRow> },
    /// A whole Table that came or went (`tablekeep.rs`).
    Table(crate::tablekeep::TableKept),
    /// The label a column got with the values it keeps (`labelcarry.rs`).
    ColumnLabel { table: String, column: String, before: Option<(crate::Label, crate::Mask)>, after: Option<(crate::Label, crate::Mask)> },
    /// How a Table looks: formats, colour rules, totals, its style (`tablelook.rs`).
    Look { table: String, changes: Vec<crate::tablelook::LookChange> },
}

/// What a step did in the sheet engine, by stable sheet id.
///
/// Since 0.8.0 it also keeps what undo needs to bring everything back as it was. These fields are at the
/// end (`sheet_ids_used` in `workbook.rs` reads the first `tabs`), and left out when they say nothing.
/// An earlier version passes over them, and leaves them as they are when it undoes or redoes the step. So whoever reads
/// them looks whether they still hold.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Footprint {
    pub(crate) touched: BTreeSet<u32>,
    /// Sheets whose rows, columns or cells moved.
    pub(crate) moved: BTreeSet<u32>,
    /// Sheets added or removed.
    pub(crate) tabs: BTreeSet<u32>,
    pub(crate) settings: BTreeSet<u32>,
    /// It inserted, deleted or moved whole rows or columns.
    pub(crate) lines: bool,
    reordered: bool,
    pub(crate) formulas: bool,
    pub(crate) names: bool,
    /// Formulas over Tables whose text undo cannot tell from where the cells are (`comesback.rs`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) texts: Vec<StepText>,
    /// Those of the sheets in `tabs` that were hidden when undo or redo took them away, and the
    /// revision that did.
    #[serde(skip_serializing_if = "Option::is_none")]
    hidden: Option<(u64, BTreeSet<u32>)>,
    /// The first and the last of the revisions in a row that made, undid and redid the step in a version
    /// that keeps what follows here ([`Footprint::ours`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    known: Option<(u64, u64)>,
    /// The formulas over Tables that went at the last of them, by slot, with a mark of the cells that each
    /// one named (`comesback.rs`).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) waits: BTreeMap<u32, u64>,
    /// For each name that the step gave a sheet at the last of them, in its order: what said that name
    /// before (`sheetnames.rs`). Empty when nothing did.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) called: Vec<NameGiven>,
    /// What formulas and names lost with rows or columns, and what the fields above say without that.
    #[serde(skip_serializing_if = "Option::is_none")]
    follows: Option<Follows>,
    /// Sheets that it hid or showed; never stored (see [`Footprint::read_as`]).
    #[serde(skip)]
    shown: BTreeSet<u32>,
}

/// A step that put rows or columns in or deleted them keeps the formulas that lost something with these, and the
/// names that followed (the sheet engine has them among the cells of the step). That is nothing that it changed
/// itself, and stands in nobody's way.
///
/// An earlier version does not know that. It writes these formulas and names as well, and looks at nothing before.
/// So the fields that it goes by say more: `moved` has the sheets with such formulas, and then it refuses when
/// somebody changed one of them since. What they say without that is here, and [`Footprint::read_as`] takes it back.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Follows {
    moved: BTreeSet<u32>,
    formulas: bool,
    names: bool,
    /// Sheets with formulas that come back the next time.
    sheets: BTreeSet<u32>,
    /// A mark of what each of their cells says until then.
    left: Vec<u64>,
}

impl Footprint {
    /// What an earlier version has to know as well is taken out again.
    fn own(&mut self) {
        if let Some(follows) = &self.follows {
            (self.moved, self.formulas, self.names) = (follows.moved.clone(), follows.formulas, follows.names);
        }
    }

    /// The step keeps formulas and names in `diffs`. `left`: the cells that get theirs back the next time, with a
    /// mark of what they say now.
    fn keep(&mut self, diffs: &[StepDiffs], left: Vec<(Option<StepCell>, u64)>) {
        self.own();
        self.follows = None;
        let (mut kept, mut followed) = (BTreeSet::new(), false);
        for foot in diffs.iter().map(StepDiffs::footprint) {
            kept.extend(foot.kept);
            followed |= foot.followed;
        }
        if kept.is_empty() && !followed {
            return;
        }
        let sheets = left.iter().filter_map(|(cell, _)| cell.map(|c| c.sheet)).collect();
        let left = left.into_iter().map(|(_, mark)| mark).collect();
        self.follows = Some(Follows { moved: self.moved.clone(), formulas: self.formulas, names: self.names, sheets, left });
        self.formulas |= !kept.is_empty();
        self.moved.extend(kept);
        self.names |= followed;
    }

    /// Whether the step, or undo or redo of it, may have written formulas or names.
    pub(crate) fn writes(&self) -> bool {
        self.formulas || self.names || self.follows.is_some()
    }

    /// The same for names alone.
    pub(crate) fn writes_names(&self) -> bool {
        self.names || self.follows.is_some()
    }

    /// The footprint of a step that did `op`. Hiding and showing a sheet changes nothing in it: only
    /// hiding or showing it again stands in the way. The log says `touched` and `settings` for it, as
    /// it always did; other programs and `mend.rs` go by that.
    fn read_as(mut self, op: &str) -> Footprint {
        self.own();
        if matches!(op, "sheet_hide" | "sheet_unhide") {
            self.shown = std::mem::take(&mut self.settings);
            self.touched.clear();
        }
        self
    }

    fn moves(&self) -> bool {
        !self.moved.is_empty() || !self.tabs.is_empty() || self.reordered
    }

    /// Whether `revision`, which made, undid or redid the step, was of a version that keeps what undo needs.
    /// An earlier one keeps nothing, and did some things in another way.
    pub(crate) fn ours(&self, revision: u64) -> bool {
        self.known.is_some_and(|(first, last)| (first..=last).contains(&revision))
    }

    /// `revision` is of this version, and made the step or turned it after `last`. For `given` see
    /// [`Footprint::called`].
    pub(crate) fn turned(&mut self, last: Option<u64>, revision: u64, given: Vec<NameGiven>) {
        let first = self.known.filter(|known| Some(known.1) == last).map_or(revision, |known| known.0);
        self.known = Some((first, revision));
        self.waits.clear();
        self.called = if given.iter().all(NameGiven::is_empty) { Vec::new() } else { given };
    }

    /// About the bytes that all this takes in the log.
    pub(crate) fn size(&self) -> usize {
        let called = |n: &NameGiven| n.names.len() * 96 + n.formulas.iter().map(|f| 72 + f.cells.len() * 24).sum::<usize>();
        let left = self.follows.as_ref().map_or(0, |f| f.left.len() * 24);
        left + self.texts.iter().map(StepText::size).sum::<usize>() + self.waits.len() * 32 + self.called.iter().map(called).sum::<usize>()
    }

    /// Keep none of it: the step cannot be undone.
    pub(crate) fn forget(&mut self) {
        self.texts.clear();
        self.waits.clear();
        self.called.clear();
    }

    fn add(&mut self, change: &SheetChange) {
        let f = change.diffs.footprint();
        if f.tabs.is_empty() && !f.reordered {
            // Adding, deleting or moving a tab shifts the others' places, not their cells.
            self.moved.extend(&change.moved);
        }
        self.moved.extend(&f.lines);
        self.lines |= !f.lines.is_empty();
        self.touched.extend(&f.touched);
        self.tabs.extend(&f.tabs);
        self.settings.extend(&f.settings);
        self.reordered |= f.reordered;
        self.formulas |= f.formulas;
        self.names |= f.names;
    }

    /// Why reversing `self` is not safe after `other` took effect (or was taken back).
    fn stopped_by(&self, other: &Footprint) -> Option<&'static str> {
        let meet = |a: &BTreeSet<u32>, b: &BTreeSet<u32>| !a.is_disjoint(b);
        if meet(&other.tabs, &self.touched) || meet(&other.tabs, &self.tabs) || meet(&other.tabs, &self.shown) {
            Some("a sheet it changed was added or removed since")
        } else if meet(&other.moved, &self.touched) {
            Some("rows, columns or cells of the sheet were moved since")
        } else if self.follows.as_ref().is_some_and(|f| meet(&other.tabs, &f.sheets)) {
            Some("a sheet with formulas that it changed was added or removed since")
        } else if self.follows.as_ref().is_some_and(|f| meet(&other.moved, &f.sheets)) {
            Some("rows, columns or cells were moved since on a sheet with formulas that it changed")
        } else if (self.formulas || self.names) && !other.moved.is_empty() {
            Some("cells that its formulas may read were moved since")
        } else if (self.lines && meet(&other.touched, &self.moved)) || meet(&other.touched, &self.tabs) {
            Some("cells of the sheet were changed since")
        } else if !self.moved.is_empty() && !self.lines && other.formulas {
            Some("formulas that may read the cells it moved were written since")
        } else if meet(&self.settings, &other.settings) || meet(&self.shown, &other.shown) {
            Some("the same sheet's layout or settings were changed since")
        } else if self.names && other.names {
            Some("named ranges were changed since")
        } else {
            None
        }
    }
}

const ALL_SHEETS: &str = "it made or removed all sheets at once";
pub(crate) const TOO_MUCH: &str = "it changed too many cells to keep";

/// What the change in progress did, collected until its transaction ends.
#[derive(Default)]
pub(crate) struct StepDraft {
    parts: Vec<Part>,
    sheets: Vec<StepDiffs>,
    foot: Option<Footprint>,
    label: Option<&'static str>,
    blocked: Option<String>,
    /// The sheet model was replaced as a whole: earlier sheet steps have nothing to act on.
    replaced: bool,
    /// It made the first sheet of the workbook ([`Part::FirstSheet`]).
    first_sheet: bool,
    rows: u64,
    /// The texts that formulas over Tables got because cells they read moved or went.
    pub(crate) texts: BTreeMap<TextOf, Rewritten>,
    /// Those that the step being undone or redone keeps.
    pub(crate) kept: Vec<StepText>,
    /// The calculated columns that got the text it keeps: they say already what they say when its cells are back.
    pub(crate) put: BTreeSet<TextOf>,
    /// The step being undone or redone took cells out and made room for others (`comesback::mixes`).
    pub(crate) mixed: bool,
    /// The formulas over Tables that were on a sheet before the change and are not now.
    pub(crate) went: BTreeSet<u32>,
    /// What comes back with the step being undone or redone.
    pub(crate) found: Found,
    /// For each name that a sheet got, what said it before.
    given: Vec<NameGiven>,
    /// The step being undone or redone: what is done now is that, not a step of its own.
    flipping: Option<u64>,
    /// Cells of the step being undone or redone move after its other parts: until then, what
    /// is beside a table is not where it will be, and the sheet change checks it.
    cells_follow: bool,
    /// The step being undone or redone has cells.
    has_cells: bool,
    /// A block of cells is moving: the locks were checked, and go along.
    shifting: bool,
    /// The agent whose proposal is being applied (see `Workbook::txn_writer`).
    agent: Option<String>,
    /// It was written to a connected Table's source: a plain undo would change the copy only.
    sent: bool,
}

/// Marks the actor of a step that was written to a source. A plain undo refuses it ([`SENT_WHY`]):
/// it is taken back at the source, by reverting its changeset.
const SENT: &str = "sent:";
const SENT_WHY: &str = "it was written to the table's source; revert it in Review instead";

/// Reasons of steps that are no change by their actor: working out formulas again, and a refresh
/// that a schedule started. Undo passes over these, and only these.
pub(crate) const CALCULATED: &str = "calculating changes no input";
pub(crate) const REFRESHED_ON_SCHEDULE: &str = "its schedule read the table's rows from their source again";

/// A stored step.
struct Step {
    info: StepInfo,
    op: String,
    /// As it is stored (see [`Footprint::read_as`]).
    foot: Option<Footprint>,
    parts: Vec<Part>,
}

/// A step that changed sheets, as the others look at it.
pub(crate) struct SheetStep {
    pub(crate) step: u64,
    pub(crate) label: String,
    pub(crate) foot: Footprint,
    pub(crate) done: bool,
    /// It cannot be undone.
    pub(crate) blocked: bool,
    /// The revisions that made it, undid it, redid it, and so on.
    pub(crate) flips: Vec<u64>,
}

impl SheetStep {
    /// Whether it was in force at `revision`.
    pub(crate) fn done_at(&self, revision: u64) -> bool {
        self.flips.iter().filter(|f| **f <= revision).count() % 2 == 1
    }

    /// Whether it took effect, or was taken back, since `revision`. One that was done and undone again
    /// is as if it had not been.
    pub(crate) fn turned_since(&self, revision: u64) -> bool {
        self.done != self.done_at(revision)
    }

    /// The revisions after `revision` that made, undid or redid it.
    pub(crate) fn turns_after(&self, revision: u64) -> impl Iterator<Item = u64> + '_ {
        self.flips.iter().copied().filter(move |f| *f > revision)
    }

    /// Whether an earlier version made, undid or redid it after `revision`.
    pub(crate) fn turned_by_earlier(&self, revision: u64) -> bool {
        self.turns_after(revision).any(|turn| !self.foot.ours(turn))
    }
}

/// The steps that changed sheets and were made, undone or redone after `revision`, by when that was last.
pub(crate) fn sheet_steps(conn: &Connection, revision: u64) -> Result<Vec<SheetStep>> {
    let mut stmt = conn.prepare("SELECT step, label, op, sheets, done, blocked IS NOT NULL, CAST(to_json(flips) AS VARCHAR) FROM _rf_steps WHERE last > ? AND sheets IS NOT NULL ORDER BY last")?;
    let rows = stmt
        .query_map([revision as i64], |r| {
            let step = SheetStep { step: r.get::<_, i64>(0)? as u64, label: r.get(1)?, foot: Footprint::default(), done: r.get(4)?, blocked: r.get(5)?, flips: Vec::new() };
            Ok((step, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(6)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(step, op, sheets, flips)| {
            let foot: Footprint = serde_json::from_str(&sheets)?;
            Ok(SheetStep { foot: foot.read_as(&op), flips: serde_json::from_str(&flips)?, ..step })
        })
        .collect()
}

/// Whether a change after `revision` may have brought or taken formulas, and keeps nothing to tell which.
pub(crate) fn unknown_since(conn: &Connection, revision: u64) -> Result<bool> {
    let sql = format!(
        "SELECT count(*) FROM _rf_steps WHERE last > ? AND parts = '[]' AND cells IS NULL AND coalesce(blocked NOT IN ({}, {}), false)",
        lit(CALCULATED),
        lit(REFRESHED_ON_SCHEDULE)
    );
    Ok(conn.query_row(&sql, [revision as i64], |r| r.get::<_, i64>(0))? > 0)
}

const INFO: &str = "s.step, s.label, s.actor, s.agent, s.run, s.at_ms, s.last, s.done, s.blocked,
    coalesce((SELECT h.summary FROM _rf_history h WHERE h.revision = s.step), '')";

fn info_of(r: &duckdb::Row) -> duckdb::Result<StepInfo> {
    Ok(StepInfo {
        step: r.get::<_, i64>(0)? as u64,
        label: r.get(1)?,
        actor: r.get::<_, Option<String>>(2)?.map(|a| a.strip_prefix(SENT).map(str::to_string).unwrap_or(a)),
        agent: r.get(3)?,
        run: r.get(4)?,
        at_ms: r.get::<_, i64>(5)? as u64,
        last: r.get::<_, i64>(6)? as u64,
        done: r.get(7)?,
        blocked: r.get(8)?,
        summary: r.get(9)?,
    })
}

/// The step an undo (or redo) by `actor` takes. An undo's may be `blocked`: it is then refused with
/// that reason ([`Workbook::flip_next`]), as an older step in its place would be a surprise.
fn next(conn: &Connection, actor: Option<&str>, redo: bool, kinds: Kinds) -> Result<Option<StepInfo>> {
    let kinds = match kinds {
        Kinds::All => "true",
        // A step that kept no parts may have changed rows.
        Kinds::Rows => "(contains(s.parts, '\"part\":\"rows\"') OR (s.blocked IS NOT NULL AND s.parts = '[]'))",
        Kinds::Sheets => "s.sheets IS NOT NULL",
    };
    // Redo ends with the next thing its owner does.
    let still = if redo {
        "NOT s.done AND s.blocked IS NULL AND NOT EXISTS (SELECT 1 FROM _rf_steps o WHERE o.actor IS NOT DISTINCT FROM s.actor AND o.step > s.last)".to_string()
    } else {
        format!("s.done AND coalesce(s.blocked NOT IN ({}, {}), true)", lit(CALCULATED), lit(REFRESHED_ON_SCHEDULE))
    };
    let sent = actor.filter(|_| !redo).map(|a| format!("{SENT}{a}"));
    let sql = format!("SELECT {INFO}, s.actor IS NOT DISTINCT FROM ? FROM _rf_steps s WHERE (s.actor IS NOT DISTINCT FROM ? OR s.actor = ?) AND {still} AND {kinds} ORDER BY s.last DESC LIMIT 1");
    let found = conn.query_row(&sql, params![actor, actor, sent], |r| Ok((info_of(r)?, r.get::<_, bool>(10)?))).optional()?;
    Ok(found.map(|(mut info, own)| {
        if !own {
            info.blocked.get_or_insert_with(|| SENT_WHY.to_string());
        }
        info
    }))
}

/// Refuse when a step that took effect, or was taken back, since this one's last flip stands in the
/// way in the sheet engine.
fn expect_clear(info: &StepInfo, foot: &Footprint, since: &[SheetStep], what: &str) -> Result<()> {
    for other in since.iter().filter(|o| o.step != info.step && o.turned_since(info.last)) {
        if let Some(why) = foot.stopped_by(&other.foot) {
            bail!(Conflict::moved(format!("{what}: {why} (“{}”); nothing was changed", other.label)));
        }
    }
    Ok(())
}

fn blocked_error(label: &str, why: &str) -> anyhow::Error {
    anyhow!("“{label}” cannot be undone: {why}")
}

fn list(conn: &Connection, actor: Option<&str>, limit: usize) -> Result<StepList> {
    let mut stmt = conn.prepare(&format!("SELECT {INFO} FROM _rf_steps s ORDER BY s.last DESC LIMIT ?"))?;
    let steps = stmt.query_map([limit as i64], info_of)?.collect::<Result<_, _>>()?;
    Ok(StepList { undo: next(conn, actor, false, Kinds::All)?, redo: next(conn, actor, true, Kinds::All)?, steps })
}

fn load(conn: &Connection, step: u64) -> Result<Option<Step>> {
    let found = conn
        .query_row(&format!("SELECT {INFO}, s.sheets, s.parts, s.op FROM _rf_steps s WHERE s.step = ?"), [step as i64], |r| {
            Ok((info_of(r)?, r.get::<_, Option<String>>(10)?, r.get::<_, String>(11)?, r.get::<_, String>(12)?))
        })
        .optional()?;
    let Some((info, foot, parts, op)) = found else { return Ok(None) };
    Ok(Some(Step { info, op, foot: foot.map(|f| serde_json::from_str(&f)).transpose()?, parts: serde_json::from_str(&parts)? }))
}

fn revisions(flips: &[u64]) -> String {
    format!("[{}]::BIGINT[]", flips.iter().map(u64::to_string).collect::<Vec<_>>().join(", "))
}

/// Several byte strings in one, each after its length.
fn pack(chunks: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for c in chunks {
        out.extend((c.len() as u64).to_le_bytes());
        out.extend(c);
    }
    out
}

/// What is stored behind the cells of a step that an earlier version would undo in a wrong way: it cannot undo this.
/// [`unpack`] leaves it out.
pub(crate) fn not_for_earlier_versions() -> Vec<u8> {
    pack(&[StepDiffs::not_for_earlier_versions().to_bytes()])
}

pub(crate) fn unpack(mut bytes: &[u8]) -> Result<Vec<StepDiffs>> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let (len, rest) = bytes.split_first_chunk::<8>().ok_or_else(|| anyhow!("a stored step is damaged"))?;
        let (chunk, rest) = rest.split_at_checked(u64::from_le_bytes(*len) as usize).ok_or_else(|| anyhow!("a stored step is damaged"))?;
        let diffs = StepDiffs::from_bytes(chunk).map_err(|e| anyhow!(e))?;
        if !diffs.is_not_for_earlier_versions() {
            out.push(diffs);
        }
        bytes = rest;
    }
    Ok(out)
}

/// The cells a step wrote, whose marks are kept. None for steps that moved whole lines (any
/// change to the sheet stops those), nor on sheets it added or removed.
fn marked(diffs: &[StepDiffs], foot: &Footprint) -> Vec<(StepCell, bool)> {
    if foot.lines {
        return Vec::new();
    }
    let mut out: BTreeMap<StepCell, bool> = BTreeMap::new();
    for (cell, content) in diffs.iter().flat_map(StepDiffs::cells) {
        if !foot.tabs.contains(&cell.sheet) {
            *out.entry(cell).or_default() |= content;
        }
    }
    out.into_iter().collect()
}

/// How many formulas a step keeps with rows and columns.
fn formulas_kept(diffs: &[StepDiffs]) -> usize {
    diffs.iter().flat_map(StepDiffs::kept).map(|unit| unit.cells.len()).sum()
}

/// What came of undoing or redoing the cells of a step.
struct Flipped {
    /// The marks of its cells after it.
    marks: Vec<u8>,
    /// For each name that it gave a sheet: what said that name before.
    given: Vec<NameGiven>,
    /// What the step did, when that has to be kept anew.
    diffs: Option<Vec<StepDiffs>>,
}

fn mark_bytes(marks: &[u64]) -> Vec<u8> {
    marks.iter().flat_map(|m| m.to_le_bytes()).collect()
}

/// What a step is called when neither the change nor the client names it.
fn label_of(op: &str) -> String {
    match op {
        "edit" | "sheet_set" | "calculated_column" | "area_write" | "sheets" => "edit",
        "table_fill" | "sheet_fill" | "sheet_drag_fill" => "fill",
        "sheet_paste" | "sheet_paste_cells" => "paste",
        "sheet_move" => "cut and paste",
        "sheet_shift_cells" => "insert or delete cells",
        "sheet_style" | "sheet_format_cells" => "format",
        "sheet_clear_format" => "clear format",
        "sheet_merge" => "merge cells",
        "sheet_freeze" => "freeze",
        "sheet_set_hidden" => "hide or show",
        "sheet_replace" | "sheet_replace_all" | "replace_apply" => "replace",
        "sheet_create" => "add sheet",
        "sheet_reorder" => "move sheet",
        "sheet_color" => "tab colour",
        "sheet_define_name" | "sheet_update_name" | "sheet_delete_name" => "named range",
        "set_sheet_charts" => "chart change",
        "sheet_pivot_create" | "pivot_create" => "add pivot table",
        "sheet_pivot_set" | "sheet_pivot_move" | "pivot_set" => "pivot table change",
        "sheet_pivot_delete" | "pivot_delete" => "delete pivot table",
        "move_chart" => "move of a chart",
        "sheet_place_summary" => "summary",
        "set_sheet_rules" | "sheet_rules" => "rule change",
        "sheet_locks" => "lock change",
        "sheet_outline" => "group change",
        "sheet_page_setup" => "page setup",
        "sheet_shows" | "sheet_shows_set" | "sheet_headings" => "view change",
        "sheet_cell_style" | "sheet_cell_style_save" | "sheet_cell_style_delete" => "cell style",
        "sheet_notes" | "sheet_note_set" => "note",
        "sheet_link_set" => "link",
        "set_calculation" => "calculation options",
        "calculate" | "calculate_sheets" => "calculation",
        "book_links_break" | "break_book_links" => "break links",
        "sheet_checkboxes" => "checkboxes",
        "sheet_shapes" | "sheet_shapes_edit" => "shape",
        "sheet_images" | "sheet_image_add" | "sheet_image_set" => "picture",
        "sheet_slicers" | "sheet_slicer_set" => "slicer",
        "sheet_sparklines" | "sheet_sparklines_set" => "sparkline",
        "sheet_data_tables" | "sheet_data_table_set" | "sheet_data_table_delete" | "sheet_data_tables_recalculate" => "data table",
        "sheet_scenarios" | "sheet_scenario_set" | "sheet_scenario_delete" => "scenario change",
        "sheet_scenario_show" => "scenario",
        "scenario_report" | "sheet_scenario_report" => "scenario report",
        "forecast_sheet" | "sheet_forecast" => "forecast sheet",
        "sheet_subtotals" => "subtotals",
        "sheet_subtotals_remove" => "removal of subtotals",
        "sheet_consolidate" => "consolidated range",
        "sheet_advanced_filter" => "advanced filter",
        "remove_repeats" => "removal of repeated rows",
        "split_column" => "split",
        "add_formula_column" => "add calculated column",
        "update_formula" => "formula change",
        "formula_to_values" | "convert_to_values" => "convert to values",
        "drop_column" => "delete column",
        "drop_table" => "delete table",
        "table_columns_order" => "move column",
        "sql_change" => "SQL change",
        "apply_changeset" => "approved change",
        "agent_change" => "agent change",
        "insert_rows" => "insert rows",
        "refresh_source" | "refresh_materialized" => "refresh",
        "sheet_rename" => "rename sheet",
        "sheet_delete" => "delete sheet",
        "sheet_duplicate" => "copy sheet",
        "sheet_hide" => "hide sheet",
        "sheet_unhide" => "show sheet",
        other => return other.strip_prefix("sheet_").unwrap_or(other).replace('_', " "),
    }
    .to_string()
}

/// Format 13 to 14: the table changes that could be undone still can.
pub(crate) fn migrate(conn: &Connection) -> Result<()> {
    conn.execute_batch(V14_SCHEMA)?;
    conn.execute_batch(
        "INSERT INTO _rf_steps
         SELECT CASE WHEN u.kind = 'undo' THEN u.undoes ELSE u.revision END, u.actor, NULL, NULL,
                coalesce(h.op, 'edit'), 'table change', coalesce(h.at_ms, 0),
                CASE WHEN u.kind = 'undo' THEN [u.undoes, u.revision] ELSE [u.revision] END, u.revision, u.kind <> 'undo', NULL,
                CAST(json_array(json_object('part', 'rows', 'table', u.table_name, 'revision', u.revision)) AS VARCHAR), NULL, NULL, NULL, 0, 0
         FROM _rf_undo u LEFT JOIN _rf_history h ON h.revision = u.revision
         WHERE u.undone_by IS NULL;
         DELETE FROM _rf_meta WHERE key = 'replace_undo';",
    )?;
    Ok(())
}

/// Why an agent's step whose copies were dropped cannot be undone.
pub(crate) const EXPIRED: &str = "newer changes by agents took its place in the undo log";
/// The steps agents made, directly or with a person's approval.
const BY_AGENT: &str = "(op = 'agent_change' OR coalesce(starts_with(agent, 'agent:'), false))";
/// The steps that still keep something to undo them with.
const HOLDS: &str = "(cells IS NOT NULL OR parts <> '[]')";

/// Drop the steps the log has no room for, and the row copies no step refers to any more. What
/// is dropped as a whole is always the oldest end of the log: a step that stays can count on
/// finding every later one.
fn prune(conn: &Connection) -> Result<()> {
    let sql = format!(
        "DELETE FROM _rf_steps WHERE last <= (
            SELECT max(last) FROM (
                SELECT last, row_number() OVER w AS n, sum(rows_kept) OVER w AS r, sum(cells_kept) OVER w AS c
                FROM _rf_steps WHERE NOT {BY_AGENT} WINDOW w AS (ORDER BY last DESC, step DESC ROWS UNBOUNDED PRECEDING))
            WHERE n > {} OR (n > 1 AND (r > {} OR c > {})));
         UPDATE _rf_steps SET blocked = {expired}, parts = '[]', cells = NULL, marks = NULL, rows_kept = 0, cells_kept = 0 WHERE step IN (
            SELECT step FROM (
                SELECT step, row_number() OVER w AS n, sum(rows_kept) OVER w AS r, sum(cells_kept) OVER w AS c
                FROM _rf_steps WHERE {BY_AGENT} AND {HOLDS} WINDOW w AS (ORDER BY last DESC, step DESC ROWS UNBOUNDED PRECEDING))
            WHERE n > {} OR (n > 1 AND (r > {} OR c > {})));
         DELETE FROM _rf_steps WHERE blocked = {expired} AND last < (SELECT coalesce(min(last), 9223372036854775807) FROM _rf_steps WHERE {HOLDS});
         DELETE FROM _rf_undo WHERE revision NOT IN (SELECT unnest(flips) FROM _rf_steps WHERE blocked IS DISTINCT FROM {expired});",
        limits::UNDO_STEPS,
        limits::UNDO_ROWS,
        limits::UNDO_CELLS,
        limits::UNDO_AGENT_STEPS,
        limits::UNDO_AGENT_ROWS,
        limits::UNDO_AGENT_CELLS,
        expired = lit(EXPIRED),
    );
    // One at a time, so that each is kept. None of them holds a semicolon of its own.
    for statement in sql.split_terminator(';') {
        storage::run(conn, statement, [])?;
    }
    undo::drop_unused(conn)
}

/// Steps that changed a table which is now deleted cannot be undone any more.
pub(crate) fn forget_table(conn: &Connection, table: &str) -> Result<()> {
    let reason = format!("its table {table:?} was deleted");
    for (step, parts) in all_parts(conn)? {
        if parts.iter().any(|p| p.is_of(table)) {
            conn.execute("UPDATE _rf_steps SET blocked = coalesce(blocked, ?) WHERE step = ?", params![reason, step as i64])?;
        }
    }
    Ok(())
}

/// Steps follow a table to its new name (`flipping`: not the step being undone).
pub(crate) fn rename_table(conn: &Connection, from: &str, to: &str, flipping: Option<u64>) -> Result<()> {
    rewrite(conn, flipping, |part| part.table_renamed(from, to))
}

/// The steps of a Table that goes away wait under another name, blocked because of `why`; once
/// it is back (`None`) they are as they were. `step`: the one that takes it away or brings it.
pub(crate) fn table_waits(conn: &Connection, from: &str, to: &str, step: u64, why: Option<&str>) -> Result<()> {
    const WAITS: &str = " is ordinary cells since change ";
    let own: Vec<u64> = all_parts(conn)?.into_iter().filter(|(s, parts)| *s != step && parts.iter().any(|p| p.is_of(from))).map(|(s, _)| s).collect();
    rename_table(conn, from, to, Some(step))?;
    for s in own {
        match why {
            Some(why) => conn.execute("UPDATE _rf_steps SET blocked = coalesce(blocked, ?) WHERE step = ?", params![why, s as i64])?,
            None => conn.execute(&format!("UPDATE _rf_steps SET blocked = NULL WHERE step = ? AND ends_with(blocked, '{WAITS}{step}')"), params![s as i64])?,
        };
    }
    Ok(())
}

/// Steps that typed what was sent to a source since cannot be undone here.
pub(crate) fn block_drafts(conn: &Connection, table: &str, reason: &str) -> Result<()> {
    for (step, parts) in all_parts(conn)? {
        if parts.iter().any(|p| matches!(p, Part::Drafts { table: t, .. } if t == table)) {
            conn.execute("UPDATE _rf_steps SET blocked = coalesce(blocked, ?) WHERE step = ?", params![reason, step as i64])?;
        }
    }
    Ok(())
}

pub(crate) fn all_parts(conn: &Connection) -> Result<Vec<(u64, Vec<Part>)>> {
    let mut stmt = conn.prepare("SELECT step, parts FROM _rf_steps WHERE parts <> '[]'")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
    rows.into_iter().map(|(step, parts)| Ok((step, serde_json::from_str(&parts)?))).collect()
}

fn rewrite(conn: &Connection, except: Option<u64>, change: impl Fn(&mut Part)) -> Result<()> {
    for (step, mut parts) in all_parts(conn)? {
        if Some(step) == except {
            continue;
        }
        let before = serde_json::to_string(&parts)?;
        parts.iter_mut().for_each(&change);
        let after = serde_json::to_string(&parts)?;
        if before != after {
            conn.execute("UPDATE _rf_steps SET parts = ? WHERE step = ?", params![after, step as i64])?;
        }
    }
    Ok(())
}

impl Part {
    fn table(&self) -> Option<&str> {
        match self {
            Part::Rows { table, .. }
            | Part::View { table, .. }
            | Part::Order { table, .. }
            | Part::Column { table, .. }
            | Part::Rename { table, .. }
            | Part::Formula { table, .. }
            | Part::Values { table, .. }
            | Part::Drafts { table, .. }
            | Part::Look { table, .. }
            | Part::ColumnLabel { table, .. }
            | Part::RenameTable { table, .. } => Some(table),
            // It may be away; `flip_table` looks.
            Part::Table(_) | Part::Contents {} | Part::Homes { .. } | Part::Comments { .. } | Part::Setting { .. } | Part::FirstSheet { .. } | Part::Shift { .. } | Part::Labels { .. } => None,
        }
    }

    fn is_of(&self, name: &str) -> bool {
        match self {
            Part::Homes { moves } => moves.iter().any(|m| m.table == name),
            Part::Table(kept) => !kept.away && kept.table == name,
            other => other.table() == Some(name),
        }
    }

    fn table_renamed(&mut self, from: &str, to: &str) {
        let follow = |t: &mut String| {
            if t == from {
                *t = to.to_string();
            }
        };
        let formula = |f: &mut String| {
            if let Ok(Some(new)) = crate::table_formula::rename_table(f, from, to) {
                *f = new;
            }
        };
        match self {
            Part::View { table, before, after } => {
                follow(table);
                follow(&mut before.table);
                follow(&mut after.table);
            }
            Part::Column { table, formula: text, .. } => {
                follow(table);
                if let Some((f, FormulaLanguage::Sheet)) = text {
                    formula(f);
                }
            }
            Part::Formula { table, before, after, .. } => {
                follow(table);
                formula(before);
                formula(after);
            }
            Part::Values { table, formula: text, language, .. } => {
                follow(table);
                if *language == FormulaLanguage::Sheet {
                    formula(text);
                }
            }
            Part::Homes { moves } => moves.iter_mut().for_each(|m| follow(&mut m.table)),
            Part::Table(kept) if kept.away => {}
            Part::Table(crate::tablekeep::TableKept { table, .. }) | Part::ColumnLabel { table, .. } => follow(table),
            Part::Rows { table, .. } | Part::Order { table, .. } | Part::Rename { table, .. } | Part::RenameTable { table, .. } | Part::Drafts { table, .. } => follow(table),
            Part::Look { table, changes } => {
                follow(table);
                changes.iter_mut().for_each(|c| c.table_renamed(from, to));
            }
            Part::Setting { key, before, after, .. } => crate::slicers::setting_follows(key, [before, after], |s| crate::slicers::table_renamed(s, from, to)),
            Part::Contents {} | Part::Comments { .. } | Part::FirstSheet { .. } | Part::Shift { .. } | Part::Labels { .. } => {}
        }
    }

    fn column_renamed(&mut self, conn: &Connection, table_name: &str, from: &str, to: &str) {
        let follow = |c: &mut String| {
            if c == from {
                *c = to.to_string();
            }
        };
        let whole = |f: &mut String| {
            if let Ok(Some(new)) = crate::table_formula::rename_table_column(f, table_name, from, to) {
                *f = new;
            }
        };
        let own = |f: &mut String, language: Option<FormulaLanguage>| {
            if language != Some(FormulaLanguage::Sql) {
                if let Ok(Some(new)) = crate::table_formula::rename_column(f, from, to) {
                    *f = new;
                }
            }
            if language == Some(FormulaLanguage::Sql) {
                if let Ok(Some(new)) = crate::formula::rename_reference(conn, f, from, to) {
                    *f = new;
                }
            }
            whole(f);
        };
        match self {
            Part::View { table, before, after } if table == table_name => {
                before.rename_column(from, to);
                after.rename_column(from, to);
            }
            Part::Order { table, before, after } if table == table_name => before.iter_mut().chain(after).for_each(follow),
            Part::Column { table, now, formula, order, .. } => {
                let here = table == table_name;
                if here {
                    follow(now);
                    order.iter_mut().for_each(follow);
                }
                match formula {
                    Some((f, language)) if here => own(f, Some(*language)),
                    Some((f, FormulaLanguage::Sheet)) => whole(f),
                    _ => {}
                }
            }
            Part::Values { table, column, formula, language, .. } => {
                if table == table_name {
                    follow(column);
                    own(formula, Some(*language));
                } else if *language == FormulaLanguage::Sheet {
                    whole(formula);
                }
            }
            Part::Rename { table, now, .. } if table == table_name => follow(now),
            Part::ColumnLabel { table, column, .. } if table == table_name => follow(column),
            Part::Look { table, changes } => changes.iter_mut().for_each(|c| c.column_renamed(table == table_name, table_name, from, to)),
            Part::Setting { key, before, after, .. } => crate::slicers::setting_follows(key, [before, after], |s| crate::slicers::column_renamed(s, table_name, from, to)),
            Part::Drafts { table, before, after, .. } if table == table_name => before.iter_mut().chain(after).for_each(|d| follow(&mut d.col)),
            Part::Formula { table, column, before, after } => {
                if table == table_name {
                    follow(column);
                    // The language is the column's; a text of the other one does not parse as it.
                    let language = conn
                        .query_row("SELECT language FROM _rf_columns WHERE table_name = ? AND name IN (?, ?)", params![&*table, &*column, from], |r| r.get::<_, String>(0))
                        .ok()
                        .map(|l| if l == "sheet" { FormulaLanguage::Sheet } else { FormulaLanguage::Sql });
                    own(before, language);
                    own(after, language);
                } else {
                    whole(before);
                    whole(after);
                }
            }
            _ => {}
        }
    }
}

impl Workbook {
    /// Add a part to the step of the change in progress.
    pub(crate) fn note_part(&mut self, part: Part) {
        if self.step.flipping.is_none() {
            self.step.parts.push(part);
        }
    }

    /// Note what became of the labels, as one part of the step: all it did since it began.
    pub(crate) fn note_labels(&mut self, moves: Vec<LabelMove>, gone: Vec<Held>, came: Vec<Held>, same: Vec<Held>) {
        if self.step.flipping.is_some() || moves.is_empty() && gone.is_empty() && came.is_empty() {
            return;
        }
        let Some(Part::Labels { moves: all, before, after, kept }) = self.step.parts.iter_mut().find(|p| matches!(p, Part::Labels { .. })) else {
            self.step.parts.push(Part::Labels { moves, before: gone, after: came, kept: same });
            return;
        };
        all.extend(moves);
        same.into_iter().for_each(|h| if !kept.contains(&h) { kept.push(h) });
        for (went, h) in gone.into_iter().map(|h| (true, h)).chain(came.into_iter().map(|h| (false, h))) {
            // One it made and took away again is no difference, and the other way round.
            let (add, cancel) = if went { (&mut *before, &mut *after) } else { (&mut *after, &mut *before) };
            match cancel.iter().position(|x| *x == h) {
                Some(i) => { cancel.remove(i); }
                None => add.push(h),
            }
        }
    }

    /// Note labels that were added beside a move of cells.
    pub(crate) fn note_new_labels(&mut self, old: &[Held], new: &[Held]) {
        self.note_labels(Vec::new(), Vec::new(), new.iter().filter(|h| !old.contains(h)).cloned().collect(), Vec::new());
    }

    /// The change in progress made this Table, and is done with it. How it looks is part of it.
    pub(crate) fn note_new_table(&mut self, table: &str) -> Result<()> {
        self.step.parts.retain(|p| p.table() != Some(table));
        let kept = crate::tablekeep::TableKept::made(self, table)?;
        self.note_part(Part::Table(kept));
        Ok(())
    }

    /// The change in progress takes this Table away, so that undo can bring it back.
    pub(crate) fn note_table_gone(&mut self, table: &str) -> Result<()> {
        let kept = self.take_table(self.txn_revision, table)?;
        self.note_part(Part::Table(kept));
        Ok(())
    }

    /// Labels go along with a step that is undone or redone (see [`Workbook::labels_flip`]).
    fn flip_labels(&mut self, step: u64, cells: bool, parts: &mut Vec<Part>, was: &[Held], undo: bool) -> Result<()> {
        let mut at = parts.iter().position(|p| matches!(p, Part::Labels { .. }));
        if at.is_none() && cells {
            // A step of an earlier version: what moved is in its cells.
            let cells: Option<Vec<u8>> = self.conn.query_row("SELECT cells FROM _rf_steps WHERE step = ?", [step as i64], |r| r.get(0))?;
            let mut moves: Vec<LabelMove> = Vec::new();
            for chunk in cells.map(|c| unpack(&c)).transpose()?.unwrap_or_default() {
                moves.extend(chunk.lines().iter().map(LabelMove::lines));
            }
            moves.extend(parts.iter().filter_map(|p| match p { Part::Shift { sheet, area, how } => Some(LabelMove::Shift { sheet: *sheet, area: *area, how: *how }), _ => None }));
            if !moves.is_empty() || !was.is_empty() {
                at = Some(parts.len());
                parts.push(Part::Labels { moves, before: Vec::new(), after: Vec::new(), kept: Vec::new() });
            }
        }
        if let Some(Part::Labels { moves, before, after, kept }) = at.map(|i| &mut parts[i]) {
            self.labels_flip(was, moves, before, after, kept, undo)?;
        }
        Ok(())
    }

    /// Store a setting of a sheet, as part of the step.
    pub(crate) fn set_sheet_setting(&mut self, sheet: u32, what: &str, key: &str, value: &str) -> Result<()> {
        let before = storage::meta_get(&self.conn, key)?;
        if before.as_deref() != Some(value) {
            storage::meta_set(&self.conn, key, value)?;
            self.note_part(Part::Setting { sheet, what: what.to_string(), key: key.to_string(), before, after: Some(value.to_string()) });
        }
        Ok(())
    }

    /// Cells move as a block from here on (see `cellshift.rs`).
    pub(crate) fn shift_step(&mut self, on: bool) {
        self.step.shifting = on;
    }
    pub(crate) fn is_shifting(&self) -> bool {
        self.step.shifting
    }

    /// Name the step of the change in progress.
    pub(crate) fn name_step(&mut self, label: &'static str) {
        self.step.label.get_or_insert(label);
    }

    /// The change in progress cannot be undone, because `reason`.
    pub(crate) fn block_step(&mut self, reason: impl Into<String>) {
        if self.step.flipping.is_none() {
            self.step.blocked.get_or_insert(reason.into());
        }
    }

    /// How many recent changes by agents could no longer be undone once the change in progress is
    /// kept as an agent's step (see [`limits::UNDO_AGENT_KEEP_MS`]).
    pub fn agent_steps_lost(&self) -> Result<u64> {
        let cells = self.step.foot.as_ref().map_or(0, |f| marked(&self.step.sheets, f).len());
        let since = storage::now_ms().saturating_sub(limits::UNDO_AGENT_KEEP_MS);
        let n: i64 = self.conn.query_row(
            &format!(
                "SELECT count(*) FROM (
                    SELECT at_ms, blocked, done, row_number() OVER w AS n, sum(rows_kept) OVER w AS r, sum(cells_kept) OVER w AS c
                    FROM _rf_steps WHERE {BY_AGENT} AND {HOLDS} WINDOW w AS (ORDER BY last DESC, step DESC ROWS UNBOUNDED PRECEDING))
                 WHERE blocked IS NULL AND done AND at_ms > ? AND (n >= {} OR r + ? > {} OR c + ? > {})",
                limits::UNDO_AGENT_STEPS,
                limits::UNDO_AGENT_ROWS,
                limits::UNDO_AGENT_CELLS
            ),
            params![since as i64, self.step.rows as i64, cells as i64],
            |r| r.get(0),
        )?;
        Ok(n as u64)
    }

    /// Why the step in progress, as far as it went, could not be undone; `bytes` is what its
    /// sheet changes may take.
    pub(crate) fn step_problem(&self, bytes: usize) -> Option<String> {
        self.step.blocked.clone().or_else(|| {
            let kept: usize = self.step.sheets.iter().map(|d| d.to_bytes().len()).sum();
            (kept > bytes).then(|| TOO_MUCH.to_string())
        })
    }

    /// The change in progress was written to a source as well (see [`SENT`]).
    pub(crate) fn step_is_sent(&mut self) {
        self.step.sent = true;
    }

    /// Count rows copied for the step.
    pub(crate) fn note_kept(&mut self, rows: u64) {
        self.step.rows += rows;
    }

    /// Record copied rows as part of the step.
    pub(crate) fn note_rows(&mut self, table: &str, rows: u64) {
        self.step.agent = self.txn_writer.as_ref().map(|(who, _)| who.clone());
        self.note_kept(rows);
        let revision = self.txn_revision;
        self.note_part(Part::Rows { table: table.to_string(), revision });
    }

    /// Record what the sheet engine did as part of the step.
    pub(crate) fn note_sheet_change(&mut self, change: SheetChange) {
        if self.step.flipping.is_some() {
            return;
        }
        if change.replaced {
            self.step.replaced = true;
            self.step.sheets.clear();
            self.step.given.clear();
            self.block_step(ALL_SHEETS);
        } else if self.step.first_sheet && !change.diffs.is_empty() {
            self.block_step("it made the first sheet of the workbook and wrote in it");
        } else if !change.diffs.is_empty() {
            self.step.foot.get_or_insert_default().add(&change);
            self.step.given.extend(change.given);
            self.step.sheets.push(change.diffs);
        }
    }

    /// Add a sheet for an agent. The first sheet of a workbook makes the sheet model, which a
    /// step cannot replay; that step keeps its name instead, and undo removes the sheet while
    /// it is as it was made. For a person it stays outside undo, which would empty the workbook.
    pub(crate) fn create_sheet_undoable(&mut self, name: &str) -> Result<crate::sheets::SheetInfo> {
        let alone = self.sheets().list().is_empty() && self.step.parts.is_empty() && self.step.foot.is_none() && self.step.blocked.is_none();
        let made = self.with_sheets(|s| s.create(name))?;
        if alone && self.step.replaced && self.step.flipping.is_none() {
            self.step.blocked = None;
            self.step.first_sheet = true;
            self.note_part(Part::FirstSheet { name: made.name.clone() });
        }
        Ok(made)
    }

    /// Sheet ids start over in a new model: nothing kept may act on it, except step `keep`.
    fn forget_sheets(&self, keep: Option<u64>) -> Result<()> {
        self.conn.execute(
            "UPDATE _rf_steps SET blocked = coalesce(blocked, 'the sheets it changed were replaced since'), sheets = NULL, cells = NULL, marks = NULL, cells_kept = 0
             WHERE step IS DISTINCT FROM ? AND (sheets IS NOT NULL OR contains(parts, '\"part\":\"setting\"') OR contains(parts, '\"part\":\"comments\"') OR contains(parts, '\"part\":\"first_sheet\"'))",
            [keep.map(|s| s as i64)],
        )?;
        Ok(())
    }

    /// Name the steps of the changes `f` makes, as the person's client words them.
    pub fn labelled<T>(&mut self, label: Option<&str>, f: impl FnOnce(&mut Self) -> T) -> T {
        let label = label.map(|l| l.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string());
        let before = std::mem::replace(&mut self.step_label, label.filter(|l| !l.is_empty() && l.len() <= LABEL_BYTES));
        let out = f(self);
        self.step_label = before;
        out
    }

    /// Attribute the steps of the changes `f` makes to `agent` (and its `run`), working for the
    /// changes' actor: that person's undo takes them back.
    pub fn by_agent<T>(&mut self, agent: &str, run: Option<&str>, f: impl FnOnce(&mut Self) -> T) -> T {
        let before = self.agent.replace((agent.to_string(), run.map(str::to_string)));
        let out = f(self);
        self.agent = before;
        out
    }

    /// The tables the step in progress changed, besides their records.
    pub(crate) fn step_tables(&self) -> Vec<String> {
        // How a Table is sorted and filtered has a rule of its own (`expect_view_open`).
        self.step.parts.iter().filter(|p| !matches!(p, Part::View { .. } | Part::Homes { .. } | Part::Look { .. })).filter_map(|p| p.table().map(str::to_string)).collect()
    }

    /// Start the step of a change.
    pub(crate) fn begin_step(&mut self) {
        self.step = StepDraft::default();
    }

    /// Write the step of the change in progress to the log, in its transaction.
    pub(crate) fn finish_step(&mut self, op: &str) -> Result<()> {
        let draft = std::mem::take(&mut self.step);
        if let Some(step) = draft.flipping {
            return self.finish_flip(step, draft);
        }
        if draft.replaced {
            self.forget_sheets(None)?;
        }
        if draft.parts.is_empty() && draft.foot.is_none() && draft.blocked.is_none() {
            return Ok(());
        }
        let mut blocked = draft.blocked;
        let mut foot = draft.foot;
        let (mut cells, mut marks, mut kept) = (None, None, 0);
        if let Some(foot) = &mut foot {
            // An edit that was taken back leaves one too many: then undo goes by what it finds, as it does for
            // the steps of earlier versions.
            if draft.given.len() == draft.sheets.iter().map(StepDiffs::renames).sum::<usize>() {
                foot.turned(None, self.txn_revision, draft.given);
            }
            if blocked.is_none() {
                let mut bytes = pack(&draft.sheets.iter().map(StepDiffs::to_bytes).collect::<Vec<_>>());
                let mixed = crate::comesback::mixes(&draft.sheets, &draft.parts);
                foot.texts = self.texts_to_keep(draft.texts, &draft.parts, !foot.moved.is_empty(), mixed)?;
                foot.waits = self.marks_of(&draft.went)?;
                if bytes.len() + foot.size() > limits::UNDO_STEP_BYTES {
                    blocked = Some(TOO_MUCH.to_string());
                } else {
                    if Self::not_for_earlier_versions(foot, &draft.sheets, true) {
                        bytes.extend(not_for_earlier_versions());
                    }
                    let at = marked(&draft.sheets, foot);
                    marks = Some(mark_bytes(&self.sheets().cell_marks(&at)));
                    cells = Some(bytes);
                    foot.keep(&draft.sheets, self.formulas_left(&draft.sheets, true));
                    kept = (at.len() + foot.texts.len() + formulas_kept(&draft.sheets)) as u64;
                }
            }
            if blocked.is_some() {
                foot.forget();
            }
        }
        // A step that cannot be undone keeps no copies.
        let (parts, rows) = if blocked.is_some() { ("[]".to_string(), 0) } else { (serde_json::to_string(&draft.parts)?, draft.rows) };
        let label = self.step_label.clone().or_else(|| draft.label.map(str::to_string)).unwrap_or_else(|| label_of(op));
        let (agent, run) = match &self.agent {
            Some((agent, run)) => (Some(agent.clone()), run.clone()),
            // An approved change is its proposer's, whatever it touched.
            None => (draft.agent.or_else(|| self.txn_writer.as_ref().map(|(who, _)| who.clone())).filter(|a| Some(a) != self.txn_actor.as_ref()), None),
        };
        let revision = self.txn_revision;
        self.drop_old_calculations()?;
        self.conn.execute(
            &format!("INSERT INTO _rf_steps VALUES (?, ?, ?, ?, ?, ?, ?, {}, ?, true, ?, ?, ?, ?, ?, ?, ?)", revisions(&[revision])),
            params![
                revision as i64,
                if draft.sent { self.txn_actor.as_ref().map(|a| format!("{SENT}{a}")) } else { self.txn_actor.clone() },
                agent,
                run,
                op,
                label,
                storage::now_ms() as i64,
                revision as i64,
                blocked,
                parts,
                foot.map(|f| serde_json::to_string(&f)).transpose()?,
                cells,
                marks,
                rows as i64,
                kept as i64
            ],
        )?;
        prune(&self.conn)
    }

    /// Take out the steps that Calculate now left in the log up to 0.6.0. It wrote them under the
    /// number after the last revision and recorded no revision, so the next change got the number
    /// too, and undoing that change found the calculation (#290). They hold nothing. One that has
    /// its number for itself, of a revision that was recorded, is no such step and stays. Called
    /// only by changes that write the log anyway: opening or reading a file changes nothing in it.
    fn drop_old_calculations(&self) -> Result<()> {
        let sql = format!(
            "DELETE FROM _rf_steps WHERE blocked = {} AND (step >= ? OR step IN (SELECT step FROM _rf_steps GROUP BY step HAVING count(*) > 1))",
            lit(CALCULATED)
        );
        self.conn.execute(&sql, [self.txn_revision as i64])?;
        Ok(())
    }

    /// The undo log, for whoever changes are recorded as now (see [`Reader::steps`]).
    pub fn steps(&self, limit: usize) -> Result<StepList> {
        list(&self.conn, self.actor_name().as_deref(), limit)
    }

    /// Undo (`redo`: redo) a step: `step`, or without one the caller's own next one. `None`
    /// when there is nothing to undo; an error with the reason when that step cannot be undone.
    pub fn undo_step(&mut self, step: Option<u64>, redo: bool) -> Result<Option<StepOutcome>> {
        self.mutating(if redo { "step_redo" } else { "step_undo" }, None, |wb| match step {
            Some(step) => wb.flip_step(step, Some(redo)).map(Some),
            None => Ok(wb.flip_next(redo, Kinds::All)?.map(|(_, out)| out)),
        })
    }

    /// The caller's next step of these kinds, flipped, with the revision that made it as it was.
    pub(crate) fn flip_next(&mut self, redo: bool, kinds: Kinds) -> Result<Option<(u64, StepOutcome)>> {
        self.drop_old_calculations()?;
        let Some(found) = next(&self.conn, self.txn_actor.as_deref(), redo, kinds)? else { return Ok(None) };
        if let Some(why) = &found.blocked {
            return Err(blocked_error(&found.label, why));
        }
        Ok(Some((found.last, self.flip_step(found.step, Some(redo))?)))
    }

    /// The step whose latest flip is `revision`: undoing a revision reverses what it did.
    pub(crate) fn step_of_revision(&self, revision: u64) -> Result<u64> {
        self.drop_old_calculations()?;
        let found = self
            .conn
            .query_row(&format!("SELECT step, last, blocked FROM _rf_steps WHERE list_contains(flips, {revision}::BIGINT)"), [], |r| {
                Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64, r.get::<_, Option<String>>(2)?))
            })
            .optional()?;
        match found {
            None => bail!("revision {revision} cannot be undone: it made no change to a table or a sheet, or it is no longer kept (the last {} changes are)", limits::UNDO_STEPS),
            Some((_, _, Some(why))) => bail!("revision {revision} cannot be undone: {why}"),
            Some((_, last, _)) if last != revision => bail!("revision {revision} was already taken back by revision {last}; undo that one instead"),
            Some((step, ..)) => Ok(step),
        }
    }

    /// Undo or redo a step inside the change in progress. `redo` is what the caller means to
    /// do (`None`: whichever the step's state allows).
    pub(crate) fn flip_step(&mut self, step: u64, redo: Option<bool>) -> Result<StepOutcome> {
        self.drop_old_calculations()?;
        let Some(Step { info, op, foot: mut stored, mut parts }) = load(&self.conn, step)? else {
            bail!("this change can no longer be undone: the last {} changes are kept", limits::UNDO_STEPS);
        };
        let undo = info.done;
        let (verb, done) = if undo { ("undone", "redone") } else { ("redone", "undone") };
        if let Some(why) = &info.blocked {
            return Err(blocked_error(&info.label, why));
        }
        if redo == Some(undo) {
            bail!(Conflict::values(format!("“{}” was already {}", info.label, if undo { done } else { "undone" })));
        }
        if self.step.flipping.is_some() || !self.step.parts.is_empty() || self.step.foot.is_some() {
            bail!("a change undoes one step, and nothing else");
        }
        let what = format!("“{}” cannot be {verb}", info.label);
        let foot = stored.clone().map(|f| f.read_as(&op));
        let diffs = match &foot {
            Some(_) => self.diffs_of(step)?.ok_or_else(|| anyhow!("{what}: its cells were not kept"))?,
            None => Vec::new(),
        };
        // This step is one of them.
        let since = sheet_steps(&self.conn, info.step.saturating_sub(1))?;
        self.expect_free_names(&diffs, &info, &since, &what)?;
        let mut along = Vec::new();
        {
            let flip = Flip { info: &info, foot: foot.as_ref(), parts: &parts, diffs: &diffs, since: &since, what: &what };
            if let Some(foot) = &foot {
                expect_clear(&info, foot, &since, &what)?;
                along = self.goes_along(&flip, foot)?;
            }
            self.step.found = self.expect_same_cells(&flip)?;
            if let Some(foot) = &foot {
                self.expect_formulas_left(&flip, foot)?;
                self.expect_nothing_corrected(&flip, foot)?;
            }
        }
        let mut followed = Vec::new();
        if foot.is_some() && self.has_locks()? {
            let shift = parts.iter().find_map(|p| match p {
                Part::Shift { sheet, area, how } => Some((*sheet, crate::cellshift::Block::of(area, if undo { how.reversed() } else { *how }))),
                _ => None,
            });
            followed = self.check_locks_of_step(&diffs, shift.as_ref(), undo).map_err(|e| e.context(what.clone()))?;
        }
        if foot.is_some() && self.has_pivots()? {
            self.check_pivots_of_step(&diffs, undo).map_err(|e| e.context(what.clone()))?;
        }
        let labels = self.labels_held()?;
        self.step.kept = foot.as_ref().map(|f| f.texts.clone()).unwrap_or_default();
        self.step.mixed = crate::comesback::mixes(&diffs, &parts);
        self.step.flipping = Some(step);
        self.step.cells_follow = foot.is_some();
        self.step.has_cells = foot.is_some();
        let mut out = StepOutcome {
            step,
            label: info.label.clone(),
            kind: if undo { UndoKind::Undo } else { UndoKind::Redo },
            tables: vec![],
            views: vec![],
            columns: false,
            sheets: false,
            tabs: false,
            rows: 0,
            table: None,
            agent: info.agent.clone(),
        };
        // Everything beside the cells first, in reverse to undo; comments last, and settings of a
        // sheet that this step brings back, on sheets that are there again.
        let mut order: Vec<usize> = (0..parts.len()).collect();
        if undo {
            order.reverse();
        }
        let there = self.sheets().sheet_ids();
        let (late, others): (Vec<usize>, Vec<usize>) = order.into_iter().partition(|i| match &parts[*i] {
            Part::Comments { .. } => true,
            Part::Setting { sheet, .. } | Part::Table(crate::tablekeep::TableKept { sheet, away: true, .. }) => foot.is_some() && !there.contains(sheet),
            _ => false,
        });
        // Before the settings are put back: which cells hold results that no step wrote.
        let results = self.results_since(others.iter().map(|i| &parts[*i]), undo)?;
        for i in others {
            self.flip_part(step, &mut parts[i], undo, &what, &mut out)?;
        }
        let (mut marks, mut anew) = (None, None);
        if let Some(foot) = &foot {
            self.step.cells_follow = false;
            let was = self.sheets().tabs();
            let Flipped { marks: after, given, diffs: new } = self.flip_cells(&info, foot, &diffs, &along, &results, &what)?;
            (marks, anew) = (Some(after), new);
            self.expect_unread(&was, &what)?;
            let hidden = self.hidden_as_before(&info, foot, &was, &what)?;
            if let Some(stored) = &mut stored {
                stored.hidden = hidden;
                stored.turned(Some(info.last), self.txn_revision, given);
            }
            // Locks the step moved were put back above; those set since go along with their cells.
            let own: Vec<&String> = parts.iter().filter_map(|p| match p { Part::Setting { key, .. } => Some(key), _ => None }).collect();
            followed.retain(|(sheet, _)| !own.contains(&&crate::SheetLocks::key(*sheet)));
            for (sheet, locks) in &followed {
                self.put_thing_of(*sheet, locks)?;
            }
            out.sheets = true;
            out.tabs |= !foot.tabs.is_empty() || foot.reordered || !foot.settings.is_empty() || !foot.shown.is_empty();
        }
        for i in late {
            self.flip_part(step, &mut parts[i], undo, &what, &mut out)?;
        }
        self.told_formulas_follow()?;
        self.flip_labels(step, foot.is_some(), &mut parts, &labels, undo)?;
        out.tables.sort();
        out.tables.dedup();
        out.views.dedup();
        if let Some(stored) = &mut stored {
            let diffs = anew.as_deref().unwrap_or(&diffs);
            stored.keep(diffs, self.formulas_left(diffs, !undo));
        }
        self.conn.execute(
            &format!("UPDATE _rf_steps SET flips = list_append(flips, {rev}::BIGINT), last = {rev}, done = ?, parts = ?, marks = ?, sheets = ? WHERE step = ?", rev = self.txn_revision),
            params![!undo, serde_json::to_string(&parts)?, marks, stored.map(|f| serde_json::to_string(&f)).transpose()?, step as i64],
        )?;
        if let Some(anew) = anew {
            let bytes = pack(&anew.iter().map(StepDiffs::to_bytes).collect::<Vec<_>>());
            let blocked = (bytes.len() > limits::UNDO_STEP_BYTES).then_some(TOO_MUCH);
            let more = formulas_kept(&anew) as i64 - formulas_kept(&diffs) as i64;
            self.conn.execute(
                "UPDATE _rf_steps SET cells = ?, cells_kept = greatest(cells_kept + ?, 0), blocked = coalesce(blocked, ?) WHERE step = ?",
                params![blocked.is_none().then_some(bytes), more, blocked, step as i64],
            )?;
        }
        prune(&self.conn)?;
        Ok(out)
    }

    /// A sheet that undo or redo brings back is hidden or shown as it was when undo or redo took it
    /// away. Returns what to keep of those that went now (`was`: the sheets before the cells were
    /// put back). Refused when no sheet would be left that is shown.
    fn hidden_as_before(&mut self, info: &StepInfo, foot: &Footprint, was: &crate::sheetlocks::Tabs, what: &str) -> Result<Option<(u64, BTreeSet<u32>)>> {
        let mut now = self.sheets().tabs();
        if let Some((_, hidden)) = foot.hidden.as_ref().filter(|(at, _)| *at == info.last) {
            let came = |id: u32| foot.tabs.contains(&id) && !was.iter().any(|t| t.0 == id);
            let other: Vec<u32> = now.iter().filter(|t| came(t.0) && t.2 != hidden.contains(&t.0)).map(|t| t.0).collect();
            if !other.is_empty() {
                self.with_sheets(|s| {
                    other.iter().for_each(|id| s.set_hidden_by_id(*id, hidden.contains(id)));
                    Ok(())
                })?;
                now = self.sheets().tabs();
            }
        }
        if was.iter().any(|t| !t.2) && !now.is_empty() && now.iter().all(|t| t.2) {
            bail!(Conflict::moved(format!("{what}: no sheet would be left that is shown. Show a hidden sheet, and try again.")));
        }
        let went: Vec<_> = was.iter().filter(|t| foot.tabs.contains(&t.0) && !now.iter().any(|n| n.0 == t.0)).collect();
        Ok((!went.is_empty()).then(|| (self.txn_revision, went.iter().filter(|t| t.2).map(|t| t.0).collect())))
    }

    /// The cells of a step whose formulas come back the next time that it is undone (`done`) or redone, with a mark
    /// of what they say now.
    fn formulas_left(&self, diffs: &[StepDiffs], done: bool) -> Vec<(Option<StepCell>, u64)> {
        let cells = cells_kept(diffs, done);
        let marks = self.sheets().text_marks(&cells);
        cells.into_iter().zip(marks).collect()
    }

    /// Refuse when somebody wrote over a formula or a name since that gets its earlier text back.
    fn expect_formulas_left(&self, flip: &Flip, foot: &Footprint) -> Result<()> {
        let Some(follows) = &foot.follows else { return Ok(()) };
        let now = self.formulas_left(flip.diffs, flip.undo());
        // An earlier version writes something else into these cells, and no marks of that.
        if !now.is_empty() && (!flip.ours() || now.len() != follows.left.len()) {
            bail!(Conflict::values(format!("{}: an earlier version did it last, and left other formulas. It can no longer be undone here: correct these formulas by hand. Nothing was changed", flip.what)));
        }
        let tabs = self.sheets().tabs();
        let cells: Vec<StepCell> = now.iter().zip(&follows.left).filter(|((_, now), left)| now != *left).filter_map(|((cell, _), _)| *cell).collect();
        let mut names = Vec::new();
        for left in names_kept(flip.diffs, flip.undo()) {
            let Some(name) = left.name else { continue };
            let says = self.sheets().name_says(left.sheet, &name);
            if says.as_ref() != Some(&left.text) {
                names.push((left.sheet, name, says));
            }
        }
        if cells.is_empty() && names.is_empty() {
            return Ok(());
        }
        // Each of them: what the message calls it, what it says, and whether somebody wrote it. Only now are the later
        // steps read, which can be large.
        let mut changed: Vec<(String, String, bool)> = Vec::new();
        let mut later = Vec::new();
        for other in flip.others().filter(|o| o.turned_since(flip.info.last)) {
            later.push((other, self.diffs_of(other.step)?.unwrap_or_default()));
        }
        for cell in &cells {
            let (row, column) = (cell.row as u32 - 1, cell.column as u32 - 1);
            let index = tabs.iter().position(|t| t.0 == cell.sheet);
            let sheet = index.map(|i| format!("{}!", tabs[i].1)).unwrap_or_default();
            let says = index.map(|i| self.sheets().typed_in(i as u32, row, column)).unwrap_or_default();
            let wrote = later.iter().any(|(_, diffs)| diffs.iter().flat_map(StepDiffs::cells).any(|(c, content)| content && c == *cell));
            changed.push((format!("{sheet}{}{}", crate::sheets::column_name(column), cell.row), says, wrote));
        }
        for (of, name, says) in names {
            let sheets = self.sheets();
            let written = |d: &StepDiffs| [true, false].iter().any(|undo| sheets.step_formulas(d, *undo).iter().any(|f| !f.kept && f.sheet == of && f.name.as_ref().is_some_and(|n| n.to_uppercase() == name.to_uppercase())));
            let wrote = says.is_none() || later.iter().flat_map(|(_, diffs)| diffs).any(written);
            changed.push((format!("the name {name}"), says.unwrap_or_default(), wrote));
        }
        // What nobody wrote says something else because a sheet that it reads got another name, or its cells moved.
        if changed.iter().all(|(_, _, wrote)| !wrote) {
            let read = |id: u32| tabs.iter().find(|t| t.0 == id).is_some_and(|t| changed.iter().any(|(_, says, _)| crate::sheetnames::names(says, &t.1)));
            for (other, diffs) in &later {
                let renamed = diffs.iter().flat_map(StepDiffs::sheet_changes).any(|c| matches!(c, StepSheet::Renamed { sheet, .. } if read(sheet)));
                let why = match () {
                    _ if renamed => "a sheet that its formulas read got another name since",
                    _ if other.foot.moved.iter().any(|sheet| read(*sheet)) => "rows, columns or cells that its formulas read were moved since",
                    _ => continue,
                };
                bail!(Conflict::moved(format!("{}: {why} (“{}”). Undo that first; nothing was changed", flip.what, other.label)));
            }
        }
        // The others come right once the later changes are undone.
        let wrote = changed.iter().any(|(_, _, wrote)| *wrote);
        let named: Vec<&str> = changed.iter().filter(|(_, _, by)| *by || !wrote).map(|(place, ..)| place.as_str()).collect();
        let more = if named.len() > 5 { format!(" and {} more", named.len() - 5) } else { String::new() };
        bail!(Conflict::values(format!("{}: {}{more} changed since; nothing was changed", flip.what, named[..named.len().min(5)].join(", "))))
    }

    /// An earlier version let names stand still when rows or columns came or went, and moved addresses in Tables with
    /// the rows beside them. To undo that, all of them have to be as it left them. Refuse when somebody wrote one since:
    /// that one is right, and nothing tells it from the others.
    fn expect_nothing_corrected(&self, flip: &Flip, foot: &Footprint) -> Result<()> {
        if !flip.undo() || flip.ours() || !foot.lines {
            return Ok(());
        }
        let ids = self.sheets().sheet_ids();
        let mut tables = false;
        for line in flip.diffs.iter().flat_map(StepDiffs::lines).filter(|l| l.rows) {
            if let Some(index) = ids.iter().position(|id| *id == line.sheet) {
                tables |= !self.table_spans(index as u32)?.is_empty();
            }
        }
        for other in flip.others().filter(|o| o.turned_since(flip.info.last)) {
            let what = match () {
                _ if other.foot.writes_names() => "a name was changed",
                _ if tables && other.foot.writes() => "formulas were changed",
                _ => continue,
            };
            bail!(Conflict::values(format!("{}: {what} since (“{}”). An earlier version did this step, and there they did not follow the rows and columns. Undo that first; nothing was changed", flip.what, other.label)));
        }
        Ok(())
    }

    /// What a step did in the sheet engine; `None` when it was not kept.
    pub(crate) fn diffs_of(&self, step: u64) -> Result<Option<Vec<StepDiffs>>> {
        let cells: Option<Vec<u8>> = self.conn.query_row("SELECT cells FROM _rf_steps WHERE step = ?", [step as i64], |r| r.get(0))?;
        cells.map(|c| unpack(&c)).transpose()
    }

    /// The data tables, by the id of their sheet, whose results were worked out again since the step
    /// with these parts (in the order they are flipped).
    fn results_since<'p>(&self, parts: impl Iterator<Item = &'p Part>, undo: bool) -> Result<Vec<(u32, SheetDataTables)>> {
        let (mut seen, mut out) = (BTreeSet::new(), Vec::new());
        for part in parts {
            let Part::Setting { sheet, key, before, after, .. } = part else { continue };
            // A step can store a setting twice: the first one flipped is what it left.
            if seen.insert(key) {
                let now = storage::meta_get(&self.conn, key)?;
                let left = if undo { after } else { before };
                out.extend(crate::datatables::worked_out_since(key, now.as_deref(), left.as_deref()).map(|t| (*sheet, t)));
            }
        }
        Ok(out)
    }

    /// Replay a step's diffs in the sheet engine. `along`: what goes along with these names. `results`:
    /// data tables that were worked out since. Nobody typed over their results, which come anew.
    fn flip_cells(&mut self, info: &StepInfo, foot: &Footprint, diffs: &[StepDiffs], along: &[Along], results: &[(u32, SheetDataTables)], what: &str) -> Result<Flipped> {
        let undo = info.done;
        let marks: Option<Vec<u8>> = self.conn.query_row("SELECT marks FROM _rf_steps WHERE step = ?", [info.step as i64], |r| r.get(0))?;
        let at = marked(diffs, foot);
        let now = self.sheets().cell_marks(&at);
        let then = marks.unwrap_or_default();
        let changed: Vec<String> = at
            .iter()
            .zip(&now)
            .zip(then.chunks_exact(8))
            .filter(|((_, now), then)| now.to_le_bytes() != **then)
            .filter(|(((cell, content), _), _)| !(*content && results.iter().any(|(on, t)| *on == cell.sheet && t.fills(cell.row as u32 - 1, cell.column as u32 - 1))))
            .map(|(((cell, _), _), _)| format!("{}{}", crate::sheets::column_name(cell.column as u32 - 1), cell.row))
            .collect();
        if !changed.is_empty() {
            let more = if changed.len() > 5 { format!(" and {} more", changed.len() - 5) } else { String::new() };
            bail!(Conflict::values(format!("{what}: {}{more} changed since; nothing was changed", changed[..changed.len().min(5)].join(", "))));
        }
        self.put_texts(undo, what)?;
        self.put_names()?;
        let mut given = vec![NameGiven::default(); along.len()];
        let names = std::mem::take(&mut self.step.found.names);
        // An earlier version let names stand still when rows came or went. What it did is undone in that way.
        let follow = !undo || foot.ours(info.last);
        let mut anew: BTreeMap<usize, StepDiffs> = BTreeMap::new();
        self.with_sheets(|s| {
            names.iter().try_for_each(|(sheet, called)| s.names_say(*sheet, called))?;
            // Which of the names each of them gives.
            let mut next = 0;
            let mut chunks: Vec<_> = diffs
                .iter()
                .enumerate()
                .map(|(place, c)| {
                    let first = next;
                    next += c.renames();
                    (place, c, first..next)
                })
                .collect();
            if undo {
                chunks.reverse();
            }
            chunks.into_iter().try_for_each(|(place, c, names)| {
                let replayed = s.replay(c, undo, foot.moves(), &along[names.clone()], follow)?;
                given[names].clone_from_slice(&replayed.given);
                anew.extend(replayed.step.map(|step| (place, step)));
                Ok(())
            })
        })
        .map_err(|e| e.context(format!("{what}; nothing was changed")))?;
        self.pivots_follow_step(diffs, undo)?;
        self.derived_sheets = true;
        let marks = mark_bytes(&self.sheets().cell_marks(&at));
        let new = (!anew.is_empty()).then(|| diffs.iter().enumerate().map(|(place, c)| anew.remove(&place).unwrap_or_else(|| c.clone())).collect());
        Ok(Flipped { marks, given, diffs: new })
    }

    fn flip_part(&mut self, step: u64, part: &mut Part, undo: bool, what: &str, out: &mut StepOutcome) -> Result<()> {
        if let Some(table) = part.table() {
            if sheettables::home_of(&self.conn, table)?.is_none() {
                bail!(Conflict::moved(format!("{what}: its table {table:?} no longer exists")));
            }
            // A locked sheet holds its Tables here as for a direct change: no part is noted while
            // a step is flipped, so the check at the end of the change would not find them all.
            // How it is viewed changes as far as the lock allows it (`expect_view_open`), and how
            // it looks can change on a locked sheet (`step_tables`).
            if !matches!(part, Part::View { .. } | Part::Look { .. }) {
                self.expect_table_unlocked(table).map_err(|e| e.context(what.to_string()))?;
            }
            out.tables.push(table.to_string());
        }
        out.columns |= matches!(part, Part::Order { .. } | Part::Column { .. } | Part::Rename { .. } | Part::Formula { .. } | Part::Values { .. } | Part::Look { .. });
        let gone = |column: &str| match column.strip_prefix(GONE) {
            Some(rest) => anyhow!(Conflict::moved(format!("{what}: column {:?} was deleted since", rest.split_once('_').map(|(_, n)| n).unwrap_or(rest)))),
            None => anyhow!(Conflict::moved(format!("{what}: the column is called {column:?} now; undo that rename first"))),
        };
        match part {
            Part::Rows { table, revision } => {
                let done = self.undo_rows(*revision, what)?;
                out.rows += done;
                out.table = Some(table.clone());
                *revision = self.txn_revision;
            }
            Part::Drafts { table, link, before, after } => {
                let (from, to) = if undo { (&*after, &*before) } else { (&*before, &*after) };
                self.flip_drafts(link, from, to, what)?;
                out.table = Some(table.clone());
            }
            // Labels flip last, when the cells are back (`flip_labels`).
            Part::Shift { .. } | Part::Labels { .. } => {}
            Part::Look { table, changes } => self.flip_look(table, changes, undo, what)?,
            Part::Table(kept) => {
                self.flip_table(step, kept, what)?;
                out.tables.push(kept.table.clone());
                (out.columns, out.tabs) = (true, true);
            }
            Part::ColumnLabel { table, column, before, after } => {
                // One that a person set since stays.
                let (from, to) = if undo { (&*after, &*before) } else { (&*before, &*after) };
                let now = crate::labels::rows(&self.conn)?.into_iter().find(|l| l.table.eq_ignore_ascii_case(table) && l.column.eq_ignore_ascii_case(column)).map(|l| (l.label, l.mask));
                if now == *from {
                    let author = self.actor_name().unwrap_or_else(|| "someone".into());
                    crate::labels::put(&self.conn, table, column, *to, &author)?;
                }
            }
            Part::View { table, before, after } => {
                let (from, to) = if undo { (&*after, &*before) } else { (&*before, &*after) };
                let mut view = sheettables::home_of(&self.conn, table)?.map(|h| h.view).unwrap_or_default();
                let changed = |facet: &str| anyhow!(Conflict::values(format!("{what}: the {facet} of {table:?} changed since; nothing was changed")));
                if from.sort != to.sort {
                    if view.sort != from.sort {
                        return Err(changed("sort"));
                    }
                    view.sort.clone_from(&to.sort);
                }
                if from.filters != to.filters {
                    if view.filters != from.filters {
                        return Err(changed("filters"));
                    }
                    view.filters.clone_from(&to.filters);
                }
                if from.hidden != to.hidden {
                    if view.hidden != from.hidden {
                        return Err(changed("hidden columns"));
                    }
                    view.hidden.clone_from(&to.hidden);
                }
                self.expect_view_open(table, from, to).map_err(|e| e.context(what.to_string()))?;
                self.db().validate_spec(&view).map_err(|e| anyhow!(Conflict::moved(format!("{what}: {e:#}"))))?;
                sheettables::edit_home(&self.conn, table, |_, stored| *stored = view)?;
                self.check_table_room(table)?;
                self.derived_sheets = true;
                out.views.push(table.clone());
            }
            Part::Order { table, before, after } => {
                let (from, to) = if undo { (&*after, &*before) } else { (&*before, &*after) };
                let present: Vec<String> = self.columns(table)?.into_iter().map(|c| c.name).collect();
                let kept = |order: &[String]| order.iter().filter(|c| present.contains(c)).cloned().collect::<Vec<_>>();
                let stored = sheettables::home_of(&self.conn, table)?.map(|h| h.column_order).unwrap_or_default();
                // A column that only one side knows (deleted by this step, or added since) has
                // no place to compare.
                let common = |a: &[String], b: &[String]| a.iter().filter(|c| b.contains(c)).cloned().collect::<Vec<_>>();
                let (stored, from) = (kept(&stored), kept(from));
                if common(&stored, &from) != common(&from, &stored) {
                    bail!(Conflict::values(format!("{what}: the columns of {table:?} were put in another order since; nothing was changed")));
                }
                let to = kept(to);
                sheettables::edit_home(&self.conn, table, |order, _| *order = to)?;
                self.derived_sheets = true;
            }
            Part::Column { table, name, now, added, sql_type, formula, order } => {
                if now != name && !now.starts_with(GONE) {
                    return Err(gone(now));
                }
                if *added == undo {
                    *order = self.sheet_table(table)?.map(|t| t.columns).unwrap_or_default();
                    self.take_column(step, table, name, *added, formula.as_ref().map(|f| f.0.as_str()), what)?;
                } else {
                    self.put_column(step, table, name, *added, sql_type.as_deref(), formula.as_ref(), what)?;
                    // Back in its place, unless the others were put in another order since.
                    let current = self.sheet_table(table)?.map(|t| t.columns).unwrap_or_default();
                    let others = |a: &[String], b: &[String]| a.iter().filter(|c| *c != name && b.contains(c)).cloned().collect::<Vec<_>>();
                    if !order.is_empty() && others(&current, order) == others(order, &current) {
                        let place = order.iter().filter(|c| current.contains(c)).cloned().collect();
                        sheettables::edit_home(&self.conn, table, |stored, _| *stored = place)?;
                        self.derived_sheets = true;
                    }
                }
                now.clone_from(name);
            }
            Part::Rename { table, from, to, now } => {
                let (from, to) = if undo { (&*to, &*from) } else { (&*from, &*to) };
                if now != from {
                    return Err(gone(now));
                }
                self.rename_column(table, from, to).map_err(|e| e.context(what.to_string()))?;
                *now = to.clone();
            }
            Part::Formula { table, column, before, after } => {
                let (from, to) = if undo { (&*after, &*before) } else { (&*before, &*after) };
                if column.starts_with(GONE) {
                    return Err(gone(column));
                }
                if self.formula_text(table, column)?.as_deref() != Some(from) {
                    bail!(Conflict::values(format!("{what}: the formula of {column:?} changed since; nothing was changed")));
                }
                self.update_formula(table, column, to).map_err(|e| e.context(what.to_string()))?;
            }
            Part::Values { table, column, sql_type, formula, language, position, mark } => {
                if column.starts_with(GONE) {
                    return Err(gone(column));
                }
                if undo {
                    if self.formula_text(table, column)?.is_some() || self.values_mark(table, column)? != *mark {
                        bail!(Conflict::values(format!("{what}: values of {column:?} or rows of {table:?} changed since; undo those changes first")));
                    }
                    self.values_to_formula(table, column, formula, *language, *position).map_err(|e| e.context(what.to_string()))?;
                } else {
                    if self.formula_text(table, column)?.as_deref() != Some(&**formula) {
                        bail!(Conflict::values(format!("{what}: the formula of {column:?} changed since; nothing was changed")));
                    }
                    self.formula_to_values(table, column, sql_type).map_err(|e| e.context(what.to_string()))?;
                    *mark = self.values_mark(table, column)?;
                }
            }
            Part::RenameTable { table, from, to } => {
                let (from, to) = if undo { (&*to, &*from) } else { (&*from, &*to) };
                if table != from {
                    bail!(Conflict::values(format!("{what}: the table is called {table:?} now; undo that rename first")));
                }
                if self.rename_table(from, to).map_err(|e| e.context(what.to_string()))? != *to {
                    bail!(Conflict::values(format!("{what}: another table is called {to:?} now; nothing was changed")));
                }
                *table = to.clone();
                out.tables.push(to.clone());
                out.tabs = true;
            }
            Part::Homes { moves } => {
                for m in moves.iter() {
                    let at = sheettables::home_of(&self.conn, &m.table)?.map(|h| h.column);
                    if at != Some(if undo { m.after } else { m.before }) {
                        bail!(Conflict::moved(format!("{what}: table {:?} moved since; nothing was changed", m.table)));
                    }
                }
                self.move_homes(moves, undo)?;
            }
            Part::Comments { steps } => {
                self.restore_comment_step(steps, undo)?;
                out.sheets = true;
            }
            Part::Contents {} => {
                self.flip_contents(step, undo, what)?;
                out.sheets = true;
                out.tabs = true;
                out.columns = true;
                out.tables = self.list_tables()?.into_iter().map(|t| t.name).collect();
            }
            Part::FirstSheet { name } => {
                if undo {
                    let since: Option<String> = self
                        .conn
                        .query_row("SELECT label FROM _rf_steps WHERE step <> ? AND done AND last > (SELECT last FROM _rf_steps WHERE step = ?) ORDER BY last LIMIT 1", [step as i64, step as i64], |r| r.get(0))
                        .optional()?;
                    if let Some(label) = since {
                        bail!(Conflict::moved(format!("{what}: “{label}” was done after it; undo that first")));
                    }
                    let list = self.sheets().list();
                    let [sheet] = list.as_slice() else { bail!(Conflict::moved(format!("{what}: sheets were added or removed since"))) };
                    let blank = self.sheets().is_blank(sheet.index)?;
                    if sheet.name != *name || !blank || !self.sheet_tables(None)?.is_empty() {
                        bail!(Conflict::values(format!("{what}: the sheet was changed since; nothing was changed")));
                    }
                    self.delete_sheet(sheet.index).map_err(|e| e.context(what.to_string()))?;
                } else {
                    if !self.sheets().list().is_empty() {
                        bail!(Conflict::moved(format!("{what}: the workbook has a sheet again")));
                    }
                    self.with_sheets(|s| s.create(name))?;
                }
                self.forget_sheets(Some(step))?;
                out.sheets = true;
                out.tabs = true;
            }
            Part::Setting { sheet, what: thing, key, before, after } => {
                if !self.sheets().sheet_ids().contains(sheet) {
                    bail!(Conflict::moved(format!("{what}: its sheet was removed since")));
                }
                self.expect_unlocked_by_id(*sheet)?;
                let (from, to) = if undo { (&*after, &*before) } else { (&*before, &*after) };
                let now = storage::meta_get(&self.conn, key)?;
                if now != *from && crate::datatables::worked_out_since(key, now.as_deref(), from.as_deref()).is_none() {
                    bail!(Conflict::values(format!("{what}: the {thing} changed since; nothing was changed")));
                }
                match to {
                    Some(value) => {
                        let value = crate::datatables::put_back(key, now.as_deref(), from.as_deref(), value, self.step.has_cells)?;
                        storage::meta_set(&self.conn, key, &value)?
                    }
                    None => {
                        self.conn.execute("DELETE FROM _rf_meta WHERE key = ?", [&*key])?;
                    }
                }
                out.sheets = true;
            }
        }
        Ok(())
    }

    /// Remove a column a step added (or deleted, to redo that).
    fn take_column(&mut self, step: u64, table: &str, name: &str, added: bool, formula: Option<&str>, what: &str) -> Result<()> {
        let changed = |why: &str| anyhow!(Conflict::values(format!("{what}: {why} since; nothing was changed")));
        // What the step keeps is what comes back, so a calculated column goes only as that.
        if let Some(f) = formula {
            if !self.column_as_kept(table, name, f, added)? {
                return Err(changed(&format!("the formula of {name:?} changed")));
            }
        }
        if added {
            if formula.is_none() {
                let filled: i64 = self.conn.query_row(&format!("SELECT count({}) FROM main.{}", ident(name), ident(table)), [], |r| r.get(0))?;
                if filled > 0 {
                    return Err(changed(&format!("{filled} value{} of {name:?} were entered", if filled == 1 { "" } else { "s" })));
                }
            }
            let view = sheettables::home_of(&self.conn, table)?.map(|h| h.view).unwrap_or_default();
            if view.sort.iter().any(|k| k.column == name) || view.filters.iter().any(|f| f.column == name) {
                return Err(changed(&format!("{table:?} was sorted or filtered by {name:?}")));
            }
        } else if formula.is_none() && self.keep_column(step, table, name)?.is_none() {
            bail!("{what}: {name:?} has too many values to keep");
        }
        self.drop_column(table, name).map_err(|e| e.context(what.to_string()))
    }

    /// Bring back a column a step deleted (or added, to redo that).
    #[allow(clippy::too_many_arguments)]
    fn put_column(&mut self, step: u64, table: &str, name: &str, added: bool, sql_type: Option<&str>, formula: Option<&(String, FormulaLanguage)>, what: &str) -> Result<()> {
        if self.columns(table)?.iter().any(|c| crate::formula::same_name(&c.name, name)) {
            bail!(Conflict::values(format!("{what}: another column is called {name:?} now; nothing was changed")));
        }
        if let Some((text, language)) = formula {
            self.add_formula_column_as(table, name, text, *language).map_err(|e| e.context(what.to_string()))?;
        } else {
            self.refuse_schema_change(table, "added to")?;
            let (t, c) = (ident(table), ident(name));
            let ty = sql_type.ok_or_else(|| anyhow!("{what}: its type was not kept"))?;
            self.conn.execute_batch(&format!("ALTER TABLE main.{t} ADD COLUMN {c} {ty};"))?;
            if !added {
                let copy = ident(&undo::side_table(step, "c"));
                let lost: i64 = self.conn.query_row(
                    &format!("SELECT count(*) FROM main.{copy} k WHERE k.v IS NOT NULL AND NOT EXISTS (SELECT 1 FROM main.{t} t WHERE t.{ID} = k.{ID})"),
                    [],
                    |r| r.get(0),
                )?;
                if lost > 0 {
                    bail!(Conflict::values(format!(
                        "{what}: {} that had a value in {name:?} {} deleted since; undo that first",
                        crate::words::counted(lost as u64, "row"),
                        crate::words::either(lost as u64, "was", "were")
                    )));
                }
                self.conn.execute_batch(&format!("UPDATE main.{t} SET {c} = k.v FROM main.{copy} k WHERE k.{ID} = main.{t}.{ID};"))?;
            }
            self.check_table_room(table)?;
            storage::update_table(&self.conn, table, None, None)?;
        }
        self.log_column(table, &format!("{GONE}{step}_{name}"), name)
    }

    /// Copy a column's values before it is deleted, and count them. `None` when they are too
    /// many.
    pub(crate) fn keep_column(&mut self, step: u64, table: &str, name: &str) -> Result<Option<u64>> {
        let (t, c) = (ident(table), ident(name));
        let rows = self.conn.query_row(&format!("SELECT count({c}) FROM main.{t}"), [], |r| r.get::<_, i64>(0))? as u64;
        if rows > limits::UNDO_COLUMN_ROWS {
            return Ok(None);
        }
        self.conn.execute_batch(&format!(
            "CREATE OR REPLACE TABLE main.{} AS SELECT {ID}, {c} AS v FROM main.{t} WHERE {c} IS NOT NULL;",
            ident(&undo::side_table(step, "c"))
        ))?;
        Ok(Some(rows))
    }

    pub(crate) fn formula_text(&self, table: &str, column: &str) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT formula FROM _rf_columns WHERE table_name = ? AND name = ?", [table, column], |r| r.get(0)).optional()?)
    }

    /// The log follows a renamed column: in the row copies, and in every other step that names
    /// it.
    pub(crate) fn log_column(&self, table: &str, from: &str, to: &str) -> Result<()> {
        // So do how it looks and the slicers of it.
        crate::tablelook::rename_column(&self.conn, table, from, to)?;
        crate::slicers::rename_column(&self.conn, table, from, to)?;
        undo::rename_column(&self.conn, table, from, to)?;
        rewrite(&self.conn, self.step.flipping, |part| part.column_renamed(&self.conn, table, from, to))
    }

    /// A deleted column: steps that name it wait under a name no column can have, until its
    /// deletion is undone.
    pub(crate) fn log_column_gone(&self, table: &str, name: &str) -> Result<()> {
        let step = self.step.flipping.unwrap_or(self.txn_revision);
        self.log_column(table, name, &format!("{GONE}{step}_{name}"))
    }

    /// Whether the cells of a step being undone or redone have still to move.
    pub(crate) fn cells_follow(&self) -> bool {
        self.step.cells_follow
    }

    /// Whether the change in progress undoes or redoes a step.
    pub(crate) fn is_flipping(&self) -> Option<u64> {
        self.step.flipping
    }

    /// A step whose rows were taken back in part: it is over, and has no redo.
    pub(crate) fn close_partly(&mut self, step: u64) -> Result<()> {
        self.step.flipping = Some(step);
        self.conn.execute(
            &format!("UPDATE _rf_steps SET flips = list_append(flips, {rev}::BIGINT), last = {rev}, done = false, blocked = 'it was taken back in part' WHERE step = ?", rev = self.txn_revision),
            [step as i64],
        )?;
        Ok(())
    }

    /// Whether a step changed table rows and nothing else.
    pub(crate) fn only_rows(&self, step: u64) -> Result<bool> {
        Ok(load(&self.conn, step)?.is_some_and(|s| s.foot.is_none() && s.parts.iter().all(|p| matches!(p, Part::Rows { .. }))))
    }
}

impl Reader {
    /// The undo log, newest first (at most `limit` steps), with what Undo and Redo by `actor`
    /// would take.
    pub fn steps(&self, actor: Option<&str>, limit: usize) -> Result<StepList> {
        list(&self.conn, actor, limit)
    }

    /// The steps agents made, newest first, each with what the history kept of it: the id it
    /// was sent under and its result.
    #[allow(clippy::type_complexity)]
    pub fn agent_steps(&self, limit: usize) -> Result<Vec<(StepInfo, Option<String>, Option<serde_json::Value>)>> {
        let found: Vec<StepInfo> = {
            let mut stmt = self.conn.prepare(&format!("SELECT {INFO} FROM _rf_steps s WHERE s.agent IS NOT NULL ORDER BY s.step DESC LIMIT ?"))?;
            let rows = stmt.query_map([limit as i64], info_of)?.collect::<Result<_, _>>()?;
            rows
        };
        let mut stmt = self.conn.prepare("SELECT mutation_id, result FROM _rf_history WHERE revision = ?")?;
        found
            .into_iter()
            .map(|info| {
                let kept: Option<(Option<String>, Option<String>)> = stmt.query_row([info.step as i64], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
                let (id, result) = kept.unwrap_or_default();
                Ok((info, id, result.and_then(|r| serde_json::from_str(&r).ok())))
            })
            .collect()
    }
}

/// The steps by the revisions, after `after`, that made, undid or redid them.
pub(crate) fn by_revision(conn: &Connection, after: u64) -> Result<BTreeMap<u64, storage::HistoryStep>> {
    let mut stmt = conn.prepare("SELECT step, label, done, last, blocked, CAST(to_json(flips) AS VARCHAR) FROM _rf_steps WHERE last > ?")?;
    let rows = stmt
        .query_map([after as i64], |r| {
            let step = storage::HistoryStep { step: r.get::<_, i64>(0)? as u64, label: r.get(1)?, done: r.get(2)?, current: false, blocked: r.get(4)? };
            Ok((step, r.get::<_, i64>(3)? as u64, r.get::<_, String>(5)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = BTreeMap::new();
    for (step, last, flips) in rows {
        for revision in serde_json::from_str::<Vec<u64>>(&flips)? {
            out.insert(revision, storage::HistoryStep { current: revision == last, ..step.clone() });
        }
    }
    Ok(out)
}

/// Whether the log names a deleted column.
pub(crate) fn is_gone(column: &str) -> bool {
    column.starts_with(GONE)
}

/// What a deleted column was called.
pub(crate) fn gone_name(column: &str) -> &str {
    column.strip_prefix(GONE).and_then(|rest| rest.split_once('_')).map(|(_, name)| name).unwrap_or(column)
}

/// The condition a side table named by a step's number is still needed.
pub(crate) fn column_copies() -> String {
    format!("SELECT '_rf_undo_' || step || {} FROM _rf_steps WHERE contains(parts, '\"part\":\"column\"')", lit("_c"))
}
