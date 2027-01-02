//! What versions up to 0.6.0 left wrong in a workbook with hidden sheets, put right as it is
//! opened (#393).
//!
//! Those versions did not calculate hidden sheets. A formula over a Table on one lost its result
//! while the sheets went on showing the earlier one, a reference to a cell of its own sheet was
//! written `#REF!`, and the anchors that follow the other cells it reads were dropped. A circle
//! through a hidden sheet was not seen, a formula typed there that points into a Table stayed an
//! ordinary one, and data tables there were left behind.
//!
//! A reference comes back only where the file still says which cell it is; where it does not, the
//! formula says `#REF!` and its cell shows that error. One state cannot be told from a right one: cells
//! moved while the sheet was hidden, that version showed it again, and the undo steps no longer say so.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::Result;
use duckdb::Connection;

use crate::formula_route::{Inputs, Places, Reads};
use crate::sheets::{LINK_SHEET, SPILL_PREFIX};
use crate::storage;
use crate::table_formula::{parsed, rewrite_cells, splice, BinaryOp, CellRef, CellValue, ErrorCode, Expr, ExprKind, Span, UnaryOp};
use crate::workbook::{Mutation, Workbook};

/// Changes that can give a sheet another name, or its name to another sheet.
const NAMES: &[&str] = &["sheet_rename", "rename_table", "sheet_delete", "drop_table", "import", "restore_version", "agent_change", "apply_changeset", "revert_changeset", "batch"];
/// Changes that move no cell and name no sheet anew: the only ones an address outlives in a workbook
/// from before cells that moved were noted.
const STILL: &[&str] = &[
    "edit", "insert_rows", "delete_rows", "sheet_set", "sheet_fill", "sheet_create", "sheet_hide", "sheet_unhide", "sheet_style", "sheet_format_cells",
    "sheet_clear_format", "sheet_border", "sheet_resize", "sheet_freeze", "sheet_color", "set_sheet_charts", "set_sheet_rules", "sheet_data_table_set",
];

/// Changes that can show a sheet that was hidden.
const SHOWS: &[&str] = &["sheet_unhide", "restore_version", "agent_change", "apply_changeset", "revert_changeset", "batch"];

fn undone(op: &str) -> bool {
    op.contains("undo") || op.contains("redo")
}

/// Whether an address that nothing followed since a sheet was hidden is still that of the same cell.
struct Moved {
    /// Something happened that can change any address.
    any: bool,
    /// The first revision that can have hidden a sheet.
    hidden: u64,
    /// When cells last moved, by sheet id.
    last: BTreeMap<u32, u64>,
    /// What can have happened between hiding a sheet and showing it for the last time. Those versions
    /// gave the sheet engine each formula of a sheet they showed anew, from a text nothing had followed.
    before_shown: BeforeShown,
}

#[derive(Clone, Copy, PartialEq)]
enum BeforeShown {
    /// No sheet was shown again, or nothing moved until then.
    Nothing,
    /// Cells of some sheet moved.
    Cells,
    /// A sheet got another name, or it cannot be told.
    Anything,
}

impl Moved {
    /// By the history of the contents there are, which goes to `until`.
    fn of(conn: &Connection, until: u64) -> Result<Moved> {
        let mut q = conn.prepare("SELECT revision, op FROM _rf_history ORDER BY revision")?;
        let mut ops = q.query_map([], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?)))?.collect::<duckdb::Result<Vec<_>>>()?;
        // Of a long history only the end is kept.
        let whole = ops.first().is_some_and(|(revision, _)| *revision <= 1);
        ops.retain(|(revision, _)| *revision <= until);
        // `since` is when all sheets were last replaced, the first one made, or so many labels went away
        // with their cells that the oldest were dropped. Only an import makes what was before it void.
        let (since, last) = crate::labelpast::last_moved(conn)?;
        // A spreadsheet file that is imported is noted as `sheets`, and can bring sheets that are hidden.
        let imports = |op: &str| op == "import" || op == "sheets";
        let floor = if ops.iter().any(|(r, op)| *r == since && imports(op)) { since } else { 0 };
        let hidden = ops.iter().find(|(r, op)| *r >= floor && (op == "sheet_hide" || imports(op) || SHOWS.contains(&op.as_str()))).map_or(floor, |(r, _)| *r);
        let within = |from: u64, to: u64| ops.iter().filter(move |(r, _)| *r > from && *r <= to).map(|(_, op)| op.as_str());
        let names = |op: &str| NAMES.contains(&op);
        let moves = |op: &str| !STILL.contains(&op);
        // An undo can bring back an earlier name, or cells cut and pasted before that was noted.
        let unnoted = || ops.iter().any(|(r, op)| names(op) || *r < since && op.starts_with("sheet") && moves(op));
        // Moves are noted since `since` for sure, and before it perhaps not.
        let any = !whole || within(hidden, since).any(moves) || if since == 0 { within(hidden, until).any(moves) } else { within(hidden, until).any(|op| names(op) || undone(op) && unnoted()) };
        let shown = ops.iter().rfind(|(r, op)| *r > hidden && (SHOWS.contains(&op.as_str()) || undone(op))).map_or(hidden, |(r, _)| *r);
        let before_shown = if !whole || within(hidden, shown).any(names) {
            BeforeShown::Anything
        } else if within(hidden, shown).any(moves) {
            BeforeShown::Cells
        } else {
            BeforeShown::Nothing
        };
        Ok(Moved { any, hidden, last, before_shown })
    }

    fn cells_of(&self, sheet: u32) -> bool {
        self.last.get(&sheet).is_some_and(|at| *at > self.hidden)
    }

    fn may_have(&self, sheet: u32) -> bool {
        self.any || self.cells_of(sheet)
    }

    /// Whether the cell that the sheet engine holds on this sheet is the one the formula read when it was
    /// entered: the engine has followed it all the time.
    fn followed(&self, sheet: u32) -> bool {
        match self.before_shown {
            BeforeShown::Nothing => true,
            BeforeShown::Cells => !self.any && !self.cells_of(sheet),
            BeforeShown::Anything => false,
        }
    }
}

/// Cells by sheet, row and column (from 1).
type Wrote = BTreeSet<(u32, i32, i32)>;

struct CellsMoved {
    sheet: u32,
    at: u64,
    step: i64,
    lines: Option<Vec<(bool, u32)>>,
}

/// What the undo steps say of sheets that were hidden and shown again: such a sheet has results, and they
/// can come from addresses that were out of date by then. Steps say nothing after a version was restored,
/// and only the latest are kept: then such a number cannot be told from a right one.
struct Steps {
    /// Sheets that were hidden: from when until when.
    hidden: Vec<(u32, u64, u64)>,
    /// Cells of a sheet moved, with `lines` when that was only rows or columns that came or went: from
    /// which row (`true`) or column on (from 1).
    moves: Vec<CellsMoved>,
    /// Steps in force that entered formulas, with the cells they wrote; `None` when they are not kept.
    entered: Vec<(u64, Option<Wrote>)>,
}

impl Steps {
    fn of(conn: &Connection, until: u64) -> Result<Steps> {
        let mut out = Steps { hidden: Vec::new(), moves: Vec::new(), entered: Vec::new() };
        let mut events: Vec<(u64, u32, bool)> = Vec::new();
        let checked = crate::recalc::checked_until(conn);
        let mut q = conn.prepare("SELECT op, CAST(to_json(flips) AS VARCHAR), parts, sheets, cells, step FROM _rf_steps WHERE sheets IS NOT NULL ORDER BY step")?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let (op, flips, parts, sheets): (String, String, String, String) = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
            // A step that cannot be read may have entered any formula.
            let Ok(flips) = serde_json::from_str::<Vec<u64>>(&flips) else {
                out.entered.push((u64::MAX, None));
                continue;
            };
            let flips: Vec<u64> = flips.into_iter().filter(|at| *at <= until).collect();
            let Ok(foot) = serde_json::from_str::<serde_json::Value>(&sheets) else {
                out.entered.extend(flips.last().map(|at| (*at, None)));
                continue;
            };
            // Without its parts it is not known which cells moved, so any may have.
            let parts: Vec<serde_json::Value> = serde_json::from_str(&parts).unwrap_or_default();
            // A step that keeps formulas tells earlier versions more than it did itself (`steps.rs`, `Follows`).
            let says = |what: &str| match &foot["follows"][what] {
                serde_json::Value::Null => &foot[what],
                own => own,
            };
            let of = |what: &str| says(what).as_array().into_iter().flatten().filter_map(|v| v.as_u64()).map(|v| v as u32).collect::<Vec<_>>();
            if op == "sheet_hide" || op == "sheet_unhide" {
                for sheet in of("settings") {
                    events.extend(flips.iter().enumerate().map(|(i, at)| (*at, sheet, (op == "sheet_hide") == (i % 2 == 0))));
                }
            }
            let moved = of("moved");
            if !moved.is_empty() {
                let made: Vec<&serde_json::Value> = parts.iter().filter(|p| p["part"] == "labels").flat_map(|p| p["moves"].as_array().into_iter().flatten()).collect();
                for sheet in moved {
                    let here: Option<Vec<(bool, u32)>> = made.iter().filter(|m| m["sheet"] == sheet || m["sheet"].is_null()).map(|m| {
                        let plain = m["move"] == "lines" && (m["change"] == "inserted" || m["change"] == "deleted");
                        plain.then(|| Some((m["rows"].as_bool()?, m["at"].as_u64()? as u32))).flatten()
                    }).collect();
                    let here = here.filter(|h| !h.is_empty());
                    let step: i64 = r.get(5)?;
                    out.moves.extend(flips.iter().map(|at| CellsMoved { sheet, at: *at, step, lines: here.clone() }));
                }
            }
            if *says("formulas") == true {
                if let Some(at) = flips.last().filter(|_| flips.len() % 2 == 1) {
                    let cells = r.get::<_, Option<Vec<u8>>>(4)?.and_then(|c| crate::steps::unpack(&c).ok());
                    let wrote = |d: &ironcalc::base::StepDiffs| d.cells().into_iter().filter(|(_, content)| *content).map(|(c, _)| (c.sheet, c.row, c.column)).collect::<Vec<_>>();
                    out.entered.push((*at, cells.map(|c| c.iter().flat_map(wrote).collect())));
                }
            }
        }
        events.sort_unstable();
        for (i, (at, sheet, _)) in events.iter().enumerate().filter(|(_, e)| e.2) {
            if let Some((shown, ..)) = events[i + 1..].iter().find(|(_, s, hidden)| s == sheet && !hidden) {
                // This version keeps every reference as it shows a sheet.
                if *shown > checked {
                    out.hidden.push((*sheet, *at, *shown));
                }
            }
        }
        Ok(out)
    }

    /// Whether the cell `r`, on sheet `read`, of the formula in `cell` on sheet `on` was at another address
    /// when `on` was shown again. False when the formula can have been entered after the move.
    fn stale(&self, cell: &CellRef, on: u32, read: u32, r: &CellRef) -> bool {
        self.hidden.iter().filter(|(s, ..)| *s == on).any(|(_, from, to)| {
            let meanwhile: Vec<&CellsMoved> = self.moves.iter().filter(|m| m.sheet == read && m.at > *from && m.at <= *to).collect();
            // One change that was undone again.
            if meanwhile.len().is_multiple_of(2) && meanwhile.windows(2).all(|m| m[0].step == m[1].step) {
                return false;
            }
            meanwhile.iter().any(|m| {
                let later = self.moves.iter().any(|m| m.sheet == read && m.at > *to);
                let beside = !later && m.lines.as_ref().is_some_and(|h| h.iter().all(|(rows, first)| *first > if *rows { r.row } else { r.column }));
!beside && !self.entered.iter().any(|(at, cells)| {
                    // Where it was entered cannot be told when cells of its sheet moved since.
                    let since = self.moves.iter().any(|o| o.sheet == on && o.at > *at);
                    let here = |c: &Wrote| if since { c.iter().any(|c| c.0 == on) } else { c.contains(&(on, cell.row as i32, cell.column as i32)) };
                    *at > m.at && cells.as_ref().is_none_or(here)
                })
            })
        })
    }
}

/// A sheet the engine keeps for itself.
fn own(sheet: &str) -> bool {
    sheet == LINK_SHEET || sheet.starts_with(SPILL_PREFIX)
}

/// The formula of a slot with every cell in it as far as it is certain, each judged by itself at its
/// place in the formula; `None` when nothing changes. A cell on a sheet that is not `followed` proves
/// nothing, nor does a range there. `held` is what the sheet engine has for the
/// slot: the same formula, with values in place of what it reads in Tables, in which the engine has
/// followed the ordinary cells ever since. So where the way from the top of both to a place is the
/// same, the cell there is the one the formula reads. That says nothing of another place, also not
/// of one with the same address. A cell the engine does not tell keeps its address when `stays` says
/// that no cell of its sheet can have moved, and is `#REF!` otherwise.
///
/// Where the engine writes a formula without parentheses that ours needs ([`regrouped`]), the way to
/// a place does not say which one it is, and nothing is taken from there.
fn mended(formula: &str, held: &str, followed: impl Fn(&CellRef) -> bool, stays: impl Fn(&CellRef) -> bool) -> Option<String> {
    type Says<'a> = &'a dyn Fn(&CellRef) -> bool;
    fn walk(formula: &Expr, held: Option<&Expr>, followed: Says, stays: Says, edits: &mut Vec<(Span, String)>) {
        let kind = held.map(|h| &h.kind);
        match (&formula.kind, kind) {
            (ExprKind::Cell { cell: c, .. }, Some(ExprKind::Cell { cell, .. })) if c.same(cell) && followed(cell) => {}
            (ExprKind::Error(ErrorCode::Ref) | ExprKind::Cell { .. }, Some(ExprKind::Cell { cell, fixed })) if !own(&cell.sheet) && followed(cell) => edits.push((formula.span, cell.text(*fixed))),
            (ExprKind::Error(ErrorCode::Ref), Some(ExprKind::Range(range))) if !own(&range.sheet) && followed(&CellRef { sheet: range.sheet.clone(), row: range.row, column: range.column }) => edits.push((formula.span, range.text())),
            (ExprKind::Cell { cell, .. }, _) if !stays(cell) => edits.push((formula.span, "#REF!".into())),
            (ExprKind::Unary { op, expr }, _) => {
                let at = kind.and_then(|k| match k { ExprKind::Unary { op: o, expr } if o == op => Some(&**expr), _ => None });
                walk(expr, at, followed, stays, edits);
            }
            (ExprKind::Binary { op, left, right }, _) => {
                let at = kind.and_then(|k| match k { ExprKind::Binary { op: o, left, right } if o == op => Some((&**left, &**right)), _ => None });
                walk(left, at.map(|a| a.0), followed, stays, edits);
                walk(right, at.map(|a| a.1), followed, stays, edits);
            }
            (ExprKind::Call { name, args }, _) => {
                let at = kind.and_then(|k| match k { ExprKind::Call { name: n, args: a } if n == name && a.len() == args.len() => Some(a), _ => None });
                args.iter().enumerate().for_each(|(i, x)| walk(x, at.map(|a| &a[i]).filter(|_| !regrouped(x)), followed, stays, edits));
            }
            _ => {}
        }
    }
    let f = parsed(formula).ok()?;
    // A value the slot holds, a text too, is no formula.
    let h = held.starts_with('=').then(|| parsed(held).ok()).flatten();
    let mut edits = Vec::new();
    walk(&f.ast, h.as_ref().map(|h| &h.ast).filter(|_| !regrouped(&f.ast)), &followed, &stays, &mut edits);
    let chars: Vec<char> = formula.chars().collect();
    edits.iter_mut().for_each(|(span, _)| *span = span.inside(&chars));
    (!edits.is_empty()).then(|| splice(formula, edits))
}

/// Whether the sheet engine leaves out parentheses of this formula that it needs to be read the same
/// way again: it writes `(a+b)+(c+d)` as `a+b+c+d`, which is `((a+b)+c)+d`. What a function is given
/// is looked at by itself.
fn regrouped(e: &Expr) -> bool {
    use BinaryOp::*;
    let level = |op: &BinaryOp| match op {
        Eq | Ne | Lt | Le | Gt | Ge => 0,
        Concat => 1,
        Add | Sub => 2,
        Mul | Div => 3,
        Pow => 4,
    };
    match &e.kind {
        ExprKind::Binary { op, left, right } => {
            let loses = |child: &Expr, second: bool| match &child.kind {
                ExprKind::Binary { op: inner, .. } => {
                    let (out, inside) = (level(op), level(inner));
                    let needed = inside < out || second && inside == out;
                    let kept = out == 4 || out == 3 && inside != 1 || out == 2 && (inside == 0 || *op == Sub && inside == 2);
                    needed && !kept
                }
                ExprKind::Unary { expr, .. } => level(op) >= 3 && matches!(expr.kind, ExprKind::Binary { .. }),
                _ => false,
            };
            loses(left, false) || loses(right, true) || regrouped(left) || regrouped(right)
        }
        ExprKind::Unary { op, expr } => *op == UnaryOp::Percent && matches!(expr.kind, ExprKind::Binary { .. } | ExprKind::Unary { .. }) || regrouped(expr),
        _ => false,
    }
}

/// The groups of slots whose formulas depend on each other, from which slots feed each one.
pub(crate) fn circles(edges: &BTreeMap<u32, BTreeSet<u32>>) -> Vec<BTreeSet<u32>> {
    // Slots that nothing feeds, or that feed nothing, are in no circle: take those away, one
    // after the other, first from below and then from above.
    let peel = |edges: &BTreeMap<u32, BTreeSet<u32>>| -> BTreeMap<u32, BTreeSet<u32>> {
        let mut left: HashMap<u32, usize> = HashMap::new();
        let mut read_by: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        for (slot, feeds) in edges {
            let feeds = feeds.iter().filter(|f| edges.contains_key(f));
            left.insert(*slot, feeds.clone().count());
            feeds.for_each(|f| { read_by.entry(*f).or_default().insert(*slot); });
        }
        let mut free: Vec<u32> = left.iter().filter(|(_, n)| **n == 0).map(|(s, _)| *s).collect();
        while let Some(slot) = free.pop() {
            left.remove(&slot);
            for r in read_by.get(&slot).into_iter().flatten() {
                if let Some(n) = left.get_mut(r) {
                    *n -= 1;
                    if *n == 0 {
                        free.push(*r);
                    }
                }
            }
        }
        // The other way round, so that the next pass takes from the other end.
        left.keys().map(|s| (*s, read_by.get(s).into_iter().flatten().filter(|r| left.contains_key(r)).copied().collect())).collect()
    };
    let rest = peel(&peel(edges));
    let reach = |from: u32| -> BTreeSet<u32> {
        let (mut seen, mut stack) = (BTreeSet::new(), vec![from]);
        while let Some(s) = stack.pop() {
            stack.extend(rest.get(&s).into_iter().flatten().filter(|n| seen.insert(**n)));
        }
        seen
    };
    let mut out: Vec<BTreeSet<u32>> = Vec::new();
    let reached: BTreeMap<u32, BTreeSet<u32>> = rest.keys().map(|s| (*s, reach(*s))).collect();
    for (slot, to) in &reached {
        if to.contains(slot) && !out.iter().any(|c| c.contains(slot)) {
            out.push(to.iter().filter(|o| reached.get(o).is_some_and(|back| back.contains(slot))).copied().collect());
        }
    }
    out
}

impl Workbook {
    /// See the module documentation. Writes nothing to a workbook that needs none of it. When it
    /// fails, nothing is changed, and the workbook opens all the same.
    pub(crate) fn mend_hidden(&mut self) -> Result<()> {
        // Only a version that did not calculate hidden sheets leaves no note of its last change.
        let old = crate::recalc::shown_rows(&self.conn).is_none();
        let strays = old && self.has_strays()?;
        let tables = old && crate::datatables::any(&self.conn)?;
        if !strays && !tables && self.no_result(old)?.is_empty() && (!old || self.shown_too_late(u64::MAX)?.is_empty()) {
            return Ok(());
        }
        // No value belongs to another view because of this.
        self.routed = Some(HashMap::new());
        // Opening a workbook does not wait for its totals.
        let put_off = self.put_off_above.replace(crate::recalc::READ_WITHIN_CHANGE);
        let m = Mutation { id: None, op: crate::recalc::MARK, actor: None, summary: "Checked formulas on hidden sheets".into() };
        let done = self.run_mutation(&m, None, |wb| wb.mend(old, strays, tables, u64::MAX), |_| None);
        self.routed = None;
        self.put_off_above = put_off;
        done.map(|_| ())
    }

    /// Try a check that failed once more, before a change that would go by what it did not see. When it fails
    /// again, the slots it is about stay as they are, marked for as long as the workbook is open.
    pub(crate) fn mend_again(&mut self) {
        // These are for the change that comes.
        let (label, stop, chained, passes) = (self.step_label.take(), self.stop.take(), self.chained, self.passes);
        match self.mend_hidden() {
            Ok(()) => {
                self.unmended = None;
                self.unsaved.clear();
                self.load_waiting();
                self.doubt_shown_rows(true);
            }
            Err(e) => eprintln!("alephgrid-core: could not check the formulas on hidden sheets: {e:#}"),
        }
        (self.step_label, self.stop, self.chained, self.passes) = (label, stop, chained, passes);
    }

    /// The same for contents that came in place of others (`versions.rs`), as they were at the revision
    /// `until`, before anything is worked out from them. `old` says that a version up to 0.6.0 can have written them.
    pub(crate) fn mend_contents(&mut self, old: bool, until: u64) -> Result<()> {
        let (strays, tables) = (old && self.has_strays()?, old && crate::datatables::any(&self.conn)?);
        if !old && self.no_result(false)?.is_empty() {
            return Ok(());
        }
        // No part of the step that brings them.
        let step = std::mem::take(&mut self.step);
        let done = self.mend(old, strays, tables, until);
        self.step = step;
        done
    }

    /// The slots in use without a result. A mark that they wait counts as one, but not when an earlier
    /// version wrote last: it does not know the marks.
    fn no_result(&self, old: bool) -> Result<BTreeSet<u32>> {
        if !old {
            return self.without_result();
        }
        let in_use: BTreeSet<u32> = self.sheets().slot_cells().into_iter().map(|p| p.slot).collect();
        Ok(storage::table_cells(&self.conn)?.into_iter().filter(|c| c.value.is_none() && in_use.contains(&c.slot)).map(|c| c.slot).collect())
    }

    /// The formulas with results from addresses that were out of date when their sheet was shown again, by
    /// slot, as they are without those.
    pub(crate) fn shown_too_late(&self, until: u64) -> Result<BTreeMap<u32, String>> {
        let steps = Steps::of(&self.conn, until)?;
        let mut out = BTreeMap::new();
        if steps.hidden.is_empty() || steps.moves.is_empty() {
            return Ok(out);
        }
        let sheets = self.sheets();
        let at: HashMap<u32, (u32, CellRef)> = sheets.slot_cells().into_iter().filter_map(|p| Some((p.slot, (sheets.id_of_sheet(&p.cell.sheet)?, p.cell)))).collect();
        for c in storage::table_cells(&self.conn)?.into_iter().filter(|c| c.value.is_some()) {
            let Some((on, cell)) = at.get(&c.slot) else { continue };
            let lost = |r: &CellRef| sheets.id_of_sheet(&r.sheet).is_some_and(|read| steps.stale(cell, *on, read, r)).then_some(None);
            if let Some(formula) = rewrite_cells(&c.formula, lost).unwrap_or(None) {
                out.insert(c.slot, formula);
            }
        }
        Ok(out)
    }

    fn has_strays(&self) -> Result<bool> {
        let places = Places::load(&self.db())?;
        if places.tables.is_empty() {
            return Ok(false);
        }
        self.sheets().set_table_areas(places.areas(), places.area_names());
        let found = !self.sheets().stray_formulas().is_empty();
        // The first change finds the places new, as it does without this.
        let mut sheets = self.sheets();
        sheets.set_table_areas(Vec::new(), Vec::new());
        sheets.areas_known = false;
        Ok(found)
    }

    fn mend(&mut self, old: bool, strays: bool, tables: bool, until: u64) -> Result<()> {
        crate::faults::check("mend")?;
        let left = self.no_result(old)?;
        let late = if old { self.shown_too_late(until)? } else { BTreeMap::new() };
        for (slot, formula) in &late {
            storage::set_table_cell_formula(&self.conn, *slot, formula)?;
            storage::clear_table_cell_value(&self.conn, *slot)?;
        }
        let places = Places::load(&self.db())?;
        if strays {
            self.route_strays(&places, places.digest())?;
        }
        if strays || !left.is_empty() || !late.is_empty() {
            self.mend_references(&left, until)?;
            self.mark_circles(&places)?;
        }
        if tables {
            self.settle_data_tables_and_pivots()?;
        }
        // Nobody did this: it is no step to undo.
        self.step = Default::default();
        Ok(())
    }

    /// Give the formulas of the slots `left` without a result their references back, or have them
    /// say that one is lost, and anchor every cell that a formula reads.
    fn mend_references(&mut self, left: &BTreeSet<u32>, until: u64) -> Result<()> {
        let mut cells = storage::table_cells(&self.conn)?;
        let moved = Moved::of(&self.conn, until)?;
        for c in cells.iter_mut().filter(|c| left.contains(&c.slot)) {
            let held = self.sheets().slot_content(c.slot);
            let followed = |r: &CellRef| self.sheets().id_of_sheet(&r.sheet).is_some_and(|id| moved.followed(id));
            let stays = |r: &CellRef| self.sheets().id_of_sheet(&r.sheet).is_some_and(|id| !moved.may_have(id));
            if let Some(formula) = mended(&c.formula, &held, followed, stays) {
                storage::set_table_cell_formula(&self.conn, c.slot, &formula)?;
                c.formula = formula;
            }
        }
        self.sheets().set_table_cells(cells.iter().map(|c| (c.slot, c.formula.clone())).collect());
        let in_use = self.sheets().slot_cells().into_iter().map(|p| p.slot).collect();
        // One without a result got its references just now: they are right as they stand.
        let stood = crate::links::with_value(&cells);
        self.sync_anchors(&mut cells, &in_use, &stood)?;
        Ok(())
    }

    /// Slots in a circle, which nobody could see while a sheet of it was hidden, show `#CIRC!`.
    fn mark_circles(&mut self, places: &Places) -> Result<()> {
        let mut cells = storage::table_cells(&self.conn)?;
        let placed = self.sheets().slot_cells();
        let in_use: BTreeSet<u32> = placed.iter().map(|p| p.slot).collect();
        let at: HashMap<u32, &CellRef> = placed.iter().map(|p| (p.slot, &p.cell)).collect();
        let reads: HashMap<u32, Reads> = cells.iter().filter(|c| in_use.contains(&c.slot)).map(|c| (c.slot, places.reads(&c.formula, at.get(&c.slot).copied()))).collect();
        let readers = self.db().table_readers()?;
        let found: BTreeSet<u32> = circles(&self.slots_fed(&reads, &placed, &in_use, &readers)?.edges).into_iter().flatten().collect();
        if found.is_empty() {
            return Ok(());
        }
        let error = CellValue::Error(crate::links::CIRCLE.into());
        let writes: Vec<(u32, CellValue)> = found.iter().map(|slot| (*slot, error.clone())).collect();
        storage::set_table_cell_values(&self.conn, &writes)?;
        cells.iter_mut().filter(|c| found.contains(&c.slot)).for_each(|c| c.value = Some(error.clone()));
        self.sheet_epoch += 1;
        self.sheets().set_refusals(crate::links::refusals(&cells));
        self.sheets().set_slot_values(&writes, &found.iter().map(|slot| (*slot, Inputs::default())).collect::<Vec<_>>())?;
        self.save_sheets()?;
        // The Tables that read the circle's cells find the error there.
        self.sync_anchors(&mut cells, &in_use, &in_use)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_comes_back_only_where_the_engine_still_holds_it() {
        let back = |f: &str, held: &str| mended(f, held, |_| true, |_| true);
        for (formula, held, want) in [
            ("SUM(s[a])*#REF!", "=12750*Calc!A1", Some("SUM(s[a])*Calc!A1")),
            ("SUM(s[a])*#REF!", "=-5*Calc!$A$1", Some("SUM(s[a])*Calc!$A$1")),
            ("IF(#REF!>1,SUM(s[a]),#REF!)", "=IF('My Calc'!B2>1,7,Calc!C3)", Some("IF('My Calc'!B2>1,SUM(s[a]),Calc!C3)")),
            // It moved while nothing followed it in the formula.
            ("SUM(s[a])*Report!B1", "=12750*Report!B2", Some("SUM(s[a])*Report!B2")),
            // A value only, another shape, a cell that is really gone, a cell of the engine's own sheet.
            ("COUNTIFS(s[r],#REF!)", "16", None),
            ("SUM(s[a])*#REF!", "=12750+Calc!A1", None),
            ("SUM(s[a])*#REF!", "=12750*#REF!", None),
            ("SUM(s[a])*#REF!", "=12750*_rf_links!$E$1", None),
            ("SUM(s[a])*#REF!", "", None),
            // A text that reads like a formula.
            ("SUM(s[a])*#REF!", "'=12750*Calc!A1", None),
            ("SUM(s[a])*(#REF!)", "=12750*Calc!A1", Some("SUM(s[a])*(Calc!A1)")),
        ] {
            assert_eq!(back(formula, held).as_deref(), want, "{formula} with {held}");
        }
    }

    #[test]
    fn each_place_in_a_formula_is_judged_by_itself() {
        for (formula, held, want) in [
            // The engine followed the first to B2, which is what the text still says of the second.
            ("SUM(s[a])*R!B1+COUNTIFS(s[r],R!B2)", "=12750*R!B1+16", Some("SUM(s[a])*R!B1+COUNTIFS(s[r],#REF!)")),
            ("SUM(s[a])*R!B1+COUNTIFS(s[r],R!B2)", "=12750*R!B2+16", Some("SUM(s[a])*R!B2+COUNTIFS(s[r],#REF!)")),
            // The same address twice.
            ("SUM(s[a])*R!B1+COUNTIFS(s[r],R!B1)", "=12750*R!B1+16", Some("SUM(s[a])*R!B1+COUNTIFS(s[r],#REF!)")),
            ("SUM(s[a])*R!B1+R!B2", "=12750*R!B2+R!B3", Some("SUM(s[a])*R!B2+R!B3")),
            ("SUM(s[a])*R!B1+R!B2", "=12750*R!B1+R!B2", None),
            // Written without the parentheses, the third term stands where the second does in the formula.
            ("(SUM(s[a])+#REF!)+(R!B1+R!C1)", "=12750+C!A1+R!B2+R!C2", Some("(SUM(s[a])+#REF!)+(#REF!+#REF!)")),
            ("(SUM(s[a])&#REF!)&(R!B1&R!C1)", "=12750&C!A1&R!B2&R!C2", Some("(SUM(s[a])&#REF!)&(#REF!&#REF!)")),
            ("SUM(s[a])*(#REF!+R!B1)", "=12750*(C!A1+R!B2)", Some("SUM(s[a])*(C!A1+R!B2)")),
            ("SUM(s[a])-(#REF!-R!B1)", "=12750-(C!A1-R!B2)", Some("SUM(s[a])-(C!A1-R!B2)")),
            ("MAX(SUM(s[a])+(R!B1+R!C1),#REF!)", "=MAX(12750+R!B2+R!C2,C!A1)", Some("MAX(SUM(s[a])+(#REF!+#REF!),C!A1)")),
            ("COUNTIFS(s[r],-R!B1)", "16", Some("COUNTIFS(s[r],-#REF!)")),
        ] {
            assert_eq!(mended(formula, held, |_| true, |_| false).as_deref(), want, "{formula} with {held}");
        }
    }

    /// Whether an address on sheet 3 may be out of date, by what was done and when cells last moved there.
    #[test]
    fn cells_moved_since_a_sheet_was_first_hidden_may_have_another_address() {
        let may = |ops: &[&str], all: u64, moved: u64| {
            let conn = Connection::open_in_memory().unwrap();
            conn.execute_batch("CREATE TABLE _rf_history (revision BIGINT, op VARCHAR); CREATE TABLE _rf_meta (key VARCHAR PRIMARY KEY, value VARCHAR);").unwrap();
            for (i, op) in ops.iter().enumerate() {
                conn.execute("INSERT INTO _rf_history VALUES (?, ?)", duckdb::params![i as i64 + 1, op]).unwrap();
            }
            storage::meta_set(&conn, "label_places", &format!(r#"{{"all":{all},"moved":{{"3":{moved}}}}}"#)).unwrap();
            Moved::of(&conn, u64::MAX).unwrap().may_have(3)
        };
        assert!(!may(&["sheet_create", "sheet_insert_rows", "sheet_hide", "sheet_set"], 1, 2));
        assert!(may(&["sheet_create", "sheet_hide", "sheet_insert_rows", "sheet_set"], 1, 3));
        assert!(may(&["sheet_create", "sheet_hide", "sheet_insert_rows", "sheet_set"], 4, 3), "labels were dropped later");
        // The file can have brought the hidden sheet.
        assert!(!may(&["sheets", "sheet_set", "sheet_hide"], 1, 0));
        assert!(may(&["sheets", "sheet_insert_rows", "sheet_hide"], 1, 2));
    }

    /// Sheet 2 was hidden at 5 and shown at 9. Its cell A1 reads B1 and B5 of sheet 3.
    #[test]
    fn an_address_is_out_of_date_only_when_the_steps_say_so() {
        let cell = |row, column| CellRef { sheet: "S".into(), row, column };
        let moved = |sheet, at, step, row: Option<u32>| CellsMoved { sheet, at, step, lines: row.map(|r| vec![(true, r)]) };
        let wrote = |at, row| (at, Some(BTreeSet::from([(2, row, 1)])));
        let stale = |moves: Vec<CellsMoved>, entered: Vec<(u64, Option<Wrote>)>| {
            let steps = Steps { hidden: vec![(2, 5, 9)], moves, entered };
            [cell(1, 2), cell(5, 2)].map(|r| steps.stale(&cell(1, 1), 2, 3, &r))
        };
        assert_eq!(stale(vec![], vec![]), [false, false]);
        assert_eq!(stale(vec![moved(3, 7, 7, Some(1))], vec![]), [true, true]);
        assert_eq!(stale(vec![moved(3, 7, 7, Some(3))], vec![]), [false, true], "a row that came in below B1");
        assert_eq!(stale(vec![moved(3, 7, 7, None)], vec![]), [true, true]);
        assert_eq!(stale(vec![moved(3, 4, 4, Some(1)), moved(3, 10, 10, Some(1)), moved(4, 7, 7, Some(1))], vec![]), [false, false]);
        assert_eq!(stale(vec![moved(3, 6, 6, Some(1)), moved(3, 7, 6, Some(1))], vec![]), [false, false], "undone before it was shown");
        assert_eq!(stale(vec![moved(3, 6, 6, Some(1)), moved(3, 7, 7, Some(1))], vec![]), [true, true]);
        // Entered again since, elsewhere, before the move, or it cannot be told.
        assert_eq!(stale(vec![moved(3, 7, 7, Some(1))], vec![wrote(10, 1)]), [false, false]);
        assert_eq!(stale(vec![moved(3, 7, 7, Some(1))], vec![wrote(10, 2)]), [true, true]);
        assert_eq!(stale(vec![moved(3, 7, 7, Some(1))], vec![wrote(6, 1)]), [true, true]);
        assert_eq!(stale(vec![moved(3, 7, 7, Some(1))], vec![(10, None)]), [false, false]);
        assert_eq!(stale(vec![moved(3, 7, 7, Some(1)), moved(2, 11, 11, Some(1))], vec![wrote(10, 2)]), [false, false]);
    }

    #[test]
    fn circles_are_groups_that_depend_on_each_other() {
        let of = |edges: &[(u32, &[u32])]| circles(&edges.iter().map(|(s, f)| (*s, f.iter().copied().collect())).collect()).into_iter().map(|c| c.into_iter().collect::<Vec<_>>()).collect::<Vec<_>>();
        assert!(of(&[(1, &[2]), (2, &[3]), (3, &[])]).is_empty());
        assert_eq!(of(&[(1, &[1]), (2, &[1]), (3, &[])]), [vec![1]]);
        assert_eq!(of(&[(1, &[2]), (2, &[1]), (3, &[4, 1]), (4, &[5]), (5, &[4])]), [vec![1, 2], vec![4, 5]]);
        // Between two circles, in neither.
        assert_eq!(of(&[(1, &[1]), (2, &[1]), (3, &[2, 3])]), [vec![1], vec![3]]);
    }
}
