//! What versions up to 0.6.0 left wrong in a workbook with hidden sheets, put right as it is
//! opened (#393).
//!
//! Those versions did not calculate hidden sheets. A formula over a Table on one lost its result
//! while the sheets went on showing the earlier one, a reference to a cell of its own sheet was
//! written `#REF!`, and the anchors that follow the other cells it reads were dropped. A circle
//! through a hidden sheet was not seen, a formula typed there that points into a Table stayed an
//! ordinary one, and data tables there were left behind.
//!
//! Nothing here guesses. A reference comes back only where the file still says which cell it is;
//! where it does not, the formula says `#REF!` and its cell shows that error.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::Result;
use duckdb::Connection;

use crate::formula_route::{Inputs, Places, Reads};
use crate::sheets::{LINK_SHEET, SPILL_PREFIX};
use crate::storage;
use crate::table_formula::{parsed, rewrite_cells, splice, CellRef, CellValue, ErrorCode, Expr, ExprKind, Span};
use crate::workbook::{Mutation, Workbook};

/// Changes that can give a sheet another name, or its name to another sheet.
const NAMES: &[&str] = &["sheet_rename", "rename_table", "sheet_delete", "drop_table", "import", "restore_version", "agent_change", "apply_changeset", "revert_changeset", "batch"];
/// Changes that move no cell and name no sheet anew: the only ones an address outlives in a workbook
/// from before cells that moved were noted.
const STILL: &[&str] = &[
    "edit", "insert_rows", "delete_rows", "sheet_set", "sheet_fill", "sheet_create", "sheet_hide", "sheet_unhide", "sheet_style", "sheet_format_cells",
    "sheet_clear_format", "sheet_border", "sheet_resize", "sheet_freeze", "sheet_color", "set_sheet_charts", "set_sheet_rules", "sheet_data_table_set",
];

/// Whether an address that nothing followed since a sheet was hidden is still that of the same cell.
struct Moved {
    /// Something happened that can change any address.
    any: bool,
    /// The first revision that can have hidden a sheet.
    hidden: u64,
    /// When cells last moved, by sheet id.
    last: BTreeMap<u32, u64>,
}

impl Moved {
    fn of(conn: &Connection) -> Result<Moved> {
        let mut q = conn.prepare("SELECT revision, op FROM _rf_history ORDER BY revision")?;
        let ops = q.query_map([], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?)))?.collect::<duckdb::Result<Vec<_>>>()?;
        // Moved cells are noted since all sheets were last replaced; making the first sheet counts.
        let (since, last) = crate::labelpast::last_moved(conn)?;
        // Of a long history only the end is kept.
        let whole = ops.first().is_some_and(|(revision, _)| *revision <= 1);
        let hides = |op: &str| op == "sheet_hide" || op == "import";
        let hidden = if whole { ops.iter().find(|(r, op)| *r >= since && hides(op)).map_or(since, |(r, _)| *r) } else { since };
        let mut after = ops.iter().filter(|(r, _)| *r > hidden).map(|(_, op)| op.as_str());
        let names = |op: &str| NAMES.contains(&op);
        // An undo can bring back an earlier name.
        let any = !whole || if since == 0 { !after.all(|op| STILL.contains(&op)) } else { after.any(|op| names(op) || (op.contains("undo") || op.contains("redo")) && ops.iter().any(|(_, op)| names(op))) };
        Ok(Moved { any, hidden, last })
    }

    fn may_have(&self, sheet: u32) -> bool {
        self.any || self.last.get(&sheet).is_some_and(|at| *at > self.hidden)
    }
}

/// A sheet the engine keeps for itself.
fn own(sheet: &str) -> bool {
    sheet == LINK_SHEET || sheet.starts_with(SPILL_PREFIX)
}

/// The formula of a slot by what the sheet engine still holds of it, and the cells that vouches
/// for. The engine was given the same formula with values in place of what it reads in Tables, and
/// it has followed the ordinary cells in it ever since: where both have the same shape, the cell at
/// the same place is the one the formula reads.
fn vouched(formula: &str, held: &str) -> (Option<String>, Vec<CellRef>) {
    fn pair(formula: &Expr, held: &Expr, edits: &mut Vec<(Span, String)>, cells: &mut Vec<CellRef>) {
        match (&formula.kind, &held.kind) {
            (ExprKind::Error(ErrorCode::Ref) | ExprKind::Cell { .. }, ExprKind::Cell { cell, fixed }) if !own(&cell.sheet) => {
                if !matches!(&formula.kind, ExprKind::Cell { cell: c, .. } if c.same(cell)) {
                    edits.push((formula.span, cell.text(*fixed)));
                }
                cells.push(cell.clone());
            }
            (ExprKind::Error(ErrorCode::Ref), ExprKind::Range(range)) if !own(&range.sheet) => edits.push((formula.span, range.text())),
            (ExprKind::Unary { op: a, expr: x }, ExprKind::Unary { op: b, expr: y }) if a == b => pair(x, y, edits, cells),
            (ExprKind::Binary { op: a, left: l, right: r }, ExprKind::Binary { op: b, left: x, right: y }) if a == b => {
                pair(l, x, edits, cells);
                pair(r, y, edits, cells);
            }
            (ExprKind::Call { name: a, args: x }, ExprKind::Call { name: b, args: y }) if a == b && x.len() == y.len() => {
                x.iter().zip(y).for_each(|(x, y)| pair(x, y, edits, cells));
            }
            _ => {}
        }
    }
    let (mut edits, mut cells) = (Vec::new(), Vec::new());
    if let (Ok(f), Ok(h)) = (parsed(formula), parsed(held)) {
        pair(&f.ast, &h.ast, &mut edits, &mut cells);
    }
    ((!edits.is_empty()).then(|| splice(formula, edits)), cells)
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
        // Only a version that did not calculate hidden sheets leaves no note of the rows shown.
        let old = crate::recalc::shown_rows(&self.conn).is_none();
        let strays = old && self.has_strays()?;
        let tables = old && crate::datatables::any(&self.conn)?;
        if !strays && !tables && self.without_result()?.is_empty() {
            return Ok(());
        }
        // No value belongs to another view because of this.
        self.routed = Some(HashMap::new());
        // Opening a workbook does not wait for its totals.
        let put_off = self.put_off_above.replace(crate::recalc::READ_WITHIN_CHANGE);
        let m = Mutation { id: None, op: crate::recalc::MARK, actor: None, summary: "Checked formulas on hidden sheets".into() };
        let done = self.run_mutation(&m, None, |wb| wb.mend(strays, tables), |_| None);
        self.routed = None;
        self.put_off_above = put_off;
        done.map(|_| ())
    }

    fn has_strays(&self) -> Result<bool> {
        let places = Places::load(&self.db())?;
        if places.tables.is_empty() {
            return Ok(false);
        }
        self.sheets().set_table_areas(places.areas(), places.area_names());
        let found = !self.sheets().stray_formulas().is_empty();
        // The first change finds the places new, as it does without this.
        self.sheets().set_table_areas(Vec::new(), Vec::new());
        Ok(found)
    }

    fn mend(&mut self, strays: bool, tables: bool) -> Result<()> {
        crate::faults::check("mend")?;
        let left = self.without_result()?;
        let places = Places::load(&self.db())?;
        if strays {
            self.route_strays(&places, places.digest())?;
        }
        if strays || !left.is_empty() {
            self.mend_references(&left)?;
            self.mark_circles(&places)?;
        }
        if tables {
            self.settle_data_tables()?;
        }
        // Nobody did this: it is no step to undo.
        self.step = Default::default();
        Ok(())
    }

    /// Give the formulas of the slots `left` without a result their references back, or have them
    /// say that one is lost, and anchor every cell that a formula reads.
    fn mend_references(&mut self, left: &BTreeSet<u32>) -> Result<()> {
        let mut cells = storage::table_cells(&self.conn)?;
        let moved = Moved::of(&self.conn)?;
        for c in cells.iter_mut().filter(|c| left.contains(&c.slot)) {
            let held = self.sheets().slot_content(c.slot);
            let (found, known) = vouched(&c.formula, &held);
            let formula = found.unwrap_or_else(|| c.formula.clone());
            let certain = |r: &CellRef| known.iter().any(|k| k.same(r)) || self.sheets().id_of_sheet(&r.sheet).is_some_and(|id| !moved.may_have(id));
            let formula = rewrite_cells(&formula, |r| (!certain(r)).then_some(None)).ok().flatten().unwrap_or(formula);
            if formula != c.formula {
                storage::set_table_cell_formula(&self.conn, c.slot, &formula)?;
                c.formula = formula;
            }
        }
        self.sheets().set_table_cells(cells.iter().map(|c| (c.slot, c.formula.clone())).collect());
        let in_use = self.sheets().slot_cells().into_iter().map(|p| p.slot).collect();
        self.sync_anchors(&mut cells, &in_use)?;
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
        let found: BTreeSet<u32> = circles(&self.slots_fed(&reads, &placed, &in_use, &readers)?).into_iter().flatten().collect();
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
        self.sync_anchors(&mut cells, &in_use)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_comes_back_only_where_the_engine_still_holds_it() {
        let back = |f: &str, held: &str| vouched(f, held).0;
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
        ] {
            assert_eq!(back(formula, held).as_deref(), want, "{formula} with {held}");
        }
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
