//! Labels when older contents come back (`versions.rs`).
//!
//! A label set today is not in a version saved yesterday. The version may hold the same values
//! under another name or in other cells: a column or a Table was renamed since, or cells moved.
//! So the workbook remembers when that last happened, for each Table and each sheet, and which
//! labels went away with a sheet or with cells. Contents of an earlier time come back only when
//! every label of today is known to cover the same values there. Otherwise the restore is
//! refused, and says which label is in the way.
//!
//! What is remembered is names, places and revisions, never values.

use std::collections::BTreeMap;

use anyhow::{bail, Result};
use duckdb::Connection;
use serde::{Deserialize, Serialize};

use crate::labels::{ColumnLabel, Label, Mask};
use crate::sheetlabels::{Along, Held, LabelMove};
use crate::storage;
use crate::workbook::Workbook;

const KEY: &str = "label_places";
/// Labels that went away and are remembered one by one. With more, the oldest are not, and all
/// sheets count as changed.
const MOST_LOST: usize = 2_000;

/// Since when names and places are what they are (revisions).
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Places {
    /// A Table (lower case) that got its name, or whose columns got theirs.
    tables: BTreeMap<String, u64>,
    /// A sheet, by its stable id, on which cells moved.
    moved: BTreeMap<u32, u64>,
    /// A sheet that cells came to from elsewhere.
    came: BTreeMap<u32, u64>,
    /// All sheets were replaced by others.
    all: u64,
    /// Labels that went away with their cells.
    lost: Vec<(u64, Held)>,
    /// Labels that went away with their Table.
    columns: Vec<(u64, ColumnLabel)>,
    /// Restores: when, and the revision whose contents came back.
    restores: Vec<(u64, u64)>,
}

impl Places {
    fn of(conn: &Connection) -> Result<Places> {
        // One that cannot be read must not pass for "nothing moved".
        Ok(storage::meta_get(conn, KEY)?.map(|s| serde_json::from_str(&s)).transpose()?.unwrap_or_default())
    }

    /// The earliest revision whose names and places the contents of now, or those of `revision`,
    /// may have: contents that came back brought older ones.
    fn since(&self, revision: u64) -> u64 {
        let mut low = revision;
        while let Some((_, r)) = self.restores.iter().find(|(n, r)| *n > low && *r < low) {
            low = *r;
        }
        low
    }
}

fn change(conn: &Connection, f: impl FnOnce(&mut Places, u64)) -> Result<()> {
    let mut p = Places::of(conn)?;
    f(&mut p, storage::revision(conn)? + 1);
    if p.lost.len() > MOST_LOST {
        p.lost.drain(..p.lost.len() - MOST_LOST);
        p.all = storage::revision(conn)? + 1;
    }
    storage::meta_set(conn, KEY, &serde_json::to_string(&p)?)
}

/// When cells last moved on each sheet, by its id, and since when that is noted: 0 when it is not
/// known.
pub(crate) fn last_moved(conn: &Connection) -> Result<(u64, BTreeMap<u32, u64>)> {
    Places::of(conn).map(|p| (p.all, p.moved))
}

/// These Tables, or columns of them, have other names than before this change, or their values
/// were cells before it.
pub(crate) fn renamed(conn: &Connection, tables: &[&str]) -> Result<()> {
    change(conn, |p, now| tables.iter().for_each(|t| { p.tables.insert(t.to_lowercase(), now); }))
}

/// Values that were no cells of this sheet before are now.
pub(crate) fn arrived(conn: &Connection, sheet: u32) -> Result<()> {
    change(conn, |p, now| { p.came.insert(sheet, now); })
}

/// All sheets were replaced.
pub(crate) fn replaced(conn: &Connection) -> Result<()> {
    change(conn, |p, now| p.all = now)
}

/// Cells moved, and these labels went away with theirs.
pub(crate) fn moved(conn: &Connection, moves: &[LabelMove], lost: Vec<Held>) -> Result<()> {
    let stays = |m: &LabelMove| match m {
        // A fill copies; the values it read stay where they are. A sort moves them.
        LabelMove::Copy { source, target, along, .. } => source != target && *along != Along::Both,
        _ => false,
    };
    if lost.is_empty() && moves.iter().all(stays) {
        return Ok(());
    }
    change(conn, |p, now| {
        for m in moves.iter().filter(|m| !stays(m)) {
            match m {
                LabelMove::Lines { sheet, .. } | LabelMove::Shift { sheet, .. } | LabelMove::Copy { sheet, .. } => { p.moved.insert(*sheet, now); }
                LabelMove::Cells { from, to, .. } => {
                    p.moved.insert(*from, now);
                    p.moved.insert(*to, now);
                    if from != to {
                        p.came.insert(*to, now);
                    }
                }
                LabelMove::Sheet { to, .. } => { p.came.insert(*to, now); }
            }
        }
        for h in lost {
            p.lost.retain(|(_, l)| *l != h);
            p.lost.push((now, h));
        }
    })
}

/// The labels that values of a sheet that is gone may have had: its own, and those of Tables
/// deleted since.
pub(crate) fn lost_with(conn: &Connection, sheet: u32) -> Result<Vec<(Label, Mask)>> {
    let p = Places::of(conn)?;
    let cells = p.lost.iter().filter(|(_, h)| h.sheet == Some(sheet)).map(|(_, h)| (h.label.label, h.label.mask));
    Ok(cells.chain(p.columns.iter().map(|(_, l)| (l.label, l.mask))).collect())
}

/// A Table was deleted, and these labels with it.
pub(crate) fn table_gone(conn: &Connection, labels: Vec<ColumnLabel>) -> Result<()> {
    change(conn, |p, now| p.columns.extend(labels.into_iter().map(|l| (now, l))))
}

/// The latest restore: its revision, and the one whose contents came back.
pub(crate) fn last_restore(conn: &Connection) -> Result<Option<(u64, u64)>> {
    Ok(Places::of(conn)?.restores.last().copied())
}

/// The revision whose contents the latest restore replaced.
pub(crate) fn before_restore(conn: &Connection) -> Result<u64> {
    Ok(Places::of(conn)?.restores.last().map_or(0, |(n, _)| n.saturating_sub(1)))
}

/// The labels of now, taken before other contents come.
pub(crate) struct Today {
    columns: Vec<ColumnLabel>,
    cells: Vec<Held>,
}

const HOW: &str = "Nothing was restored. Open the version and copy what you need, or take that label off first";

impl Workbook {
    pub(crate) fn labels_today(&self) -> Result<Today> {
        Ok(Today { columns: crate::labels::rows(&self.conn)?, cells: self.labels_held()? })
    }

    /// The contents of `revision` are in place, and had the labels `columns` and `cells`: put
    /// those together with the ones of today, or refuse.
    pub(crate) fn labels_restored(&mut self, today: Today, columns: Vec<ColumnLabel>, cells: Vec<crate::sheetlabels::SheetLabel>, revision: u64) -> Result<()> {
        let places = Places::of(&self.conn)?;
        let low = places.since(revision);
        let later = |at: Option<&u64>| at.is_some_and(|r| *r > low);
        let matters = |l: Label| l > Label::Internal;

        // A label the version has as well covers there what it covers now. Labels set in one
        // change have one time, and all of them were in the version.
        let same = |a: &ColumnLabel, b: &ColumnLabel| (a.label, a.mask, &a.author, a.updated_at) == (b.label, b.mask, &b.author, b.updated_at);
        // Those of Tables deleted since come back with them.
        let gone: Vec<&ColumnLabel> = places.columns.iter().filter(|(at, l)| *at > low && !today.columns.contains(l)).map(|(_, l)| l).collect();
        for l in today.columns.iter().chain(gone.iter().copied()).filter(|l| matters(l.label) && !columns.iter().any(|c| same(c, l))) {
            if later(places.tables.get(&l.table.to_lowercase())) {
                bail!("The column {:?} of {:?} was labelled {} after this version was saved, and the Table or a column of it had another name then, so its values could come back unmasked. {HOW}", l.column, l.table, l.label.as_str());
            }
        }
        let tables = storage::user_tables(&self.conn)?;
        let back = gone.into_iter().filter(|l| !columns.contains(l) && tables.iter().any(|t| t.eq_ignore_ascii_case(&l.table)));
        for c in columns.iter().chain(back) {
            // Beside one of today with that name: the strictest counts.
            if !today.columns.contains(c) {
                crate::labels::add(&self.conn, c)?;
            }
        }

        let now = self.sheets().every_sheet();
        let theirs = crate::sheetlabels::held_of(cells, &now);
        let had = |h: &Held| theirs.iter().any(|t| t.is_copy_of(h));
        let name = |h: &Held| match h.sheet.and_then(|id| name_of(&now, id)) {
            Some(n) => format!("{n}!{}", h.label.range),
            None => format!("{}!{}", h.label.sheet, h.label.range),
        };
        let mut all = theirs.clone();
        for h in today.cells.iter().filter(|h| !had(h)) {
            if matters(h.label.label) {
                let (there, came) = match h.sheet {
                    Some(id) => (now.iter().any(|(s, _)| *s == id), later(places.came.get(&id))),
                    None => (false, true),
                };
                let moved = there && later(h.sheet.and_then(|id| places.moved.get(&id)));
                if places.all > low || came || moved {
                    bail!("The cells {} were labelled {} after this version was saved, and cells moved since, so their values could come back unmasked. {HOW}", name(h), h.label.label.as_str());
                }
            }
            if h.on(&now) {
                all.push(h.clone());
            }
        }
        for (_, h) in places.lost.iter().filter(|(at, h)| *at > low && matters(h.label.label) && !had(h) && !today.cells.iter().any(|t| t.is_copy_of(h))) {
            if h.on(&now) {
                bail!("The cells {} were labelled {} after this version was saved and deleted later, so their values could come back unmasked. Nothing was restored. Open the version and copy what you need", name(h), h.label.label.as_str());
            }
        }
        if !all.is_empty() || !today.cells.is_empty() {
            crate::sheetlabels::keep(&self.conn, &all, &now)?;
        }
        change(&self.conn, |p, at| p.restores.push((at, revision)))
    }
}

fn name_of(sheets: &[(u32, String)], id: u32) -> Option<&str> {
    sheets.iter().find(|(s, _)| *s == id).map(|(_, n)| n.as_str())
}

/// The strictest of two labels of one column: a rename can leave two.
pub(crate) fn stricter(a: (Label, Mask), b: (Label, Mask)) -> (Label, Mask) {
    (a.0.max(b.0), if a.1 == b.1 { a.1 } else { Mask::Null })
}
