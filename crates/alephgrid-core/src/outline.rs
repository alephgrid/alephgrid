//! Groups of rows and columns that fold away. A group is a run of lines; groups may lie inside
//! one another, and a line's level is how many hold it. Folding hides the lines through the
//! sheet engine, in the same undo step as the group's own state.

use anyhow::{bail, Result};
use ironcalc::base::StepLines;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sheetfollow::{span_after, SheetThing};
use crate::sheets::{Axis, MAX_COLUMNS, MAX_LAYOUT_ROWS, MAX_ROWS};
use crate::workbook::Workbook;
use crate::Reader;

/// Deepest nesting, as in spreadsheet files.
pub(crate) const MAX_LEVELS: usize = 7;
const MAX_GROUPS: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct LineGroup {
    /// First row or column, from 0.
    pub start: u32,
    pub count: u32,
    #[serde(default)]
    pub collapsed: bool,
}

/// The groups of a sheet, by first line; an outer group comes before those inside it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(default)]
pub struct SheetOutline {
    pub rows: Vec<LineGroup>,
    pub columns: Vec<LineGroup>,
}

impl LineGroup {
    fn end(&self) -> u32 {
        self.start + self.count
    }
    fn holds(&self, line: u32) -> bool {
        line >= self.start && line < self.end()
    }
    fn holds_all(&self, other: &LineGroup) -> bool {
        self.start <= other.start && self.end() >= other.end()
    }
    fn meets(&self, start: u32, count: u32) -> bool {
        self.start < start + count && start < self.end()
    }
}

/// In order, without empty groups or two of the same lines.
fn settle(groups: &mut Vec<LineGroup>) {
    groups.retain(|g| g.count > 0);
    groups.sort_by_key(|g| (g.start, std::cmp::Reverse(g.count)));
    groups.dedup_by(|b, a| (a.start, a.count) == (b.start, b.count));
}

/// The deepest level among `groups`.
pub(crate) fn depth(groups: &[LineGroup]) -> usize {
    // The deepest line is the first one of some group.
    groups.iter().map(|g| groups.iter().filter(|o| o.holds(g.start)).count()).max().unwrap_or(0)
}

/// How many groups hold `line`.
pub(crate) fn level(groups: &[LineGroup], line: u32) -> usize {
    groups.iter().filter(|g| g.holds(line)).count()
}

/// The groups that levels per line describe: `(line, level, hidden)`, in order.
pub(crate) fn groups_of(lines: &[(u32, usize, bool)]) -> Vec<LineGroup> {
    let mut out: Vec<LineGroup> = Vec::new();
    for wanted in 1..=MAX_LEVELS {
        let mut run: Option<LineGroup> = None;
        for (line, _, hidden) in lines.iter().filter(|(_, l, _)| *l >= wanted) {
            match &mut run {
                Some(g) if g.end() == *line => { g.count += 1; g.collapsed &= *hidden; }
                _ => { out.extend(run.take()); run = Some(LineGroup { start: *line, count: 1, collapsed: *hidden }); }
            }
        }
        out.extend(run);
    }
    out.truncate(MAX_GROUPS);
    settle(&mut out);
    out
}

impl SheetOutline {
    pub(crate) fn of(&self, axis: Axis) -> &Vec<LineGroup> {
        match axis { Axis::Rows => &self.rows, Axis::Columns => &self.columns }
    }
    fn of_mut(&mut self, axis: Axis) -> &mut Vec<LineGroup> {
        match axis { Axis::Rows => &mut self.rows, Axis::Columns => &mut self.columns }
    }

    /// Add groups of rows made together, as subtotals make them.
    pub(crate) fn add_rows(&mut self, groups: Vec<LineGroup>) -> Result<()> {
        if self.rows.len() + groups.len() > MAX_GROUPS {
            bail!("a sheet holds at most {MAX_GROUPS} groups of rows");
        }
        self.rows.extend(groups);
        settle(&mut self.rows);
        if depth(&self.rows) > MAX_LEVELS {
            bail!("groups go at most {MAX_LEVELS} deep");
        }
        Ok(())
    }

    /// Drop the groups that end right above one of `lines`; returns the folded ones.
    pub(crate) fn drop_rows_above(&mut self, lines: &[u32]) -> Vec<LineGroup> {
        let (gone, left): (Vec<LineGroup>, Vec<LineGroup>) = std::mem::take(&mut self.rows).into_iter().partition(|g| lines.contains(&g.end()));
        self.rows = left;
        gone.into_iter().filter(|g| g.collapsed).collect()
    }
}

impl SheetThing for SheetOutline {
    const KEY: &'static str = "sheet_outline";
    const NAME: &'static str = "groups";
    fn follow(&mut self, line: &StepLines) -> bool {
        let groups = self.of_mut(if line.rows { Axis::Rows } else { Axis::Columns });
        let before = groups.clone();
        for g in groups.iter_mut() {
            (g.start, g.count) = span_after(g.start, g.count, line).unwrap_or((0, 0));
        }
        settle(groups);
        before != *groups
    }
}

/// `(start, count)` of the lines of `group` that no folded group of `groups` hides.
fn shown_in(group: &LineGroup, groups: &[LineGroup]) -> Vec<(u32, u32)> {
    let mut left = vec![(group.start, group.end())];
    for g in groups.iter().filter(|g| g.collapsed) {
        left = left.into_iter().flat_map(|(a, b)| [(a, b.min(g.start)), (a.max(g.end()), b)]).filter(|(a, b)| a < b).collect();
        left.dedup();
    }
    left.into_iter().map(|(a, b)| (a, b - a)).collect()
}

impl Workbook {
    /// Group `count` lines from `start`, inside the groups that hold them already.
    pub fn group_lines(&mut self, sheet: u32, axis: Axis, start: u32, count: u32) -> Result<SheetOutline> {
        let (limit, what) = match axis { Axis::Rows => (MAX_ROWS, "rows"), Axis::Columns => (MAX_COLUMNS, "columns") };
        if count == 0 || start as u64 + count as u64 >= limit as u64 {
            bail!("select the {what} to group; the last one of a sheet stays outside");
        }
        if axis == Axis::Rows && count > MAX_LAYOUT_ROWS {
            bail!("at most {MAX_LAYOUT_ROWS} rows make a group");
        }
        self.expect_unlocked(sheet)?;
        let mut outline: SheetOutline = self.thing(sheet)?;
        let groups = outline.of_mut(axis);
        let new = LineGroup { start, count, collapsed: false };
        if groups.iter().any(|g| g.start == start && g.count == count) {
            bail!("these {what} are a group already");
        }
        if groups.iter().any(|g| g.meets(start, count) && !g.holds_all(&new) && !new.holds_all(g)) {
            bail!("these {what} are partly in another group; a group lies inside another one or beside it");
        }
        if groups.len() == MAX_GROUPS {
            bail!("a sheet holds at most {MAX_GROUPS} groups of {what}");
        }
        groups.push(new);
        settle(groups);
        if depth(groups) > MAX_LEVELS {
            bail!("groups go at most {MAX_LEVELS} deep");
        }
        self.put_thing(sheet, &outline)?;
        Ok(outline)
    }

    /// Take lines out of the innermost groups that hold them, and show them.
    pub fn ungroup_lines(&mut self, sheet: u32, axis: Axis, start: u32, count: u32) -> Result<SheetOutline> {
        self.expect_unlocked(sheet)?;
        let mut outline: SheetOutline = self.thing(sheet)?;
        let groups = outline.of(axis).clone();
        let hit: Vec<&LineGroup> = groups.iter().filter(|g| g.meets(start, count)).collect();
        let inner: Vec<LineGroup> = hit.iter().filter(|g| !hit.iter().any(|o| *o != **g && g.holds_all(o))).map(|g| (*g).clone()).collect();
        if inner.is_empty() {
            bail!("these {} are in no group", if axis == Axis::Rows { "rows" } else { "columns" });
        }
        let mut left: Vec<LineGroup> = groups.into_iter().filter(|g| !inner.contains(g)).collect();
        for g in &inner {
            let end = start.saturating_add(count);
            for (a, b) in [(g.start, start.min(g.end())), (end.max(g.start), g.end())] {
                if a < b {
                    left.push(LineGroup { start: a, count: b - a, collapsed: g.collapsed });
                }
            }
        }
        settle(&mut left);
        *outline.of_mut(axis) = left.clone();
        self.mutating(SheetOutline::KEY, None, |wb| {
            wb.put_thing(sheet, &outline)?;
            for g in inner.iter().filter(|g| g.collapsed) {
                for (from, n) in shown_in(g, &left) {
                    wb.with_sheets(|s| s.set_hidden(sheet, axis, from, n, false))?;
                }
            }
            Ok(())
        })?;
        Ok(outline)
    }

    /// Fold or unfold one group, named by its lines.
    pub fn fold_group(&mut self, sheet: u32, axis: Axis, start: u32, count: u32, collapsed: bool) -> Result<SheetOutline> {
        self.fold(sheet, axis, |groups| match groups.iter_mut().find(|g| g.start == start && g.count == count) {
            Some(g) => { g.collapsed = collapsed; Ok(()) }
            None => bail!("this group is gone; someone changed the groups"),
        })
    }

    /// Show the groups down to `level` (1 shows none) and fold the deeper ones.
    pub fn fold_to_level(&mut self, sheet: u32, axis: Axis, to: u32) -> Result<SheetOutline> {
        self.fold(sheet, axis, |groups| {
            let all = groups.clone();
            for g in groups.iter_mut() {
                g.collapsed = all.iter().filter(|o| o.holds_all(g)).count() as u32 >= to.max(1);
            }
            Ok(())
        })
    }

    fn fold(&mut self, sheet: u32, axis: Axis, change: impl FnOnce(&mut Vec<LineGroup>) -> Result<()>) -> Result<SheetOutline> {
        let mut outline: SheetOutline = self.thing(sheet)?;
        let before = outline.of(axis).clone();
        change(outline.of_mut(axis))?;
        let after = outline.of(axis).clone();
        self.mutating(SheetOutline::KEY, None, |wb| {
            wb.put_thing(sheet, &outline)?;
            let changed: Vec<&LineGroup> = after.iter().zip(&before).filter(|(a, b)| a.collapsed != b.collapsed).map(|(a, _)| a).collect();
            wb.with_sheets(|s| {
                for g in changed.iter().filter(|g| !g.collapsed) {
                    for (from, n) in shown_in(g, &after) {
                        s.set_hidden(sheet, axis, from, n, false)?;
                    }
                }
                // One inside a folded one is hidden with it.
                for g in changed.iter().filter(|g| g.collapsed && !changed.iter().any(|o| o != *g && o.collapsed && o.holds_all(g))) {
                    s.set_hidden(sheet, axis, g.start, g.count, true)?;
                }
                Ok(())
            })
        })?;
        Ok(outline)
    }

    /// Keep the groups a file came with; its lines are hidden already.
    pub(crate) fn set_sheet_outline(&mut self, sheet: u32, outline: &SheetOutline) -> Result<()> {
        self.put_thing(sheet, outline)
    }
}

impl Reader {
    pub fn sheet_outline(&self, sheet: u32) -> Result<SheetOutline> {
        self.thing(sheet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(start: u32, count: u32, collapsed: bool) -> LineGroup {
        LineGroup { start, count, collapsed }
    }

    #[test]
    fn levels_make_groups_and_back() {
        let groups = vec![g(1, 6, false), g(2, 2, true), g(9, 1, false)];
        let lines: Vec<_> = (0..12).filter(|&l| level(&groups, l) > 0).map(|l| (l, level(&groups, l), (2..4).contains(&l))).collect();
        assert_eq!(groups_of(&lines), groups);
        assert_eq!(depth(&groups), 2);
    }

    #[test]
    fn unfolding_leaves_folded_groups_inside() {
        assert_eq!(shown_in(&g(1, 9, false), &[g(1, 9, false), g(3, 2, true), g(8, 1, true)]), [(1, 2), (5, 3), (9, 1)]);
        assert_eq!(shown_in(&g(1, 2, false), &[g(0, 9, true)]), []);
    }
}
