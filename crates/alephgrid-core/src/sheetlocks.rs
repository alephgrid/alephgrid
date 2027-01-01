//! Locked cells and locked sheets. A lock holds for everyone, its owner included, until it is
//! taken off: it is checked where the sheet engine's changes and the changes to Tables are
//! stored, so no way of writing (typing, a paste, SQL, an agent, an approved change, an undo)
//! goes around it. Who may set and take off locks is the server's to say.

use std::collections::btree_map::Entry;
use std::collections::BTreeMap;

use anyhow::{bail, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use ironcalc::base::{LineChange, StepLines};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::cellshift::Block;
use crate::sheetfollow::{area_after, follow_areas, SheetThing};
use crate::sheetrules::inside;
use crate::sheets::{column_name, CellArea, MAX_COLUMNS, MAX_ROWS};
use crate::workbook::Workbook;
use crate::{storage, Reader};

/// What is locked on a sheet.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(default)]
pub struct SheetLocks {
    /// The whole sheet: its cells, its rows and columns, and the records of its Tables.
    pub sheet: bool,
    /// Cells of a locked sheet that stay open.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<CellArea>>")]
    pub open: Vec<CellArea>,
    /// Locked cells of a sheet that is not.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<LockedCells>>")]
    pub ranges: Vec<LockedCells>,
    /// What stays allowed on a locked sheet besides typing in its open cells.
    pub allow: SheetAllowed,
    /// Cells of a locked sheet that some people may change.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<EditableCells>>")]
    pub editable: Vec<EditableCells>,
    /// Cells whose formulas people who only read, and agents, do not see while the sheet is locked.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<CellArea>>")]
    pub hidden: Vec<CellArea>,
    /// Whether an editor may take the lock off with a password.
    pub has_password: bool,
    /// What checks that password; never sent to a client.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(skip)]
    pub password: Option<SheetPassword>,
}

/// What may be done on a locked sheet. As it stands for locks set before there was a choice.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(default)]
pub struct SheetAllowed {
    pub select_locked: bool,
    pub select_open: bool,
    pub format_cells: bool,
    pub format_columns: bool,
    pub format_rows: bool,
    pub insert_columns: bool,
    pub insert_rows: bool,
    pub delete_columns: bool,
    pub delete_rows: bool,
    pub sort: bool,
    pub filter: bool,
    /// Pictures, shapes, charts, notes and slicers.
    pub objects: bool,
}

impl Default for SheetAllowed {
    fn default() -> Self {
        SheetAllowed {
            select_locked: true,
            select_open: true,
            format_cells: false,
            format_columns: true,
            format_rows: true,
            insert_columns: false,
            insert_rows: false,
            delete_columns: false,
            delete_rows: false,
            sort: true,
            filter: true,
            objects: false,
        }
    }
}

/// Cells of a locked sheet that the named people, or everyone with a named role, may change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct EditableCells {
    pub area: CellArea,
    /// Ids of people.
    #[serde(default)]
    pub people: Vec<String>,
    /// `editor`: everyone who may change the workbook.
    #[serde(default)]
    pub roles: Vec<String>,
}

/// The password of a locked sheet. It is there for other spreadsheets: the file format keeps a
/// salted hash that anyone with the file can attack, so it is no security boundary.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SheetPassword {
    /// The server's keyed hash; absent for a lock that came with a file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keyed: Option<String>,
    /// As written to an XLSX file: algorithm, salt and hash (base64), rounds.
    pub algorithm: String,
    pub salt: String,
    pub hash: String,
    pub rounds: u32,
}

/// Most rounds taken from a file: checking a password must stay cheap.
const MAX_ROUNDS: u32 = 1_000_000;

impl SheetPassword {
    pub fn new(password: &str, salt: &[u8], keyed: String) -> SheetPassword {
        let mut p = SheetPassword { keyed: Some(keyed), algorithm: "SHA-512".into(), salt: B64.encode(salt), hash: String::new(), rounds: 100_000 };
        p.hash = p.hashed(password).unwrap_or_default();
        p
    }

    /// The hash of `password` as the file format defines it.
    fn hashed(&self, password: &str) -> Option<String> {
        use sha2::{Digest, Sha256, Sha512};
        fn rounds<D: Digest>(salt: &[u8], text: &[u8], n: u32) -> Vec<u8> {
            let mut h = D::new().chain_update(salt).chain_update(text).finalize();
            for i in 0..n {
                h = D::new().chain_update(&h).chain_update(i.to_le_bytes()).finalize();
            }
            h.to_vec()
        }
        let salt = B64.decode(&self.salt).ok()?;
        let text: Vec<u8> = password.encode_utf16().flat_map(u16::to_le_bytes).collect();
        Some(B64.encode(match self.algorithm.as_str() {
            "SHA-512" => rounds::<Sha512>(&salt, &text, self.rounds),
            "SHA-256" => rounds::<Sha256>(&salt, &text, self.rounds),
            _ => return None,
        }))
    }

    /// Whether `password` is the one a file was locked with.
    pub fn opens(&self, password: &str) -> bool {
        !self.hash.is_empty() && self.hashed(password).is_some_and(|h| {
            h.len() == self.hash.len() && h.bytes().zip(self.hash.bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0
        })
    }

    /// A password read from a file, when it is one that can be checked.
    pub(crate) fn from_file(algorithm: &str, salt: &str, hash: &str, rounds: u32) -> Option<SheetPassword> {
        (matches!(algorithm, "SHA-512" | "SHA-256") && rounds <= MAX_ROUNDS && salt.len() <= 1000 && hash.len() <= 200 && B64.decode(salt).is_ok())
            .then(|| SheetPassword { keyed: None, algorithm: algorithm.into(), salt: salt.into(), hash: hash.into(), rounds })
    }
}

/// Who makes a change, as far as locks ask.
#[derive(Debug, Clone, Default)]
pub(crate) struct Writer {
    pub id: Option<String>,
    pub role: Option<String>,
}

impl EditableCells {
    fn by(&self, who: &Writer) -> bool {
        who.id.as_ref().is_some_and(|id| self.people.contains(id)) || who.role.as_ref().is_some_and(|r| self.roles.contains(r))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct LockedCells {
    pub area: CellArea,
    /// Why, for whoever runs into it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
}

/// The locks of one sheet, by its position.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct LockedSheet {
    pub sheet: u32,
    pub locks: SheetLocks,
}

/// Most ranges of each kind on a sheet.
const MAX_RANGES: usize = 200;

impl SheetThing for SheetLocks {
    const KEY: &'static str = "sheet_locks";
    const NAME: &'static str = "locks";
    fn follow(&mut self, line: &StepLines) -> bool {
        follow_areas(&mut self.open, line, |a| a) | follow_areas(&mut self.ranges, line, |r| &mut r.area) | follow_areas(&mut self.editable, line, |r| &mut r.area) | follow_areas(&mut self.hidden, line, |a| a)
    }
}

impl SheetLocks {
    /// The name of the setting that holds the locks of a sheet.
    pub(crate) fn key(sheet_id: u32) -> String {
        format!("{}:{sheet_id}", <SheetLocks as SheetThing>::KEY)
    }

    fn any(&self) -> bool {
        self.sheet || !self.ranges.is_empty()
    }

    /// Why this cell cannot be written, if so. `name` says how to call locked cells.
    fn refuses(&self, row: u32, column: u32, content: bool, who: &Writer, name: impl Fn(&CellArea) -> String) -> Option<String> {
        if self.sheet {
            if !content && self.allow.format_cells || self.editable.iter().any(|e| inside(&e.area, row, column) && e.by(who)) {
                return None;
            }
            return (!self.open.iter().any(|a| inside(a, row, column))).then(|| "the sheet is locked".to_string());
        }
        let r = self.ranges.iter().find(|r| inside(&r.area, row, column))?;
        Some(format!("{} is locked{}", name(&r.area), r.note.as_ref().map(|n| format!(" ({n})")).unwrap_or_default()))
    }

    /// Why these cells cannot be inserted or deleted, if so. Locked cells go along as a whole;
    /// they are neither deleted nor pulled apart.
    fn refuses_block(&self, block: &Block) -> Option<String> {
        if self.sheet {
            return Some("the sheet is locked".to_string());
        }
        let hit = self.ranges.iter().find(|r| block.cuts(&r.area) || block.area_after(&r.area).is_none())?;
        Some(format!("{} is locked", crate::xlsxparts::area_ref(&hit.area)))
    }

    pub(crate) fn follow_block(&mut self, block: &Block) {
        block.follow(&mut self.open, |a| a);
        block.follow(&mut self.ranges, |r| &mut r.area);
        block.follow(&mut self.editable, |r| &mut r.area);
        block.follow(&mut self.hidden, |a| a);
    }

    /// Why these rows or columns cannot be moved, if so.
    fn refuses_lines(&self, line: &StepLines, name: impl Fn(&CellArea) -> String) -> Option<String> {
        if self.sheet {
            let may = match (line.change, line.rows) {
                (LineChange::Inserted, true) => self.allow.insert_rows,
                (LineChange::Inserted, false) => self.allow.insert_columns,
                (LineChange::Deleted, true) => self.allow.delete_rows,
                (LineChange::Deleted, false) => self.allow.delete_columns,
                (LineChange::Moved(_), _) => false,
            };
            return (!may).then(|| "the sheet is locked".to_string());
        }
        let (at, n) = (line.at as u32 - 1, line.count as u32);
        let hit = self.ranges.iter().find(|r| {
            let (start, count) = if line.rows { (r.area.row, r.area.rows) } else { (r.area.column, r.area.columns) };
            match line.change {
                // Beside the locked cells they only move along; between them they are pulled apart.
                LineChange::Inserted => at > start && at < start + count,
                LineChange::Deleted | LineChange::Moved(_) => at < start + count && start < at + n,
            }
        })?;
        Some(format!("{} is locked", name(&hit.area)))
    }
}

/// What takes `line` back.
fn reversed(line: &StepLines) -> StepLines {
    let (at, change) = match line.change {
        LineChange::Inserted => (line.at, LineChange::Deleted),
        LineChange::Deleted => (line.at, LineChange::Inserted),
        LineChange::Moved(by) => (line.at + by, LineChange::Moved(-by)),
    };
    StepLines { at, change, ..*line }
}

/// The locks while a change is checked piece by piece: each piece names its cells where they
/// are once the pieces before it are done, so the locks go along.
#[derive(Default)]
struct Held {
    /// By sheet id, as read so far; `None`: the sheet has no locks.
    locks: BTreeMap<u32, Option<SheetLocks>>,
    /// The rows and columns moved so far.
    lines: Vec<StepLines>,
}

impl Held {
    fn of(&mut self, conn: &duckdb::Connection, sheet: u32) -> Result<Option<&SheetLocks>> {
        if let Entry::Vacant(e) = self.locks.entry(sheet) {
            e.insert(stored(conn, sheet)?.filter(SheetLocks::any));
        }
        Ok(self.locks.get(&sheet).and_then(Option::as_ref))
    }

    fn follow(&mut self, line: &StepLines) {
        if let Some(Some(locks)) = self.locks.get_mut(&line.sheet) {
            locks.follow(line);
        }
        self.lines.push(*line);
    }
}

/// `area` of a sheet where it was before `lines`: where people see it when the change is refused.
fn before(lines: &[StepLines], sheet: u32, area: &CellArea) -> CellArea {
    lines.iter().rev().filter(|l| l.sheet == sheet).try_fold(*area, |a, l| area_after(&a, &reversed(l))).unwrap_or(*area)
}

const UNLOCK: &str = "An owner of the workbook can unlock it.";

fn stored(conn: &duckdb::Connection, sheet_id: u32) -> Result<Option<SheetLocks>> {
    Ok(storage::meta_get(conn, &format!("{}:{sheet_id}", SheetLocks::KEY))?.map(|v| serde_json::from_str(&v)).transpose()?)
}

/// What a client is told: that there is a password, never what checks it.
fn told(mut locks: SheetLocks) -> SheetLocks {
    locks.has_password = locks.password.take().is_some();
    locks
}

impl Workbook {
    /// Run the changes `f` makes as someone with `role`: ranges of a locked sheet may be open to it.
    pub fn with_role<T>(&mut self, role: &str, f: impl FnOnce(&mut Self) -> T) -> T {
        let before = self.role.replace(role.to_string());
        let out = f(self);
        self.role = before;
        out
    }

    /// Who the locks see. Ranges open to a person are not open to an agent acting for them.
    fn lock_writer(&self) -> Writer {
        if self.by_an_agent() {
            return Writer::default();
        }
        Writer { id: self.actor_name().and_then(|a| a.strip_prefix("user:").map(str::to_string)), role: self.role.clone() }
    }

    /// Whether `password` takes the lock of a sheet off. `keyed` is its hash under the server's key.
    pub fn sheet_password_opens(&self, sheet: u32, password: &str, keyed: &str) -> Result<bool> {
        Ok(match self.sheet_locks(sheet)?.password {
            // A copy of the workbook has other keys: the file's hash still answers.
            Some(p) => p.keyed.as_deref() == Some(keyed) || p.opens(password),
            None => false,
        })
    }

    pub fn sheet_locks(&self, sheet: u32) -> Result<SheetLocks> {
        self.thing(sheet)
    }

    /// Whether a locked sheet hides formulas from those who only read.
    pub fn has_hidden_formulas(&self) -> Result<bool> {
        // The sheets are let go before the loop, which asks for them again.
        let sheets = self.sheets().list();
        for s in sheets {
            let l = self.sheet_locks(s.index)?;
            if l.sheet && !l.hidden.is_empty() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Replace the locks of a sheet.
    pub fn set_sheet_locks(&mut self, sheet: u32, locks: SheetLocks) -> Result<()> {
        // A client says whether the password stays; what checks it is not the client's to give back.
        let mut locks = locks;
        if locks.password.is_none() && locks.has_password && locks.sheet {
            locks.password = self.sheet_locks(sheet)?.password;
        }
        if !locks.sheet {
            locks.password = None;
        }
        locks.has_password = false;
        if locks.editable.iter().any(|e| e.people.is_empty() && e.roles.is_empty() || e.people.len() > 100 || e.roles.iter().any(|r| r != "editor")) {
            bail!("name who may change these cells: people, or everyone who edits");
        }
        if locks.open.len() > MAX_RANGES || locks.ranges.len() > MAX_RANGES || locks.editable.len() > MAX_RANGES || locks.hidden.len() > MAX_RANGES {
            bail!("a sheet takes at most {MAX_RANGES} locked ranges");
        }
        let tables = self.sheet_tables(Some(sheet))?;
        for a in locks.open.iter().chain(locks.ranges.iter().map(|r| &r.area)).chain(locks.editable.iter().map(|r| &r.area)).chain(&locks.hidden) {
            if a.rows == 0 || a.columns == 0 || a.row.saturating_add(a.rows) > MAX_ROWS || a.column.saturating_add(a.columns) > MAX_COLUMNS {
                bail!("the cells to lock are outside the sheet");
            }
            if let Some(t) = tables.iter().find(|t| a.column < t.column + t.shown_columns().len() as u32 && t.column < a.column + a.columns) {
                bail!("{} holds columns of the table {}: lock the whole sheet to lock a table", crate::xlsxparts::area_ref(a), t.table);
            }
        }
        if locks.ranges.iter().filter_map(|r| r.note.as_ref()).any(|n| n.chars().count() > 200) {
            bail!("the reason for a lock takes at most 200 characters");
        }
        // Whoever may undo a step is not always who may unlock.
        self.mutating(SheetLocks::KEY, None, |wb| {
            wb.put_thing(sheet, &locks)?;
            wb.block_step("locks are set and taken off in Locked cells");
            wb.told_formulas_follow()
        })
    }

    /// Work out again the cells that tell the formula of another, for the locks of now.
    pub(crate) fn told_formulas_follow(&mut self) -> Result<()> {
        let hidden = hidden_formulas(&self.conn)?;
        let changed = self.sheets().set_hidden_formulas(hidden);
        if changed {
            self.sheet_epoch += 1;
            self.derived_sheets = true;
            self.save_sheets()?;
        }
        Ok(())
    }

    /// Refuse a change of what is kept beside the cells of a locked sheet.
    pub(crate) fn expect_unlocked(&self, sheet: u32) -> Result<()> {
        if self.sheet_locks(sheet)?.sheet {
            bail!("{}: the sheet is locked; nothing was changed. {UNLOCK}", self.sheets().name_of(sheet)?);
        }
        Ok(())
    }

    /// [`Self::expect_unlocked`] for a sheet by its id, hidden or not. One that is not there is refused.
    pub(crate) fn expect_unlocked_by_id(&self, id: u32) -> Result<()> {
        let sheet = self.sheets().every_sheet().into_iter().find(|s| s.0 == id);
        let Some((_, name)) = sheet else { bail!("the sheet was not found, so its locks are not known; nothing was changed") };
        if stored(&self.conn, id)?.is_some_and(|l| l.sheet) {
            bail!("{name}: the sheet is locked; nothing was changed. {UNLOCK}");
        }
        Ok(())
    }

    /// [`Self::expect_unlocked`] for pictures, shapes, charts, notes and slicers.
    pub(crate) fn expect_objects_open(&self, sheet: u32) -> Result<()> {
        if self.sheet_locks(sheet)?.allow.objects {
            return Ok(());
        }
        self.expect_unlocked(sheet)
    }

    /// Refuse to sort a locked sheet that does not allow it.
    pub fn expect_sortable(&self, sheet: u32) -> Result<()> {
        if self.sheet_locks(sheet)?.allow.sort {
            return Ok(());
        }
        self.expect_unlocked(sheet)
    }

    /// Refuse to fill `area` when some of its cells are locked.
    pub(crate) fn expect_open(&self, sheet: u32, area: &CellArea) -> Result<()> {
        let locks = self.sheet_locks(sheet)?;
        let meets = |a: &CellArea| a.row < area.row + area.rows && area.row < a.row + a.rows && a.column < area.column + area.columns && area.column < a.column + a.columns;
        if let Some(r) = locks.ranges.iter().find(|r| !locks.sheet && meets(&r.area)) {
            bail!("{} is locked; nothing was changed. {UNLOCK}", crate::xlsxparts::area_ref(&r.area));
        }
        Ok(())
    }

    /// Deleting the last sheet leaves no sheets at all, and no diffs to go by (see
    /// [`Self::check_locks`]): refused while any sheet that was there holds a lock.
    pub(crate) fn check_locks_of_all(&self) -> Result<()> {
        if self.sheets().list().is_empty() && any_locks(&self.conn)? {
            bail!("the sheet holds locked cells and cannot be deleted. {UNLOCK}");
        }
        Ok(())
    }

    /// Refuse what the sheet engine just did when a lock stands against it. The positions are
    /// those from before rows or columns moved, so this runs before the locks follow them.
    pub(crate) fn check_locks(&self, diffs: &ironcalc::base::StepDiffs, lines: &[StepLines]) -> Result<()> {
        if self.is_shifting() || !any_locks(&self.conn)? {
            return Ok(());
        }
        let there = self.sheets().sheet_ids();
        let gone: Vec<u32> = diffs.footprint().tabs.into_iter().filter(|id| !there.contains(id)).collect();
        self.refuse_sizes(&diffs.sizes())?;
        self.refuse_held(&mut Held::default(), &diffs.cells(), lines, &gone)
    }

    /// Refuse new widths, heights or hidden lines on a locked sheet that keeps them.
    fn refuse_sizes(&self, sizes: &[(u32, bool)]) -> Result<()> {
        for (sheet, rows) in sizes {
            let Some(l) = stored(&self.conn, *sheet)?.filter(|l| l.sheet) else { continue };
            // A filter hides rows.
            if !(if *rows { l.allow.format_rows || l.allow.filter } else { l.allow.format_columns }) {
                bail!("{}: the sheet is locked; nothing was changed. {UNLOCK}", self.sheet_called(*sheet));
            }
        }
        Ok(())
    }

    /// [`Self::check_locks`] for cells that are inserted or deleted, by the id of their sheet.
    pub(crate) fn check_locks_of_shift(&self, sheet: u32, block: &Block) -> Result<()> {
        self.refuse_block(&mut Held::default(), sheet, block)
    }

    fn refuse_block(&self, held: &mut Held, sheet: u32, block: &Block) -> Result<()> {
        if let Some(why) = held.of(&self.conn, sheet)?.and_then(|l| l.refuses_block(block)) {
            bail!("{}: {why}; nothing was changed. {UNLOCK}", self.sheet_called(sheet));
        }
        if let Some(Some(locks)) = held.locks.get_mut(&sheet) {
            locks.follow_block(block);
        }
        Ok(())
    }

    /// Whoever can change cells may see the names of hidden sheets too.
    fn sheet_called(&self, id: u32) -> String {
        self.sheets().every_sheet().into_iter().find(|s| s.0 == id).map_or_else(|| "the sheet".into(), |s| s.1)
    }

    /// [`Self::check_locks`] for a step about to be undone or redone: the sheet engine keeps no
    /// diffs of a replay. Runs before anything of the step is put back, so the locks are still
    /// where the cells are now; they follow each chunk in turn, as the replay does. Returns the
    /// locks that end up elsewhere, by sheet id. A `shift` is such a step as a whole, already
    /// turned round for an undo: its cells move as a block, by the rule that let them move.
    pub(crate) fn check_locks_of_step(&self, chunks: &[ironcalc::base::StepDiffs], shift: Option<&(u32, Block)>, undo: bool) -> Result<Vec<(u32, SheetLocks)>> {
        let mut held = Held::default();
        if let Some((sheet, block)) = shift {
            self.refuse_block(&mut held, *sheet, block)?;
        }
        let mut order: Vec<&ironcalc::base::StepDiffs> = if shift.is_some() { vec![] } else { chunks.iter().collect() };
        if undo {
            order.reverse();
        }
        let there = self.sheets().sheet_ids();
        for diffs in order {
            let mut lines = diffs.lines();
            if undo {
                lines = lines.iter().rev().map(reversed).collect();
            }
            // A sheet the step added or removed that is there now goes.
            let gone: Vec<u32> = diffs.footprint().tabs.into_iter().filter(|id| there.contains(id)).collect();
            self.refuse_sizes(&diffs.sizes())?;
            self.refuse_held(&mut held, &diffs.cells(), &lines, &gone)?;
        }
        let mut moved = Vec::new();
        for (sheet, locks) in held.locks {
            if let Some(locks) = locks {
                if stored(&self.conn, sheet)?.as_ref() != Some(&locks) {
                    moved.push((sheet, locks));
                }
            }
        }
        Ok(moved)
    }

    /// Whether any sheet holds a lock.
    pub(crate) fn has_locks(&self) -> Result<bool> {
        any_locks(&self.conn)
    }

    /// Refuse a change of `cells` and `lines`, or the removal of the sheets `gone`, when a lock
    /// stands against it. `held` follows the lines.
    fn refuse_held(&self, held: &mut Held, cells: &[(ironcalc::base::StepCell, bool)], lines: &[StepLines], gone: &[u32]) -> Result<()> {
        let name = |id: u32| self.sheet_called(id);
        for line in lines {
            let so_far = held.lines.clone();
            let called = |a: &CellArea| crate::xlsxparts::area_ref(&before(&so_far, line.sheet, a));
            if let Some(why) = held.of(&self.conn, line.sheet)?.and_then(|l| l.refuses_lines(line, called)) {
                bail!("{}: {why}; nothing was changed. {UNLOCK}", name(line.sheet));
            }
            held.follow(line);
        }
        for id in gone {
            if held.of(&self.conn, *id)?.is_some() {
                bail!("the sheet holds locked cells and cannot be deleted. {UNLOCK}");
            }
        }
        // Moved lines carry cells along: only sheets whose lines stayed are checked by cell.
        let moved: std::collections::HashSet<u32> = lines.iter().map(|l| l.sheet).collect();
        let mut current: Option<(u32, SheetLocks)> = None;
        let who = self.lock_writer();
        for (cell, content) in cells {
            if current.as_ref().map(|(id, _)| *id) != Some(cell.sheet) {
                current = Some((cell.sheet, held.of(&self.conn, cell.sheet)?.cloned().unwrap_or_default()));
            }
            // Rows and columns a locked sheet lets in carry formats along, but nothing typed.
            if moved.contains(&cell.sheet) && !(*content && current.as_ref().is_some_and(|(_, l)| l.sheet)) {
                continue;
            }
            let (row, column) = (cell.row as u32 - 1, cell.column as u32 - 1);
            let seen = |a: &CellArea| before(&held.lines, cell.sheet, a);
            if let Some(why) = current.as_ref().and_then(|(_, l)| l.refuses(row, column, *content, &who, |a| crate::xlsxparts::area_ref(&seen(a)))) {
                let at = seen(&CellArea { row, column, rows: 1, columns: 1 });
                bail!("{}!{}{}: {why}; nothing was changed. {UNLOCK}", name(cell.sheet), column_name(at.column), at.row + 1);
            }
        }
        Ok(())
    }

    /// Refuse a change to the records or columns of a Table that lies on a locked sheet.
    /// Fresh values from the Table's own source are let in, and so are results of formulas: working
    /// them out changes no input. The server gives Calculate now the name `recalc::OP` too; called by
    /// itself it is `calculate_sheets`. That is meant: an ordinary edit with the same effect on the
    /// Table is refused.
    pub(crate) fn check_table_locks(&self, op: &str) -> Result<()> {
        if matches!(op, crate::recalc::OP | "calculate_sheets" | "refresh_source" | "refresh_materialized" | "refresh_functions") || !any_locks(&self.conn)? {
            return Ok(());
        }
        let mut tables = storage::changing_tables(&self.conn)?;
        tables.extend(self.step_tables());
        for t in tables {
            self.expect_table_unlocked(&t)?;
        }
        Ok(())
    }

    /// Refuse another sort, filter or choice of columns for a Table on a locked sheet that does
    /// not allow it. Everyone sees the Table that way, so it is a change of the sheet.
    pub(crate) fn expect_view_open(&self, table: &str, before: &crate::ViewSpec, after: &crate::ViewSpec) -> Result<()> {
        let locks = self.locks_around(table)?;
        if !locks.sheet {
            return Ok(());
        }
        let why = match () {
            _ if before.sort != after.sort && !locks.allow.sort => "sorting is not allowed there",
            _ if before.filters != after.filters && !locks.allow.filter => "filtering is not allowed there",
            _ if before.hidden != after.hidden && !locks.allow.format_columns => "hiding and showing columns is not allowed there",
            _ => return Ok(()),
        };
        bail!("the table {table} lies on a locked sheet, and {why}; nothing was changed. {UNLOCK}");
    }

    pub(crate) fn expect_table_unlocked(&self, table: &str) -> Result<()> {
        if self.locks_around(table)?.sheet {
            bail!("the table {table} lies on a locked sheet; nothing was changed. {UNLOCK}");
        }
        Ok(())
    }

    /// The locks of the sheet that a Table lies on, hidden or not. When the workbook has locks and that
    /// sheet is not found, nobody knows whether they stand against a change: then it is refused.
    fn locks_around(&self, table: &str) -> Result<SheetLocks> {
        if !any_locks(&self.conn)? {
            return Ok(SheetLocks::default());
        }
        let Some(home) = crate::sheettables::home_of(&self.conn, table)? else { return Ok(SheetLocks::default()) };
        if !self.sheets().sheet_ids().contains(&home.sheet_id) {
            bail!("the sheet of the table {table} was not found, so its locks are not known; nothing was changed");
        }
        Ok(stored(&self.conn, home.sheet_id)?.unwrap_or_default())
    }
}

/// The cells of locked sheets whose formulas are hidden, by the id of their sheet.
fn hidden_areas(conn: &duckdb::Connection) -> Result<BTreeMap<u32, Vec<CellArea>>> {
    let mut out = BTreeMap::new();
    let mut q = conn.prepare("SELECT key, value FROM _rf_meta WHERE starts_with(key, 'sheet_locks:')")?;
    for row in q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (key, value) = row?;
        let locks: SheetLocks = serde_json::from_str(&value)?;
        if locks.sheet && !locks.hidden.is_empty() {
            out.insert(key.rsplit(':').next().unwrap_or_default().parse()?, locks.hidden);
        }
    }
    Ok(out)
}

/// [`hidden_areas`] as the sheet engine takes them, so that `FORMULATEXT` tells none of them to
/// anyone: what a cell shows is the same for every reader.
pub(crate) fn hidden_formulas(conn: &duckdb::Connection) -> Result<Vec<ironcalc::base::HiddenFormulas>> {
    let cells = |sheet_id: u32, a: CellArea| {
        let last = |start: u32, count: u32| i32::try_from(start as u64 + count as u64).unwrap_or(i32::MAX);
        ironcalc::base::HiddenFormulas { sheet_id, first: (a.row as i32 + 1, a.column as i32 + 1), last: (last(a.row, a.rows), last(a.column, a.columns)) }
    };
    Ok(hidden_areas(conn)?.into_iter().flat_map(|(id, areas)| areas.into_iter().map(move |a| cells(id, a))).collect())
}

fn any_locks(conn: &duckdb::Connection) -> Result<bool> {
    Ok(crate::storage::one(conn, "SELECT count(*) FROM _rf_meta WHERE starts_with(key, 'sheet_locks:') AND (contains(value, '\"sheet\":true') OR contains(value, '\"ranges\"'))", [], |r| r.get::<_, i64>(0))? > 0)
}

impl Reader {
    /// The locks of every sheet that has some.
    pub fn sheet_locks(&self) -> Result<Vec<LockedSheet>> {
        if !any_locks(&self.conn)? {
            return Ok(vec![]);
        }
        let sheets = self.sheets().list();
        let mut out = Vec::new();
        for s in sheets {
            let locks: SheetLocks = self.thing(s.index)?;
            if locks.any() {
                out.push(LockedSheet { sheet: s.index, locks: told(locks) });
            }
        }
        Ok(out)
    }
}

/// Whether sheets can be added, deleted, renamed, moved, hidden or shown.
const STRUCTURE: &str = "structure_locked";

/// Every sheet by position: id, name, and whether it is hidden.
pub(crate) type Tabs = Vec<(u32, String, bool)>;

impl Workbook {
    /// The sheets as they are, when they must stay so; see [`Self::expect_tabs`].
    pub(crate) fn kept_tabs(&self) -> Result<Option<Tabs>> {
        Ok(structure_locked(&self.conn)?.then(|| self.sheets().tabs()))
    }

    /// Refuse a change that leaves other sheets than `kept`, whatever made it.
    pub(crate) fn expect_tabs(&self, kept: Option<Tabs>) -> Result<()> {
        if kept.is_some_and(|k| k != self.sheets().tabs()) {
            bail!("This workbook is protected, so sheets cannot be added, deleted, renamed, moved, hidden or shown. An owner can unprotect it.");
        }
        Ok(())
    }

    pub fn set_structure_locked(&mut self, on: bool) -> Result<()> {
        self.mutating(STRUCTURE, None, |wb| {
            storage::meta_set(&wb.conn, STRUCTURE, if on { "true" } else { "false" })?;
            wb.block_step("the protection of the sheets is set and taken off in Protect workbook");
            Ok(())
        })
    }

    pub fn structure_locked(&self) -> Result<bool> {
        structure_locked(&self.conn)
    }
}

fn structure_locked(conn: &duckdb::Connection) -> Result<bool> {
    Ok(storage::meta_get(conn, STRUCTURE)?.as_deref() == Some("true"))
}

impl Reader {
    pub fn structure_locked(&self) -> Result<bool> {
        structure_locked(&self.conn)
    }

    /// The hidden formulas of the locked sheets, when this reader keeps them back. What cannot
    /// be read hides everything.
    pub(crate) fn veils(&self) -> Veil {
        match self.hiding.get() {
            Hiding::Nothing => Veil::default(),
            Hiding::Hidden => hidden_areas(&self.conn).map(Veil::Cells).unwrap_or(Veil::All),
            Hiding::Every => Veil::All,
        }
    }

    /// Whether any formula is kept from this reader.
    pub fn hides_formulas(&self) -> bool {
        self.veils() != Veil::default()
    }

    /// Whether the formula of one cell is kept from this reader.
    pub fn is_veiled(&self, sheet: u32, row: u32, column: u32) -> bool {
        self.sheets().is_veiled(sheet, row as i32 + 1, column as i32 + 1)
    }

    /// Whether a locked sheet of this workbook hides formulas, whoever reads.
    pub fn has_hidden_formulas(&self) -> bool {
        self.hiding(true, |r| r.hides_formulas())
    }

    /// Whether some cell shows the formula of another as its value.
    pub fn tells_formulas(&self) -> bool {
        self.sheets().tells_formulas()
    }

    /// Whether `live` masks or hides something that this earlier copy of it does not.
    pub fn protects_less_than(&self, live: &Reader) -> Result<bool> {
        let (mine, theirs) = (self.labels()?, live.labels()?);
        let same = |a: &crate::ColumnLabel, b: &crate::ColumnLabel| (a.label, a.mask, &a.author, a.updated_at) == (b.label, b.mask, &b.author, b.updated_at);
        if theirs.iter().any(|t| t.label > crate::Label::Internal && !mine.iter().any(|m| same(m, t))) {
            return Ok(true);
        }
        let held = |r: &Reader| -> Result<Vec<_>> { Ok(crate::sheetlabels::held_of(r.sheet_labels()?, &r.sheets().every_sheet())) };
        let (mine, theirs) = (held(self)?, held(live)?);
        if theirs.iter().any(|t| t.label.label > crate::Label::Internal && !mine.iter().any(|m| m.is_copy_of(t))) {
            return Ok(true);
        }
        let (mine, theirs) = (hidden_areas(&self.conn)?, hidden_areas(&live.conn)?);
        Ok(theirs.iter().any(|(sheet, areas)| areas.iter().any(|a| !mine.get(sheet).is_some_and(|m| m.contains(a)))))
    }

    /// Read for someone who does not see hidden formulas (`on`), or for someone who does.
    pub fn hiding<T>(&self, on: impl Into<Hiding>, f: impl FnOnce(&Self) -> T) -> T {
        struct Back<'a>(&'a std::cell::Cell<Hiding>, Hiding);
        impl Drop for Back<'_> {
            fn drop(&mut self) {
                self.0.set(self.1);
            }
        }
        let _back = Back(&self.hiding, self.hiding.replace(on.into()));
        f(self)
    }
}

/// Which formulas are kept back from who reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Hiding {
    #[default]
    Nothing,
    /// Those that a locked sheet hides.
    Hidden,
    /// All: what is read is an earlier copy, and what is hidden today is not marked in it.
    Every,
}

impl From<bool> for Hiding {
    fn from(on: bool) -> Self {
        if on { Hiding::Hidden } else { Hiding::Nothing }
    }
}

/// Cells whose formulas a reader does not see, by the id of their sheet.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Veil {
    Cells(BTreeMap<u32, Vec<CellArea>>),
    All,
}

impl Default for Veil {
    fn default() -> Self {
        Veil::Cells(BTreeMap::new())
    }
}

impl Veil {
    pub(crate) fn is_empty(&self) -> bool {
        matches!(self, Veil::Cells(c) if c.is_empty())
    }

    pub(crate) fn covers(&self, sheet: u32, row: u32, column: u32) -> bool {
        match self {
            Veil::All => true,
            Veil::Cells(c) => c.get(&sheet).is_some_and(|areas| areas.iter().any(|a| inside(a, row, column))),
        }
    }
}
