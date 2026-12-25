//! Labels on sheet ranges (docs/MCP.md).
//!
//! Values move from tables into sheets: a person pastes cells copied from a labelled column, or
//! copies a labelled range to another sheet. A sheet range can carry a label and a mask like a
//! table column (`_rf_sheet_labels`, made by the first label, no storage format change):
//!
//! * pasting cells copied from labelled table columns labels the pasted area with the highest
//!   label of those columns (the client sends it with the paste);
//! * copying a labelled sheet range to another place labels the place it lands;
//! * people label ranges by hand (and clear them).
//!
//! An agent reading a sheet (`read_sheet`) sees each cell of a range above its label through
//! the range's mask; and because a formula anywhere can pass such a value on, no formula cell's
//! value is shown to it while any range in the workbook is masked for it (formulas still are).
//! A Table's formula column that reads such a cell is masked too (`labels.rs`).
//! Labels go along with their cells ([`LabelMove`]): rows, columns and cells inserted, deleted or
//! moved, cut and paste, sorts, fills, a sheet renamed, copied or deleted, and undo and redo of
//! each. Where no rectangle names just the cells a label had, it covers more, never less.
//! The hash mask uses the workbook's masking key.

use anyhow::{anyhow, bail, Result};
use duckdb::{params, Connection};
use ironcalc::base::{LineChange, StepLines};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::labels::{Label, Mask};
use crate::sheetfollow::{area_after, line_after};
use crate::sheets::{CellArea, MAX_COLUMNS, MAX_ROWS};
use crate::storage;
use crate::workbook::{Reader, Workbook};

/// Labelled ranges one workbook may keep.
pub const MAX_RANGES: usize = 1_000;

pub(crate) const DDL: &str = "CREATE TABLE IF NOT EXISTS _rf_sheet_labels (
    sheet VARCHAR NOT NULL, r0 INTEGER NOT NULL, c0 INTEGER NOT NULL, r1 INTEGER NOT NULL, c1 INTEGER NOT NULL,
    label VARCHAR NOT NULL, mask VARCHAR NOT NULL, source VARCHAR NOT NULL, author VARCHAR NOT NULL, updated_at BIGINT NOT NULL)";

/// A labelled range of a sheet (rows and columns 0-based, inclusive).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SheetLabel {
    pub sheet: String,
    /// The range in A1 notation.
    pub range: String,
    pub r0: u32,
    pub c0: u32,
    pub r1: u32,
    pub c1: u32,
    pub label: Label,
    pub mask: Mask,
    /// Where it came from: `set by a person`, `pasted from orders.ssn`, `copied from Sheet1!A1:B9`.
    pub source: String,
    pub author: String,
    #[ts(type = "number")]
    pub updated_at: u64,
}

impl SheetLabel {
    fn contains(&self, row: u32, column: u32) -> bool {
        (self.r0..=self.r1).contains(&row) && (self.c0..=self.c1).contains(&column)
    }

    pub(crate) fn meets(&self, r0: u32, c0: u32, r1: u32, c1: u32) -> bool {
        self.r0 <= r1 && r0 <= self.r1 && self.c0 <= c1 && c0 <= self.c1
    }
}

fn a1(r0: u32, c0: u32, r1: u32, c1: u32) -> String {
    let n = crate::sheets::column_name;
    format!("{}{}:{}{}", n(c0), r0 + 1, n(c1), r1 + 1)
}

fn exists(conn: &Connection) -> Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM duckdb_tables() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = '_rf_sheet_labels'",
        [],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

pub(crate) fn rows(conn: &Connection) -> Result<Vec<SheetLabel>> {
    if !exists(conn)? {
        return Ok(Vec::new());
    }
    rows_at(conn, "main._rf_sheet_labels")
}

/// The labels in another place that keeps them (`from`: a quoted name).
pub(crate) fn rows_at(conn: &Connection, from: &str) -> Result<Vec<SheetLabel>> {
    let mut s = conn.prepare(&format!("SELECT sheet, r0, c0, r1, c1, label, mask, source, author, updated_at FROM {from} ORDER BY lower(sheet), r0, c0"))?;
    let r = s.query_map([], |r| {
        let (r0, c0, r1, c1): (i64, i64, i64, i64) = (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
        let (label, mask): (String, String) = (r.get(5)?, r.get(6)?);
        let (r0, c0, r1, c1) = (r0.max(0) as u32, c0.max(0) as u32, r1.max(0) as u32, c1.max(0) as u32);
        Ok(SheetLabel {
            sheet: r.get(0)?,
            range: a1(r0, c0, r1, c1),
            r0,
            c0,
            r1,
            c1,
            label: Label::parse(&label).unwrap_or(Label::Restricted),
            mask: Mask::parse(&mask).unwrap_or(Mask::Null),
            source: r.get(7)?,
            author: r.get(8)?,
            updated_at: r.get::<_, i64>(9)?.max(0) as u64,
        })
    })?;
    Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
}

/// The highest label among `labels` (`internal` when none).
pub fn highest(labels: &[(Label, Mask)]) -> Option<(Label, Mask)> {
    labels.iter().copied().filter(|(l, _)| *l > Label::Internal).max_by_key(|(l, _)| *l)
}

impl Workbook {
    pub fn sheet_labels(&self) -> Result<Vec<SheetLabel>> {
        rows(&self.conn)
    }

    /// Label `sheet` (by name) from (r0, c0) to (r1, c1) with `label` and `mask`. `salt` makes
    /// the masking key the first time (see `labels.rs`). Labelling `internal` with the NULL mask
    /// clears the range. Inside the caller's transaction when there is one.
    #[allow(clippy::too_many_arguments)]
    pub fn label_sheet_range(&mut self, sheet: &str, area: (u32, u32, u32, u32), label: Label, mask: Mask, source: &str, author: &str, salt: &str) -> Result<()> {
        let (r0, c0, r1, c1) = (area.0.min(area.2), area.1.min(area.3), area.0.max(area.2), area.1.max(area.3));
        let name = self.sheets().list().into_iter().find(|i| i.name.eq_ignore_ascii_case(sheet)).map(|i| i.name).ok_or_else(|| anyhow!("there is no sheet named {sheet:?}"))?;
        if source.chars().count() > 200 {
            bail!("say where a label came from in at most 200 characters");
        }
        let (source, author, salt) = (source.to_string(), author.to_string(), salt.to_string());
        let run = move |wb: &mut Workbook| -> Result<()> {
            wb.conn.execute_batch(DDL)?;
            if storage::meta_get(&wb.conn, crate::labels::SALT_KEY)?.is_none() && salt.len() >= 32 {
                storage::meta_set(&wb.conn, crate::labels::SALT_KEY, &salt)?;
            }
            // The new range replaces what it covers whole.
            wb.conn.execute(
                "DELETE FROM _rf_sheet_labels WHERE sheet = ? AND r0 >= ? AND c0 >= ? AND r1 <= ? AND c1 <= ?",
                params![name, r0 as i64, c0 as i64, r1 as i64, c1 as i64],
            )?;
            if !(label == Label::Internal && mask == Mask::Null) {
                let n: i64 = wb.conn.query_row("SELECT count(*) FROM _rf_sheet_labels", [], |r| r.get(0))?;
                if n as usize >= MAX_RANGES {
                    bail!("a workbook keeps at most {MAX_RANGES} labelled sheet ranges");
                }
                wb.conn.execute(
                    "INSERT INTO _rf_sheet_labels (sheet, r0, c0, r1, c1, label, mask, source, author, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    params![name, r0 as i64, c0 as i64, r1 as i64, c1 as i64, label.as_str(), mask.as_str(), source, author, storage::now_ms() as i64],
                )?;
            }
            wb.label_data_tables()?;
            Ok(())
        };
        if self.in_txn() {
            // Part of a paste, say: an undo of it brings back the labels it replaced.
            let old = self.labels_held()?;
            run(self)?;
            let new = self.labels_held()?;
            self.note_labels(Vec::new(), less(&old, &new), less(&new, &old), Vec::new());
            Ok(())
        } else {
            self.mutating("label_sheet_range", None, |wb| run(wb))
        }
    }

    /// Labels go along with their cells (inside the change that moved them): `moves` in the
    /// order they were made, `names` the sheets before it. A renamed sheet keeps its labels and
    /// a deleted one loses them. What changed is part of the change's step, so undo and redo
    /// put it back. The number of ranges is not limited here: a label is never lost to a limit.
    pub(crate) fn labels_follow(&mut self, names: &[(u32, String)], moves: Vec<LabelMove>) -> Result<()> {
        if self.is_flipping().is_some() {
            return Ok(()); // `labels_flip`
        }
        let now = self.sheets().every_sheet();
        if moves.is_empty() && *names == now {
            return Ok(());
        }
        let old = held(&self.conn, names)?;
        let mut new = old.clone();
        for m in &moves {
            m.apply(&mut new);
        }
        // Plain copies of worked-out values (`labelcarry.rs`).
        for m in &moves {
            let LabelMove::Copy { sheet, source, target, .. } = m else { continue };
            if let Some((label, mask)) = self.label_of_filled(*sheet, source, target)? {
                let author = self.actor_name().unwrap_or_else(|| "someone".into());
                let h = Held { sheet: Some(*sheet), label: SheetLabel { sheet: String::new(), range: String::new(), r0: 0, c0: 0, r1: 0, c1: 0, label, mask, source: "copied from worked-out cells".into(), author, updated_at: storage::now_ms() } }.at(*sheet, target);
                if !new.iter().any(|l| l.covers(&h)) {
                    new.push(h);
                }
            }
        }
        new.retain(|h| h.on(&now));
        if new != old || !old.is_empty() && *names != now {
            keep(&self.conn, &new, &now)?;
        }
        let same = unmoved(&old, &new, &moves);
        crate::labelpast::moved(&self.conn, &moves, without(&old, &new))?;
        self.note_labels(moves, less(&old, &new), less(&new, &old), same);
        Ok(())
    }

    /// The labels as they are, for [`Self::labels_flip`].
    pub(crate) fn labels_held(&self) -> Result<Vec<Held>> {
        held(&self.conn, &self.sheets().every_sheet())
    }

    /// Labels follow an undo or redo of a change that moved cells. `was`: the labels before it.
    /// Those the change moved go back to where they were, those it left alone (`kept`) stay, and
    /// those set since go along with their cells. The lists are rewritten so that the next flip
    /// takes this one back.
    pub(crate) fn labels_flip(&mut self, was: &[Held], moves: &[LabelMove], before: &mut Vec<Held>, after: &mut Vec<Held>, kept: &mut Vec<Held>, undo: bool) -> Result<()> {
        let now = self.sheets().every_sheet();
        let (from, to) = if undo { (&*after, &*before) } else { (&*before, &*after) };
        let (stay, mut new): (Vec<Held>, Vec<Held>) = less(was, from).into_iter().partition(|h| kept.contains(h));
        if undo {
            moves.iter().rev().filter_map(LabelMove::inverse).for_each(|m| m.apply(&mut new));
        } else {
            moves.iter().for_each(|m| m.apply(&mut new));
        }
        new.extend(less(&stay, &new));
        let back = less(to, &new);
        new.extend(back);
        new.retain(|h| h.on(&now));
        if !was.is_empty() || !new.is_empty() {
            keep(&self.conn, &new, &now)?;
        }
        let gone = without(was, &new).into_iter().filter(|h| !moves.is_empty() || !h.on(&now)).collect();
        crate::labelpast::moved(&self.conn, moves, gone)?;
        *kept = unmoved(was, &new, moves);
        let (gone, came) = (less(was, &new), less(&new, was));
        (*before, *after) = if undo { (came, gone) } else { (gone, came) };
        Ok(())
    }
}

/// What moved or copied cells, as labels see it. Sheets are named by their stable id.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "move", rename_all = "snake_case")]
pub(crate) enum LabelMove {
    /// Whole rows or columns were inserted, deleted or (`by`) moved.
    Lines { sheet: u32, rows: bool, at: i32, count: i32, change: Lines },
    /// Cells were inserted or deleted, and others moved (`cellshift.rs`).
    Shift { sheet: u32, area: CellArea, how: crate::CellShift },
    /// Cells were cut and pasted.
    Cells { from: u32, source: CellArea, to: u32, target: CellArea },
    /// Values of `source` are now anywhere in `target`, in the same column (`Along::Rows`),
    /// the same row, or neither: a sort, a fill, a split.
    Copy { sheet: u32, source: CellArea, target: CellArea, along: Along },
    /// A sheet was copied.
    Sheet { from: u32, to: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Lines {
    Inserted,
    Deleted,
    Moved(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Along {
    Rows,
    Columns,
    Both,
}

/// A label with the id of its sheet; `None`: no sheet has its name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Held {
    pub(crate) sheet: Option<u32>,
    pub(crate) label: SheetLabel,
}

impl Held {
    fn area(&self) -> CellArea {
        let l = &self.label;
        CellArea { row: l.r0, column: l.c0, rows: l.r1 - l.r0 + 1, columns: l.c1 - l.c0 + 1 }
    }

    fn at(&self, sheet: u32, a: &CellArea) -> Held {
        let (r1, c1) = (a.row + a.rows - 1, a.column + a.columns - 1);
        Held { sheet: Some(sheet), label: SheetLabel { range: a1(a.row, a.column, r1, c1), r0: a.row, c0: a.column, r1, c1, ..self.label.clone() } }
    }

    /// Whether this is the same label, whatever cells it is on by now.
    pub(crate) fn is_copy_of(&self, other: &Held) -> bool {
        let (a, b) = (&self.label, &other.label);
        (a.label, a.mask, &a.source, &a.author, a.updated_at) == (b.label, b.mask, &b.source, &b.author, b.updated_at)
    }

    pub(crate) fn on(&self, sheets: &[(u32, String)]) -> bool {
        self.sheet.is_none_or(|id| sheets.iter().any(|(s, _)| *s == id))
    }

    /// Whether what `other` hides is hidden by this one as well.
    fn covers(&self, other: &Held) -> bool {
        let (a, b) = (&self.label, &other.label);
        self.sheet == other.sheet && (a.label > b.label || a.label == b.label && a.mask == b.mask) && a.contains(b.r0, b.c0) && a.contains(b.r1, b.c1)
    }
}

/// The labels of `a` that are not in `b`.
fn less(a: &[Held], b: &[Held]) -> Vec<Held> {
    a.iter().filter(|h| !b.contains(h)).cloned().collect()
}

/// The labels of `old` of which nothing is left in `new`, on any cells.
fn without(old: &[Held], new: &[Held]) -> Vec<Held> {
    old.iter().filter(|h| !new.iter().any(|n| n.sheet == h.sheet && n.is_copy_of(h))).cloned().collect()
}

/// The labels in both lists that the moves, or taking them back, could have changed.
fn unmoved(old: &[Held], new: &[Held], moves: &[LabelMove]) -> Vec<Held> {
    let changes = |h: &Held, m: &LabelMove| {
        let mut alone = vec![h.clone()];
        m.apply(&mut alone);
        alone.as_slice() != std::slice::from_ref(h)
    };
    new.iter().filter(|h| old.contains(h) && moves.iter().any(|m| changes(h, m) || m.inverse().is_some_and(|m| changes(h, &m)))).cloned().collect()
}

/// The labels, by the ids of `sheets`. A sheet's name is not kept: it can change.
fn held(conn: &Connection, sheets: &[(u32, String)]) -> Result<Vec<Held>> {
    Ok(held_of(rows(conn)?, sheets))
}

pub(crate) fn held_of(labels: Vec<SheetLabel>, sheets: &[(u32, String)]) -> Vec<Held> {
    let ids: std::collections::HashMap<String, u32> = sheets.iter().map(|(id, name)| (name.to_lowercase(), *id)).collect();
    labels
        .into_iter()
        .map(|mut label| {
            let sheet = ids.get(&label.sheet.to_lowercase()).copied();
            if sheet.is_some() {
                label.sheet.clear();
            }
            Held { sheet, label }
        })
        .collect()
}

/// Store the labels in place of those that are there.
pub(crate) fn keep(conn: &Connection, labels: &[Held], sheets: &[(u32, String)]) -> Result<()> {
    conn.execute_batch(DDL)?;
    conn.execute("DELETE FROM _rf_sheet_labels", [])?;
    let mut s = conn.prepare("INSERT INTO _rf_sheet_labels (sheet, r0, c0, r1, c1, label, mask, source, author, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")?;
    for h in labels {
        let l = &h.label;
        let name = h.sheet.and_then(|id| sheets.iter().find(|(s, _)| *s == id)).map_or(&l.sheet, |(_, name)| name);
        s.execute(params![name, l.r0 as i64, l.c0 as i64, l.r1 as i64, l.c1 as i64, l.label.as_str(), l.mask.as_str(), l.source, l.author, l.updated_at as i64])?;
    }
    Ok(())
}

/// The cells two areas share.
fn shared(a: &CellArea, b: &CellArea) -> Option<CellArea> {
    let (row, column) = (a.row.max(b.row), a.column.max(b.column));
    let (end, right) = ((a.row + a.rows).min(b.row + b.rows), (a.column + a.columns).min(b.column + b.columns));
    (row < end && column < right).then(|| CellArea { row, column, rows: end - row, columns: right - column })
}

/// From the first to the last place the lines of a span are after a block of lines moved.
fn span_moved(start: u32, count: u32, line: &StepLines, by: i32) -> (u32, u32) {
    let (a, b) = (start as i64, start as i64 + count as i64 - 1);
    let (p, q) = (line.at as i64 - 1, line.at as i64 - 1 + line.count as i64);
    // The ends of the parts that move together.
    let cuts = [a, b, p - 1, p, q - 1, q, p + by as i64 - 1, p + by as i64, q + by as i64 - 1, q + by as i64];
    let at: Vec<u32> = cuts.into_iter().filter(|x| (a..=b).contains(x)).filter_map(|x| line_after(x as u32, line)).collect();
    let (first, last) = (at.iter().min().copied().unwrap_or(start), at.iter().max().copied().unwrap_or(b as u32));
    (first, last - first + 1)
}

impl LabelMove {
    pub(crate) fn lines(l: &StepLines) -> LabelMove {
        let change = match l.change {
            LineChange::Inserted => Lines::Inserted,
            LineChange::Deleted => Lines::Deleted,
            LineChange::Moved(by) => Lines::Moved(by),
        };
        LabelMove::Lines { sheet: l.sheet, rows: l.rows, at: l.at, count: l.count, change }
    }

    /// What takes it back, for labels set since. The copies a change made go with it.
    fn inverse(&self) -> Option<LabelMove> {
        Some(match self.clone() {
            LabelMove::Lines { sheet, rows, at, count, change } => {
                let (at, change) = match change {
                    Lines::Inserted => (at, Lines::Deleted),
                    Lines::Deleted => (at, Lines::Inserted),
                    Lines::Moved(by) => (at + by, Lines::Moved(-by)),
                };
                LabelMove::Lines { sheet, rows, at, count, change }
            }
            LabelMove::Shift { sheet, area, how } => LabelMove::Shift { sheet, area, how: how.reversed() },
            LabelMove::Cells { from, source, to, target } => LabelMove::Cells { from: to, source: target, to: from, target: source },
            // A sort: its rows go back to any place in the area.
            LabelMove::Copy { source, target, .. } if source == target => self.clone(),
            LabelMove::Copy { .. } | LabelMove::Sheet { .. } => return None,
        })
    }

    fn apply(&self, labels: &mut Vec<Held>) {
        let mut more: Vec<Held> = Vec::new();
        match self {
            LabelMove::Lines { sheet, rows, at, count, change } => {
                let change = match change {
                    Lines::Inserted => LineChange::Inserted,
                    Lines::Deleted => LineChange::Deleted,
                    Lines::Moved(by) => LineChange::Moved(*by),
                };
                let line = StepLines { sheet: *sheet, rows: *rows, at: *at, count: *count, change };
                labels.retain_mut(|h| {
                    if h.sheet != Some(*sheet) {
                        return true;
                    }
                    let a = h.area();
                    let to = match change {
                        LineChange::Moved(_) if *rows && a.rows >= MAX_ROWS || !*rows && a.columns >= MAX_COLUMNS => Some(a),
                        LineChange::Moved(by) if *rows => {
                            let (row, rows) = span_moved(a.row, a.rows, &line, by);
                            Some(CellArea { row, rows, ..a })
                        }
                        LineChange::Moved(by) => {
                            let (column, columns) = span_moved(a.column, a.columns, &line, by);
                            Some(CellArea { column, columns, ..a })
                        }
                        _ => area_after(&a, &line),
                    };
                    let Some(to) = to.filter(|a| a.rows > 0 && a.columns > 0) else { return false };
                    if to != a {
                        *h = h.at(*sheet, &to);
                    }
                    true
                });
            }
            LabelMove::Shift { sheet, area, how } => {
                let block = crate::cellshift::Block::of(area, *how);
                labels.retain_mut(|h| {
                    if h.sheet != Some(*sheet) {
                        return true;
                    }
                    let a = h.area();
                    let Some(to) = block.label_after(&a) else { return false };
                    if to != a {
                        *h = h.at(*sheet, &to);
                    }
                    true
                });
            }
            LabelMove::Cells { from, source, to, target } => labels.retain(|h| {
                let Some(part) = shared(&h.area(), source).filter(|_| h.sheet == Some(*from)) else { return true };
                more.push(h.at(*to, &CellArea { row: part.row - source.row + target.row, column: part.column - source.column + target.column, ..part }));
                // One that reaches beside the cells that went still covers the others.
                part != h.area()
            }),
            LabelMove::Copy { sheet, source, target, along } => {
                for h in labels.iter().filter(|h| h.sheet == Some(*sheet) && h.label.label > Label::Internal) {
                    let Some(part) = shared(&h.area(), source) else { continue };
                    more.push(h.at(*sheet, &match along {
                        Along::Rows => CellArea { column: part.column, columns: part.columns, ..*target },
                        Along::Columns => CellArea { row: part.row, rows: part.rows, ..*target },
                        Along::Both => *target,
                    }));
                }
            }
            LabelMove::Sheet { from, to } => more.extend(labels.iter().filter(|h| h.sheet == Some(*from)).map(|h| h.at(*to, &h.area()))),
        }
        for h in more {
            if !labels.iter().any(|l| l.covers(&h)) {
                labels.push(h);
            }
        }
    }
}

impl Reader {
    pub fn sheet_labels(&self) -> Result<Vec<SheetLabel>> {
        rows(&self.conn)
    }

    /// The ranges of `sheet` an agent reading up to `max` sees masked.
    pub fn sheet_masks(&self, max: Label, sheet: &str) -> Result<Vec<SheetLabel>> {
        let mut out: Vec<SheetLabel> = rows(&self.conn)?.into_iter().filter(|l| l.label > max && l.sheet.eq_ignore_ascii_case(sheet)).collect();
        // A pivot over masked values shows them, whatever its cells are labelled.
        let id = self.sheets().every_sheet().into_iter().find(|(_, name)| name.eq_ignore_ascii_case(sheet)).map(|(id, _)| id);
        for (_, a) in self.masked_pivots(max)?.into_iter().filter(|(at, _)| Some(*at) == id) {
            let (r1, c1) = (a.row + a.rows - 1, a.column + a.columns - 1);
            out.push(SheetLabel { sheet: sheet.to_string(), range: a1(a.row, a.column, r1, c1), r0: a.row, c0: a.column, r1, c1, label: Label::Restricted, mask: Mask::Null, source: "a pivot table over masked values".into(), author: String::new(), updated_at: 0 });
        }
        Ok(out)
    }

    /// Whether any sheet range of the workbook is masked for an agent reading up to `max`.
    pub fn sheet_ranges_masked(&self, max: Label) -> Result<bool> {
        Ok(rows(&self.conn)?.iter().any(|l| l.label > max) || !self.masked_pivots(max)?.is_empty())
    }

    /// The cells of a block that hold a worked-out value without a formula of their own: those a
    /// formula fills beside its own cell, and the results of data tables.
    pub fn filled_cells(&self, sheet: u32, r0: u32, c0: u32, r1: u32, c1: u32) -> Result<std::collections::HashSet<(u32, u32)>> {
        let mut out = self.sheets().spilled(sheet, r0, c0, r1, c1)?;
        for t in self.data_tables(sheet)? {
            let a = t.results();
            for r in r0.max(a.row)..(r1 + 1).min(a.row + a.rows) {
                out.extend((c0.max(a.column)..(c1 + 1).min(a.column + a.columns)).map(|c| (r, c)));
            }
        }
        Ok(out)
    }

    /// A cell's shown text as an agent sees it under `mask` (the hash is keyed with the
    /// workbook's masking key, read inside the query).
    pub fn mask_cell(&self, mask: Mask, text: &str) -> Result<Value> {
        Ok(match mask {
            Mask::Null => Value::Null,
            Mask::Last4 => {
                let n = text.chars().count();
                Value::String(if n <= 4 { "****".into() } else { format!("****{}", text.chars().skip(n - 4).collect::<String>()) })
            }
            Mask::Hash => {
                let h: Option<String> = self.conn.query_row(
                    &format!("SELECT left(sha256((SELECT value FROM main._rf_meta WHERE key = '{}') || ':' || ?), 16)", crate::labels::SALT_KEY),
                    params![text],
                    |r| r.get(0),
                )?;
                h.map(Value::String).unwrap_or(Value::Null)
            }
        })
    }

    /// Mask the cells of a block read from `sheet` at (row0, col0) for an agent reading up to
    /// `max`; returns whether anything was masked.
    pub fn mask_sheet_block(&self, max: Label, sheet: &str, row0: u32, col0: u32, rows: &mut [Vec<Value>]) -> Result<bool> {
        let masks = self.sheet_masks(max, sheet)?;
        if masks.is_empty() {
            return Ok(false);
        }
        let mut any = false;
        for (i, row) in rows.iter_mut().enumerate() {
            for (j, v) in row.iter_mut().enumerate() {
                let (r, c) = (row0 + i as u32, col0 + j as u32);
                if let Some(m) = masks.iter().filter(|l| l.contains(r, c)).max_by_key(|l| l.label) {
                    if !v.is_null() {
                        let text = v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
                        *v = self.mask_cell(m.mask, &text)?;
                    }
                    any = true;
                }
            }
        }
        Ok(any)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_answer_by_cell_and_the_highest_label_wins() {
        let l = SheetLabel { sheet: "S".into(), range: a1(1, 1, 3, 2), r0: 1, c0: 1, r1: 3, c1: 2, label: Label::Confidential, mask: Mask::Hash, source: String::new(), author: String::new(), updated_at: 0 };
        assert_eq!(l.range, "B2:C4");
        assert!(l.contains(1, 1) && l.contains(3, 2) && !l.contains(0, 1) && !l.contains(1, 3));
        assert!(l.meets(0, 0, 1, 1) && !l.meets(4, 0, 9, 9));
        assert_eq!(highest(&[(Label::Internal, Mask::Null), (Label::Restricted, Mask::Null), (Label::Confidential, Mask::Hash)]), Some((Label::Restricted, Mask::Null)));
        assert_eq!(highest(&[(Label::Public, Mask::Null)]), None);
    }
}
