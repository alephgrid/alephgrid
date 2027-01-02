//! A formula that undo or redo brings back reads the cells that it read before, or the step is
//! refused with the reason.
//!
//! A formula names the cells it reads by their address. While it is on a sheet, its text follows them:
//! the sheet engine sees to plain formulas, `links.rs` to those over Tables. One that waits for undo (on
//! a deleted sheet, row or column, under what was typed over it, in a deleted column) stays as it was.
//! Two things follow from that.
//!
//! * **Texts that a step keeps** ([`StepText`]). When cells move, a formula over Tables that reads them
//!   gets another text, and mostly moving them back gives the earlier one again. Where it does not (the
//!   cell was deleted, a range got shorter, two cells became one), the step keeps both texts, whatever
//!   moved the cells: deleted rows, columns and cells, cut and paste, a deleted sheet. `links.rs` says
//!   what it rewrites ([`Workbook::step_rewrites`]). The end of the change keeps what is needed
//!   ([`Workbook::texts_to_keep`]; for the way back [`Workbook::finish_flip`]). Undo and redo put the
//!   text in before they move the cells ([`Workbook::put_texts`]), and it follows them no more.
//! * **A look before undo and redo** ([`Workbook::expect_same_cells`]). Each text that comes back was
//!   right at a known revision. Steps that are in force now and were not then, or the other way round,
//!   can have moved what it reads, or deleted, renamed or replaced the sheet: then the address could be
//!   that of another cell. This is worked out from the log, so it holds for the steps of earlier
//!   versions too. Which sheet a name means is a question of its own (`sheetnames.rs`). Following the
//!   address in place of refusing is for a later version.
//!
//! Up to 0.7.0 a formula over Tables that waited did not stand still ([`Loose`]). A step says which of the
//! revisions that turned it were of a version that lets it ([`Footprint::ours`]), and a mark of what each
//! formula named ([`mark_of`]) shows whether an earlier version was at it since.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{bail, Result};
use duckdb::{params, OptionalExt};
use ironcalc::base::{LineChange, StepCell, StepDiffs, StepLines};
use serde::{Deserialize, Serialize};

use crate::cellshift::CellShift;
use crate::formula_route::tracked;
use crate::limits;
use crate::links::{cells_read, sheets_read};
use crate::model::{Conflict, FormulaLanguage};
use crate::sheetlocks::Tabs;
use crate::sheetnames::{same, Follows, Log, Names, Read, Says, When};
use crate::sheets::{LINK_SHEET, MAX_ROWS, SPILL_PREFIX};
use crate::steps::{all_parts, sheet_steps, unknown_since, Footprint, Part, SheetStep, StepDraft, StepInfo, TOO_MUCH};
use crate::storage;
use crate::table_formula::{lost_reference, references, rename_column, rename_table, rename_table_column, rewrite_cells, rewrite_ranges, CellRef, FormulaError, RangeForm, RangeRef, Reference, Remember};
use crate::workbook::Workbook;

/// A formula over Tables. Its text is stored beside the sheets.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TextOf {
    /// In a sheet cell, by its slot.
    Slot(u32),
    /// A calculated column.
    Column { table: String, column: String },
}

/// The texts of a formula that a step keeps, because moving its cells back does not give them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct StepText {
    pub(crate) of: TextOf,
    /// What it says while the step is not done.
    before: String,
    /// What it says while the step is done.
    after: String,
    /// The revision that kept them. Both are right for the sheets as they were then, but for the step.
    at: u64,
}

impl StepText {
    /// About the bytes it takes in the log.
    pub(crate) fn size(&self) -> usize {
        self.before.len() + self.after.len() + 64
    }

    /// What it says now, and after the step is undone or redone.
    fn sides(&self, undo: bool) -> (&str, &str) {
        if undo { (&self.after, &self.before) } else { (&self.before, &self.after) }
    }
}

/// A text that the change in progress rewrote.
pub(crate) struct Rewritten {
    /// What it said before the change.
    before: String,
    /// It read one of two cells that became one.
    merged: bool,
}

/// A new name, which the texts that steps keep follow like all others.
pub(crate) enum Renamed<'a> {
    Table { from: &'a str, to: &'a str },
    Column { table: &'a str, from: &'a str, to: &'a str },
}

impl Renamed<'_> {
    /// What `of` says with the new name.
    fn text(&self, of: &TextOf, text: String) -> String {
        // One that cannot be read names nothing.
        let or = |new: Result<Option<String>, FormulaError>, text: String| new.ok().flatten().unwrap_or(text);
        match self {
            Renamed::Table { from, to } => or(rename_table(&text, from, to), text),
            Renamed::Column { table, from, to } => {
                let own = matches!(of, TextOf::Column { table: own, .. } if own == table);
                let text = if own { or(rename_column(&text, from, to), text) } else { text };
                or(rename_table_column(&text, table, from, to), text)
            }
        }
    }

    fn of(&self, of: TextOf) -> TextOf {
        match (self, of) {
            (Renamed::Table { from, to }, TextOf::Column { table, column }) if table == *from => TextOf::Column { table: to.to_string(), column },
            (Renamed::Column { table: in_table, from, to }, TextOf::Column { table, column }) if table == *in_table && column == *from => TextOf::Column { table, column: to.to_string() },
            (_, of) => of,
        }
    }

    fn kept(&self, kept: StepText) -> StepText {
        let StepText { of, before, after, at } = kept;
        let (before, after) = (self.text(&of, before), self.text(&of, after));
        StepText { of: self.of(of), before, after, at }
    }
}

/// A mark of the sheet cells that a formula over Tables names, and how. The names of Tables and columns are
/// left out: every formula follows those, whether it is on a sheet or waits.
pub(crate) fn mark_of(formula: &str) -> u64 {
    let read: String = match references(formula) {
        Ok(refs) => refs
            .iter()
            .filter_map(|r| match r {
                Reference::Cell { cell, fixed, .. } => Some(cell.text(*fixed).to_lowercase() + " "),
                Reference::Range { range, .. } => Some(range.text().to_lowercase() + " "),
                _ => None,
            })
            .collect(),
        Err(_) => formula.to_string(),
    };
    read.bytes().fold(0xcbf2_9ce4_8422_2325, |mark, byte| (mark ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3))
}

/// A step that is about to be undone or redone.
pub(crate) struct Flip<'a> {
    pub(crate) info: &'a StepInfo,
    /// What it did to sheets, if it did something.
    pub(crate) foot: Option<&'a Footprint>,
    pub(crate) parts: &'a [Part],
    pub(crate) diffs: &'a [StepDiffs],
    /// The steps that changed sheets and were made, undone or redone after it was made. It can be one of them.
    pub(crate) since: &'a [SheetStep],
    /// What a refusal begins with.
    pub(crate) what: &'a str,
}

impl<'a> Flip<'a> {
    pub(crate) fn undo(&self) -> bool {
        self.info.done
    }

    fn kept(&self) -> &'a [StepText] {
        self.foot.map(|f| f.texts.as_slice()).unwrap_or_default()
    }

    pub(crate) fn others(&self) -> impl Iterator<Item = &'a SheetStep> + '_ {
        self.since.iter().filter(|o| o.step != self.info.step)
    }

    /// Whether this version turned it last, so that it says what went with it.
    pub(crate) fn ours(&self) -> bool {
        self.foot.is_some_and(|f| f.ours(self.info.last))
    }

    fn refuse<T>(&self, why: impl std::fmt::Display) -> Result<T> {
        bail!(Conflict::moved(format!("{}: {why}; nothing was changed", self.what)))
    }
}

/// Whose text it is that comes back.
#[derive(Debug, Clone)]
enum Whose {
    /// Formulas on the sheet with this id.
    On(u32),
    Column { table: String, column: String },
    Name(String),
    OverTables,
}

impl Whose {
    /// A formula of a step: on a sheet, or what a defined name says.
    fn of_step(sheet: Option<u32>, name: Option<String>) -> Whose {
        match (name, sheet) {
            (Some(name), _) => Whose::Name(name),
            (None, Some(sheet)) => Whose::On(sheet),
            (None, None) => Whose::OverTables,
        }
    }

    fn of(of: &TextOf) -> Whose {
        match of {
            TextOf::Slot(_) => Whose::OverTables,
            TextOf::Column { table, column } => Whose::Column { table: table.clone(), column: column.clone() },
        }
    }

    /// `formulas on “Calc” read`, to go before what it is that they read.
    fn reads(&self, names: &Names) -> String {
        match self {
            Whose::On(sheet) => match names.get(sheet) {
                Some(Some(name)) => format!("formulas on “{name}” read"),
                _ => "formulas that come back read".into(),
            },
            Whose::Column { table, column } => format!("the formula of {column:?} in {table:?} reads"),
            Whose::Name(name) => format!("the name “{name}” reads"),
            Whose::OverTables => "formulas over Tables read".into(),
        }
    }
}

/// What the texts that come back name.
#[derive(Default)]
struct Named {
    /// The sheets, with the name as it is written.
    sheets: BTreeMap<Says, (String, Whose)>,
    /// Those that read several sheets at once.
    spans: BTreeMap<When, Whose>,
    /// Formulas over Tables that came or went with this step.
    formulas: Vec<(TextOf, When)>,
}

impl Named {
    fn sheet(&mut self, name: String, when: When, over: bool, follows: Follows, whose: &Whose) {
        self.sheets.entry(Says { name: name.to_lowercase(), when, over, follows }).or_insert_with(|| (name, whose.clone()));
    }

    fn add(&mut self, text: &str, when: When, over: bool, follows: Follows, whose: &Whose) {
        if !text.contains('!') {
            return;
        }
        for (first, last) in sheets_named(text) {
            if last.is_some() {
                self.spans.entry(when).or_insert_with(|| whose.clone());
            }
            for name in std::iter::once(first).chain(last) {
                self.sheet(name, when, over, follows, whose);
            }
        }
    }

    /// A formula over Tables that says what it said then.
    fn over_tables(&mut self, of: TextOf, text: &str, when: When, whose: &Whose) {
        self.add(text, when, true, Follows::No, whose);
        self.formulas.push((of, when));
    }

    fn loose(&mut self, slot: u32, formula: &Loose, when: When, whose: &Whose) {
        for cell in cells_read(&formula.text) {
            self.sheet(cell.sheet, when, true, Follows::Left, whose);
        }
        match &formula.ranges {
            Some(ranges) => ranges.iter().for_each(|r| self.sheet(r.sheet.clone(), when, true, Follows::Cells, whose)),
            None => ranges_of(&formula.text).into_iter().for_each(|r| self.sheet(r.sheet, when, true, Follows::Left, whose)),
        }
        self.formulas.push((TextOf::Slot(slot), when));
    }
}

/// A formula over Tables that waits for undo and may say something else than it did when it went.
///
/// Up to 0.7.0 these followed the cells that moved, as far as that version could tell. A range followed
/// always: the sheet engine keeps a formula that names the same cells, the tracker (`formula_route.rs`), and
/// moves it in every version. So the ranges are taken from there when the formula comes back
/// ([`Found::follow`]). A cell that is named by itself followed only while another formula over Tables
/// or a calculated column read the same cell, and nothing tells afterwards whether it did
/// ([`Workbook::expect_cells_known`]).
struct Loose {
    text: String,
    /// Its ranges as the tracker has them. `None`: it lost one. Then the text followed no further.
    ranges: Option<Vec<RangeRef>>,
}

/// What comes back with a step, as the look at it before found.
#[derive(Default)]
pub(crate) struct Found {
    /// The formulas over Tables, by slot.
    back: BTreeSet<u32>,
    /// Those of them that are [`Loose`].
    loose: BTreeSet<u32>,
    /// And those whose ranges are where the sheet engine followed them to, and not where their text says.
    pub(crate) follow: BTreeSet<u32>,
    /// What the sheets are called by then that the loose ones name: by what they say, in lowercase.
    called: BTreeMap<String, String>,
    /// The same for the defined names of a deleted sheet that comes back, for the moment when it does.
    pub(crate) names: Vec<(u32, Vec<(String, String)>)>,
}

/// A formula over Tables with other names for the sheets that it reads. For `called` see [`Found`]. `None`:
/// it says them already.
fn with_names(formula: &str, called: &BTreeMap<String, String>) -> Option<String> {
    let new = |sheet: &str| called.get(&sheet.to_lowercase()).filter(|new| !same(new, sheet)).cloned();
    let cells = rewrite_cells(formula, |c| new(&c.sheet).map(|sheet| Some(CellRef { sheet, row: c.row, column: c.column }))).ok()?;
    let text = cells.as_deref().unwrap_or(formula);
    let ranges: Vec<_> = ranges_of(text).into_iter().map(|r| Some(RangeRef { sheet: new(&r.sheet).unwrap_or_else(|| r.sheet.clone()), ..r })).collect();
    rewrite_ranges(text, &ranges).ok()?.or(cells)
}

pub(crate) fn ranges_of(formula: &str) -> Vec<RangeRef> {
    references(formula).unwrap_or_default().into_iter().filter_map(|r| match r { Reference::Range { range, .. } => Some(range), _ => None }).collect()
}

/// Whether a step may have moved this cell, or another one to its place.
fn may_have_moved(diffs: &[StepDiffs], sheet: u32, cell: &CellRef) -> bool {
    let (row, column) = (cell.row as i32, cell.column as i32);
    let lines: Vec<_> = diffs.iter().flat_map(StepDiffs::lines).filter(|l| l.sheet == sheet).collect();
    let past = |l: &StepLines| {
        let first = if let LineChange::Moved(by) = l.change { l.at.min(l.at + by) } else { l.at };
        (if l.rows { row } else { column }) >= first
    };
    let wrote = |(c, content): (StepCell, bool)| content && (c.sheet, c.row, c.column) == (sheet, row, column);
    // Without whole lines it moved cells in another way, and what it wrote does not say from where.
    lines.is_empty() || lines.iter().any(past) || diffs.iter().flat_map(StepDiffs::cells).any(wrote)
}

/// A corner of a range, as a tracker says it: the row and the column. A whole column has no row, and so on.
type Corner = (Option<u32>, Option<u32>);

/// The corners in a tracker: `Plan!R2C2:R3C2`, `#REF!:$B$2`, `#REF!:$B`. The inner `None`: that one was lost. The
/// outer one: it cannot be read.
fn ends_of(range: &str) -> Option<[Option<Corner>; 2]> {
    let corner = |text: &str| -> Option<Option<Corner>> {
        if text.ends_with("#REF!") {
            return Some(None);
        }
        let text = text.rsplit('!').next()?;
        if let Some((row, column)) = text.strip_prefix('R').and_then(|rest| rest.split_once('C')) {
            return Some(Some((Some(row.parse().ok()?), Some(column.parse().ok()?))));
        }
        let plain: String = text.chars().filter(|c| *c != '$').collect();
        let letters = plain.chars().take_while(char::is_ascii_uppercase).count();
        let (column, row) = plain.split_at(letters);
        if plain.is_empty() || letters > 3 {
            return None;
        }
        let column = (letters > 0).then(|| column.bytes().fold(0, |n, c| n * 26 + u32::from(c - b'A') + 1));
        Some(Some((if row.is_empty() { None } else { Some(row.parse().ok()?) }, column)))
    };
    if range == "#REF!" {
        return Some([None, None]);
    }
    let (first, last) = range.rsplit_once(':')?;
    Some([corner(first)?, corner(last)?])
}

/// What tells whether a range lost an edge with some rows or columns, in a version that let the formula say what it
/// said before. That version gave it a new tracker, but the earlier ones are still to be found. So a range that now
/// ends within the place of these lines is one of two. It was longer, and what it was before is there. Or it lost its
/// edge, and the other edge is there beside a `#REF!`. When neither is there, or both, it counts as lost.
struct Edges {
    lines: Vec<StepLines>,
    /// Nothing but one change to these lines moved the cells.
    alone: bool,
    /// The formulas say where the cells are with these lines back, and not without them.
    along: bool,
    lost: Vec<[Option<Corner>; 2]>,
    whole: Vec<[Corner; 2]>,
    /// There is a lost one that cannot be read.
    unread: bool,
}

impl Edges {
    /// Whether a formula over Tables may have lost one. `called`: whether a sheet has, or had, a name.
    fn lost(&self, formula: &str, called: impl Fn(u32, &str) -> bool) -> bool {
        ranges_of(formula).iter().any(|range| self.lines.iter().any(|l| called(l.sheet, &range.sheet) && self.lost_with(range, l)))
    }

    fn lost_with(&self, range: &RangeRef, l: &StepLines) -> bool {
        let (rows, columns) = (range.form != RangeForm::Columns, range.form != RangeForm::Rows);
        if !(if l.rows { rows } else { columns }) {
            return false;
        }
        let mut corners = [(range.row, range.column), (range.end_row.min(MAX_ROWS), range.end_column)];
        let place = |(row, column): (u32, u32)| i64::from(if l.rows { row } else { column });
        let (at, count) = (i64::from(l.at), i64::from(l.count));
        // With several changes the places of the later ones count from those of the first.
        let alone = self.alone && self.lines.len() == 1;
        if self.along && alone {
            for corner in &mut corners {
                if place(*corner) >= at + count {
                    let moved = if l.rows { &mut corner.0 } else { &mut corner.1 };
                    *moved -= l.count as u32;
                } else if place(*corner) >= at {
                    // None can stand there when it went along.
                    return true;
                }
            }
        }
        let within = corners.map(|corner| place(corner) >= at && (!alone || place(corner) < at + count));
        if !within[0] && !within[1] {
            return false;
        }
        if !alone || self.unread {
            return true;
        }
        // A whole row or column has no edge on the other side, and a tracker can say any there.
        let same_corner = |(row, column): (u32, u32), moved: i64, there: Corner| {
            let meets = |here: u32, moves: bool, there: Option<u32>| {
                there.is_none_or(|there| i64::from(here) + if moves && i64::from(here) >= at { moved } else { 0 } == i64::from(there))
            };
            (!rows || meets(row, l.rows, there.0)) && (!columns || meets(column, !l.rows, there.1))
        };
        let lost = |ends: &[Option<Corner>; 2]| (0..2).all(|n| match ends[n] {
            Some(there) => !within[n] && same_corner(corners[n], -count, there),
            None => within[n],
        });
        let longer = |ends: &[Corner; 2]| (0..2).all(|n| same_corner(corners[n], count, ends[n]));
        self.lost.iter().any(lost) || !self.whole.iter().any(longer)
    }
}

/// The formula that undoing or redoing a part gives to a calculated column: the Table, the column, and
/// what it says.
fn brings(part: &Part, undo: bool) -> Option<(&str, &str, &str)> {
    match part {
        Part::Column { table, name, added, formula: Some((text, FormulaLanguage::Sheet)), .. } if *added != undo => Some((table, name, text)),
        Part::Formula { table, column, before, after } => Some((table, column, if undo { before } else { after })),
        Part::Values { table, column, formula, language: FormulaLanguage::Sheet, .. } if undo => Some((table, column, formula)),
        _ => None,
    }
}

/// The size of each range of a formula over Tables, less one. A range without a colon is one cell of a
/// Table far down, which is there or not.
fn ranges(formula: &str) -> Vec<(u32, u32)> {
    if !formula.contains(':') {
        return Vec::new();
    }
    ranges_of(formula).iter().map(|r| (r.end_row.saturating_sub(r.row), r.end_column.saturating_sub(r.column))).collect()
}

/// Whether moving the cells back makes `before` out of `now`. Not when a reference was lost, or when a
/// range got shorter: its edge may have been deleted, and comes back outside it.
fn moves_back(before: &str, now: &str) -> bool {
    let (was, is) = (ranges(before), ranges(now));
    !lost_reference(now) && was.len() == is.len() && was.iter().zip(&is).all(|(was, is)| is.0 >= was.0 && is.1 >= was.1)
}

/// Whether a change took rows, columns or cells out, and put others in or moved some. A range that lost its
/// edge and then grew can look as if nothing had happened to it.
pub(crate) fn mixes(diffs: &[StepDiffs], parts: &[Part]) -> bool {
    let lines = diffs.iter().flat_map(StepDiffs::lines).map(|l| l.change == LineChange::Deleted);
    let cells = parts.iter().filter_map(|p| match p {
        Part::Shift { how, .. } => Some(matches!(how, CellShift::Left | CellShift::Up)),
        _ => None,
    });
    lines.chain(cells).collect::<BTreeSet<bool>>().len() > 1
}

/// The slot of a cell with a formula over Tables, from its content in either notation.
pub(crate) fn slot_in(content: &str) -> Option<u32> {
    let content = content.strip_prefix('=').unwrap_or(content);
    if let Some(rest) = content.strip_prefix(SPILL_PREFIX) {
        return rest.split_once('!')?.0.parse().ok();
    }
    let cell = content.strip_prefix(LINK_SHEET)?.strip_prefix('!')?;
    cell.strip_prefix("$B$").or_else(|| cell.strip_prefix('R')?.strip_suffix("C2"))?.parse().ok()
}

/// The sheets of this workbook that a formula names, as written; with the last one for a span of sheets
/// (`First:Last!A1`). Reads plain formulas in either notation, and those over Tables.
pub(crate) fn sheets_named(formula: &str) -> Vec<(String, Option<String>)> {
    const ERRORS: [&str; 12] = ["#REF!", "#NAME?", "#VALUE!", "#DIV/0!", "#N/A", "#NUM!", "#ERROR!", "#N/IMPL!", "#SPILL!", "#CALC!", "#CIRC!", "#NULL!"];
    let c: Vec<char> = formula.chars().collect();
    let in_word = |i: usize| c.get(i).is_some_and(|c| c.is_alphanumeric() || *c == '_' || *c == '.');
    let past_word = |mut i: usize| {
        while in_word(i) {
            i += 1;
        }
        i
    };
    // Past a text in quotes, with what it says: a quote in it is written twice.
    let quoted = |mut i: usize| {
        let quote = c[i];
        let mut text = String::new();
        i += 1;
        while let Some(at) = c.get(i) {
            if *at == quote {
                if c.get(i + 1) != Some(&quote) {
                    return (i + 1, text);
                }
                i += 1;
            }
            text.push(*at);
            i += 1;
        }
        (i, text)
    };
    // Past a column of a Table, the distance of a relative address or the name of another workbook.
    let past_brackets = |mut i: usize| {
        let mut depth = 0;
        while let Some(at) = c.get(i) {
            i += 1;
            match at {
                '[' => depth += 1,
                ']' => depth -= 1,
                '\'' => i += 1,
                _ => {}
            }
            if depth == 0 {
                break;
            }
        }
        i.min(c.len())
    };
    let past_address = |mut i: usize| {
        while in_word(i) || matches!(c.get(i), Some('$' | '[')) {
            i = if c[i] == '[' { past_brackets(i) } else { i + 1 };
        }
        i
    };
    let mut out = Vec::new();
    // The word before a colon: the first sheet of a span, if a sheet follows.
    let mut first: Option<String> = None;
    let mut i = 0;
    while i < c.len() {
        let before = first.take();
        match c[i] {
            '"' => i = quoted(i).0,
            '\'' => {
                let (end, name) = quoted(i);
                i = end;
                if c.get(i) == Some(&'!') {
                    i = past_address(i + 1);
                    if !name.contains('[') {
                        out.push(match name.split_once(':') {
                            Some((first, last)) => (first.to_string(), Some(last.to_string())),
                            None => (name, None),
                        });
                    }
                }
            }
            '[' => {
                let start = past_brackets(i);
                i = past_word(start);
                // `[1]Sheet1!A1` is a cell of another workbook.
                if i > start && c.get(i) == Some(&'!') {
                    i = past_address(i + 1);
                }
            }
            '#' => {
                let is = |e: &&&str| e.chars().enumerate().all(|(n, e)| c.get(i + n).is_some_and(|c| c.eq_ignore_ascii_case(&e)));
                i += ERRORS.iter().find(is).map_or(1, |e| e.len());
            }
            _ if in_word(i) => {
                let end = past_word(i);
                let word: String = c[i..end].iter().collect();
                i = end;
                match c.get(i) {
                    Some('!') if c.get(i + 1) != Some(&'=') => {
                        i = past_address(i + 1);
                        out.push(match before {
                            Some(first) => (first, Some(word)),
                            None => (word, None),
                        });
                    }
                    Some(':') => {
                        i += 1;
                        first = Some(word);
                    }
                    _ => {}
                }
            }
            _ => i += 1,
        }
    }
    // The engine's own sheets say nothing to anybody.
    out.retain(|(name, _)| !name.starts_with("_rf_"));
    out
}

// ------------------------------------------------------------------ texts that a step keeps

impl Workbook {
    /// A formula over Tables gets another text, as cells that it reads moved or went: `before` is the one
    /// it had. `merged`: it read one of two cells that became one.
    pub(crate) fn step_rewrites(&mut self, of: TextOf, before: &str, merged: bool) {
        self.step.texts.entry(of).or_insert_with(|| Rewritten { before: before.to_string(), merged: false }).merged |= merged;
    }

    /// Whether the formula in this slot is in a cell now.
    pub(crate) fn stands(&self, slot: u32) -> bool {
        self.standing.as_ref().is_some_and(|s| s.contains(&slot))
    }

    /// What these formulas say now. One that is not there any more is left out.
    fn texts_now<'t>(&self, of: impl Iterator<Item = &'t TextOf>) -> Result<BTreeMap<&'t TextOf, String>> {
        let of: Vec<&TextOf> = of.collect();
        let mut slots: HashMap<u32, String> = HashMap::new();
        if of.iter().any(|of| matches!(of, TextOf::Slot(_))) {
            slots.extend(storage::table_cells(&self.conn)?.into_iter().map(|c| (c.slot, c.formula)));
        }
        let mut out = BTreeMap::new();
        for of in of {
            let text = match of {
                TextOf::Slot(slot) => slots.get(slot).cloned(),
                TextOf::Column { table, column } => self.formula_text(table, column)?,
            };
            out.extend(text.map(|text| (of, text)));
        }
        Ok(out)
    }

    /// Of the formulas that a change rewrote, those that moving the cells back does not give their text
    /// again: what each said before, and says now. After a change that [`mixes`], nothing tells this from the
    /// text, so each that reads a range is kept, but for the `known` ones.
    fn inexact(&self, mut texts: BTreeMap<TextOf, Rewritten>, mixed: bool, known: &[StepText]) -> Result<Vec<(TextOf, String, String)>> {
        if mixed {
            let known: BTreeSet<&TextOf> = known.iter().map(|t| &t.of).collect();
            for c in storage::table_cells(&self.conn)?.into_iter().filter(|c| self.stands(c.slot) && !ranges(&c.formula).is_empty()) {
                let of = TextOf::Slot(c.slot);
                if let Some(rewritten) = texts.get_mut(&of) {
                    rewritten.merged = true;
                } else if !known.contains(&of) {
                    texts.insert(of, Rewritten { before: c.formula, merged: true });
                }
            }
        }
        let mut now = self.texts_now(texts.keys())?;
        // One that went after it was rewritten does not follow the cells back.
        let waits = |of: &TextOf| matches!(of, TextOf::Slot(slot) if !self.stands(*slot));
        let kept = texts.iter().filter_map(|(of, was)| {
            let now = now.remove(of)?;
            let other = now != was.before && (waits(of) || !moves_back(&was.before, &now));
            (was.merged || other).then(|| (of.clone(), was.before.clone(), now))
        });
        Ok(kept.collect())
    }

    /// The texts that the step of the change in progress has to keep. `moved`: it moved cells; `mixed`: see
    /// [`mixes`].
    pub(crate) fn texts_to_keep(&self, mut texts: BTreeMap<TextOf, Rewritten>, parts: &[Part], moved: bool, mixed: bool) -> Result<Vec<StepText>> {
        let at = self.txn_revision;
        let mut out = Vec::new();
        // Undo and redo bring a column before they move the cells, with the text that it had when it came or
        // went. That can have been before or after the cells moved.
        for part in parts.iter().filter(|_| moved) {
            let Part::Column { table, name, added, formula: Some((text, FormulaLanguage::Sheet)), .. } = part else { continue };
            if sheets_read(text).is_empty() {
                continue;
            }
            let of = TextOf::Column { table: table.clone(), column: name.clone() };
            let was = texts.remove(&of);
            let (before, after) = if *added {
                let Some(now) = self.formula_text(table, name)? else { continue };
                (text.clone(), now)
            } else {
                (was.map_or_else(|| text.clone(), |w| w.before), text.clone())
            };
            out.push(StepText { of, before, after, at });
        }
        out.extend(self.inexact(texts, mixed, &[])?.into_iter().map(|(of, before, after)| StepText { of, before, after, at }));
        Ok(out)
    }

    /// The mark of what each of these formulas over Tables says now ([`mark_of`]).
    pub(crate) fn marks_of(&self, slots: &BTreeSet<u32>) -> Result<BTreeMap<u32, u64>> {
        if slots.is_empty() {
            return Ok(BTreeMap::new());
        }
        Ok(storage::table_cells(&self.conn)?.iter().filter(|c| slots.contains(&c.slot)).map(|c| (c.slot, mark_of(&c.formula))).collect())
    }

    /// Give the formulas that the step keeps the text that they have when its cells are back, before the
    /// cells move. From here on they do not follow them in this change.
    pub(crate) fn put_texts(&mut self, undo: bool, what: &str) -> Result<()> {
        let kept = self.step.kept.clone();
        let now = self.texts_now(kept.iter().map(|t| &t.of))?;
        // One step can delete a column and add another of its name. Undo and redo brought what the last of
        // them left.
        let mut order: Vec<&StepText> = kept.iter().collect();
        if undo {
            order.reverse();
        }
        let mut put: BTreeMap<&TextOf, &str> = BTreeMap::new();
        for text in order {
            let (from, to) = text.sides(undo);
            // An earlier version can have changed one that comes back now.
            let back = matches!(&text.of, TextOf::Slot(slot) if !self.stands(*slot) && self.step.found.back.contains(slot));
            if now.get(&text.of).is_some_and(|now| back || now == from || now == to) {
                put.insert(&text.of, to);
            }
        }
        for text in kept.iter().filter(|t| !put.contains_key(&t.of)) {
            let Some(now) = now.get(&text.of) else { continue };
            match &text.of {
                // Only cells that moved give it another text.
                TextOf::Slot(slot) if self.stands(*slot) => bail!(Conflict::moved(format!("{what}: cells that formulas over Tables read were moved since; nothing was changed"))),
                // Somebody wrote another formula, which follows the cells like any other. But what it lost
                // since does not come back.
                TextOf::Column { column, .. } if lost_reference(now) && !lost_reference(text.sides(undo).1) => {
                    bail!(Conflict::values(format!("{what}: the formula of {column:?} changed since; nothing was changed")))
                }
                _ => {}
            }
        }
        for (of, to) in put {
            let changes = now.get(of).is_some_and(|now| now != to);
            match of {
                TextOf::Slot(slot) => {
                    if changes {
                        storage::set_table_cell_formula(&self.conn, *slot, to)?;
                    }
                    // A range can say the same with the cells and without them, and not show the same.
                    if changes || !ranges_of(to).is_empty() {
                        storage::clear_table_cell_value(&self.conn, *slot)?;
                    }
                    if let Some(standing) = &mut self.standing {
                        standing.remove(slot);
                    }
                }
                TextOf::Column { table, column } => {
                    if changes {
                        self.conn.execute("UPDATE _rf_columns SET formula = ? WHERE table_name = ? AND name = ?", params![to, table, column])?;
                        storage::update_table(&self.conn, table, None, None)?;
                        self.linked.insert(table.clone(), true);
                    }
                    self.step.put.insert(of.clone());
                }
            }
        }
        Ok(())
    }

    /// The formulas over Tables that an earlier version may have rewritten while they waited say the names
    /// that the sheets have by now.
    pub(crate) fn put_names(&self) -> Result<()> {
        let found = &self.step.found;
        if found.called.is_empty() {
            return Ok(());
        }
        for c in storage::table_cells(&self.conn)?.iter().filter(|c| found.loose.contains(&c.slot)) {
            if let Some(text) = with_names(&c.formula, &found.called) {
                storage::set_table_cell_formula(&self.conn, c.slot, &text)?;
                storage::clear_table_cell_value(&self.conn, c.slot)?;
            }
        }
        Ok(())
    }

    /// Whether a calculated column says what the step that is being undone or redone left: `text`, or what
    /// it keeps of it.
    pub(crate) fn column_as_kept(&self, table: &str, column: &str, text: &str, undo: bool) -> Result<bool> {
        let Some(now) = self.formula_text(table, column)? else { return Ok(false) };
        let of = TextOf::Column { table: table.to_string(), column: column.to_string() };
        let kept: Vec<&str> = self.step.kept.iter().filter(|t| t.of == of).map(|t| t.sides(undo).0).collect();
        Ok(if kept.is_empty() { now == text } else { kept.contains(&now.as_str()) })
    }

    /// The change in progress undid or redid `step`: it keeps what the way back needs.
    pub(crate) fn finish_flip(&mut self, step: u64, draft: StepDraft) -> Result<()> {
        let stored: Option<(Option<String>, bool)> =
            self.conn.query_row("SELECT sheets, done FROM _rf_steps WHERE step = ?", [step as i64], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let Some((Some(sheets), done)) = stored else { return Ok(()) };
        let mut foot: Footprint = serde_json::from_str(&sheets)?;
        let new = self.inexact(draft.texts, draft.mixed, &draft.kept)?;
        foot.texts = draft.kept;
        for (of, was, now) in new {
            // Moving the cells led to what it says on this side: an earlier version had put them back
            // without the texts, which are still right.
            if foot.texts.iter().any(|t| t.of == of && t.sides(done).0 == now) {
                continue;
            }
            foot.texts.retain(|t| t.of != of);
            let (before, after) = if done { (was, now) } else { (now, was) };
            foot.texts.push(StepText { of, before, after, at: self.txn_revision });
        }
        foot.waits = self.marks_of(&draft.went)?;
        let blocked = (foot.size() > limits::UNDO_STEP_BYTES).then_some(TOO_MUCH);
        if blocked.is_some() {
            foot.forget();
        }
        self.guard_cells(step, &foot, done)?;
        let now = serde_json::to_string(&foot)?;
        if now != sheets {
            self.conn.execute("UPDATE _rf_steps SET sheets = ?, blocked = coalesce(blocked, ?) WHERE step = ?", params![now, blocked, step as i64])?;
        }
        Ok(())
    }

    /// Whether an earlier version would get a formula over a Table wrong when it undoes this step (`done`) or redoes it.
    /// It does not know the kept texts and goes by where the cells are. A range that got shorter stays too short when its
    /// edge comes back. A lost reference stays `#REF!`, and 0.7.0 lets `IFERROR` hide that. So neither need have a mark.
    pub(crate) fn not_for_earlier_versions(foot: &Footprint, diffs: &[StepDiffs], done: bool) -> bool {
        let comes = if done { LineChange::Deleted } else { LineChange::Inserted };
        let lines: Vec<StepLines> = diffs.iter().flat_map(StepDiffs::lines).collect();
        // With one change to the lines, the edges that come back are among them. With several, any may be.
        let edge = |range: &RangeRef| match lines.as_slice() {
            [l] => {
                let lines = i64::from(l.at)..i64::from(l.at) + i64::from(l.count);
                let (ends, whole) = if l.rows { ((range.row, range.end_row), RangeForm::Columns) } else { ((range.column, range.end_column), RangeForm::Rows) };
                range.form != whole && (lines.contains(&i64::from(ends.0)) || lines.contains(&i64::from(ends.1)))
            }
            _ => true,
        };
        let short = |t: &StepText| {
            let (now, next) = t.sides(done);
            let lost = |text: &str| text.matches("#REF!").count();
            lost(now) > lost(next) || ranges_of(next).iter().any(edge)
        };
        lines.iter().any(|l| l.change == comes) && foot.texts.iter().any(short)
    }

    /// Store the cells of a step that was undone or redone with what keeps earlier versions from turning it, if that is
    /// needed, and without it if not.
    fn guard_cells(&self, step: u64, foot: &Footprint, done: bool) -> Result<()> {
        let cells: Option<Vec<u8>> = self.conn.query_row("SELECT cells FROM _rf_steps WHERE step = ?", [step as i64], |r| r.get(0))?;
        let Some(cells) = cells else { return Ok(()) };
        let guard = crate::steps::not_for_earlier_versions();
        let has = cells.ends_with(&guard);
        if foot.texts.is_empty() && !has {
            return Ok(());
        }
        let needs = Self::not_for_earlier_versions(foot, &crate::steps::unpack(&cells)?, done);
        if needs != has {
            let cells = if needs { [cells, guard].concat() } else { cells[..cells.len() - guard.len()].to_vec() };
            self.conn.execute("UPDATE _rf_steps SET cells = ? WHERE step = ?", params![cells, step as i64])?;
        }
        Ok(())
    }

    /// The texts that steps keep follow a Table or a column to its new name.
    pub(crate) fn kept_texts_follow(&mut self, renamed: &Renamed) -> Result<()> {
        let logged: Vec<(i64, String)> = {
            let mut stmt = self.conn.prepare("SELECT step, sheets FROM _rf_steps WHERE contains(sheets, '\"texts\":')")?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
            rows
        };
        // What the step being undone or redone keeps is stored when it is done.
        let flipping = self.is_flipping().map(|step| step as i64);
        for (step, sheets) in logged.into_iter().filter(|(step, _)| Some(*step) != flipping) {
            let mut foot: Footprint = serde_json::from_str(&sheets)?;
            foot.texts = foot.texts.into_iter().map(|t| renamed.kept(t)).collect();
            let now = serde_json::to_string(&foot)?;
            if now != sheets {
                self.conn.execute("UPDATE _rf_steps SET sheets = ? WHERE step = ?", params![now, step])?;
            }
        }
        let draft = &mut self.step;
        draft.kept = std::mem::take(&mut draft.kept).into_iter().map(|t| renamed.kept(t)).collect();
        draft.put = std::mem::take(&mut draft.put).into_iter().map(|of| renamed.of(of)).collect();
        draft.texts = std::mem::take(&mut draft.texts)
            .into_iter()
            .map(|(of, Rewritten { before, merged })| {
                let before = renamed.text(&of, before);
                (renamed.of(of), Rewritten { before, merged })
            })
            .collect();
        Ok(())
    }
}

// ------------------------------------------------------------------ the look before undo and redo

impl Workbook {
    /// Refuse to undo or redo a step when a formula that comes back with it would read other cells than it
    /// did.
    pub(crate) fn expect_same_cells(&self, flip: &Flip) -> Result<Found> {
        let _known = Remember::formulas();
        self.expect_own_moves_known(flip)?;
        self.expect_own_paste_known(flip)?;
        self.expect_own_edges_known(flip)?;
        let back = self.slots_back(flip);
        let loose = self.loose(flip, &back)?;
        let follow = loose.iter().filter(|(_, l)| l.ranges.as_ref().is_some_and(|r| !r.is_empty())).map(|(slot, _)| *slot).collect();
        let mut found = Found { back: back.keys().copied().collect(), loose: loose.keys().copied().collect(), follow, ..Found::default() };
        let others: Vec<&SheetStep> = flip.others().collect();
        let quiet = |foot: &Footprint| foot.tabs.is_empty() && foot.settings.is_empty();
        // What an earlier version did to sheets in the step itself can have changed what waits as well.
        let own = flip.ours() || flip.foot.is_none_or(quiet);
        if loose.is_empty() && own && others.iter().all(|o| o.foot.moved.is_empty() && quiet(&o.foot)) {
            return Ok(found);
        }
        let log = Log::new(self, flip)?;
        let after = log.after();
        let named = self.texts_back(flip, &log, &back, &loose)?;
        // Another step that is in force now and was not then, or the other way round.
        let turned = |at: u64, by: &dyn Fn(&SheetStep) -> bool| others.iter().find(|o| o.turned_since(at) && by(o)).map(|o| o.label.clone());
        let keeps: BTreeSet<&TextOf> = others.iter().flat_map(|o| o.foot.texts.iter().map(|t| &t.of)).collect();
        for (of, (at, _)) in named.formulas.iter().filter(|(of, _)| keeps.contains(of)) {
            if let Some(label) = turned(*at, &|o| o.foot.texts.iter().any(|t| t.of == *of)) {
                return flip.refuse(format!("cells that {} were moved since (“{label}”)", Whose::of(of).reads(&after)));
            }
        }
        for ((at, _), whose) in &named.spans {
            if let Some(label) = turned(*at, &|o| !o.foot.moved.is_empty()) {
                return flip.refuse(format!("rows, columns or cells were moved since (“{label}”), and {} several sheets at once", whose.reads(&after)));
            }
        }
        let mut left: Vec<(&Says, Read)> = Vec::new();
        for (says, (name, whose)) in &named.sheets {
            let reads = whose.reads(&after);
            let read = match log.reads(says, name, &reads)? {
                Ok(Some(read)) => read,
                Ok(None) => continue,
                Err(why) => return flip.refuse(why),
            };
            if says.follows == Follows::Cells {
                continue;
            }
            if let Some(label) = turned(says.when.0, &|o| o.foot.moved.contains(&read.sheet)) {
                return flip.refuse(format!("rows, columns or cells of “{name}” were moved since (“{label}”), and {reads} them"));
            }
            if says.follows == Follows::Left {
                left.push((says, read));
            }
        }
        // What nobody let follow for certain says the names of now.
        let (over, names): (Vec<_>, Vec<_>) = left.into_iter().partition(|(says, _)| says.over);
        if !loose.is_empty() {
            let sheets = over.iter().map(|(says, read)| (says.name.as_str(), read.sheet)).collect();
            self.expect_cells_known(flip, &log, &loose, &sheets)?;
        }
        found.called = over.into_iter().map(|(says, read)| (says.name.clone(), read.called)).collect();
        for (sheet, then) in log.comes().into_iter().filter(|_| !names.is_empty()) {
            let called = names.iter().map(|(says, read)| (says.name.clone(), then.get(&read.sheet).cloned().flatten().unwrap_or_else(|| read.called.clone())));
            found.names.push((sheet, called.collect()));
        }
        Ok(found)
    }

    /// The formulas over Tables that come back with a step, by slot, and whose they are.
    fn slots_back(&self, flip: &Flip) -> BTreeMap<u32, Whose> {
        let sheets = self.sheets();
        let texts = flip.diffs.iter().flat_map(|d| sheets.step_formulas(d, flip.undo()));
        let mut back: BTreeMap<u32, Whose> = texts.filter_map(|f| Some((slot_in(&f.text)?, Whose::of_step(f.sheet, f.name)))).collect();
        if let Some(foot) = flip.foot.filter(|_| flip.ours()) {
            // This version says which went. One that came and went within the step is not among them.
            back.retain(|slot, _| foot.waits.contains_key(slot) || foot.texts.iter().any(|t| t.of == TextOf::Slot(*slot)));
            for slot in foot.waits.keys() {
                back.entry(*slot).or_insert(Whose::OverTables);
            }
        }
        back
    }

    /// Of the formulas that come back, those that an earlier version may have rewritten while they waited. One
    /// that the step keeps the text of is right in any case.
    fn loose(&self, flip: &Flip, back: &BTreeMap<u32, Whose>) -> Result<BTreeMap<u32, Loose>> {
        let Some(foot) = flip.foot else { return Ok(BTreeMap::new()) };
        let kept = |slot: u32| foot.texts.iter().any(|t| t.of == TextOf::Slot(slot));
        let slots: Vec<u32> = back.keys().copied().filter(|slot| !self.stands(*slot) && !kept(*slot)).collect();
        if slots.is_empty() {
            return Ok(BTreeMap::new());
        }
        let as_it_went = |slot: &u32, text: &str| flip.ours() && foot.waits.get(slot) == Some(&mark_of(text));
        let texts: BTreeMap<u32, String> = storage::table_cells(&self.conn)?.into_iter().filter(|c| slots.contains(&c.slot) && !as_it_went(&c.slot, &c.formula)).map(|c| (c.slot, c.formula)).collect();
        if texts.is_empty() {
            return Ok(BTreeMap::new());
        }
        let trackers = self.sheets().trackers(&texts.keys().copied().collect::<Vec<_>>());
        let ranges = |slot: &u32, text: &str| -> Option<Vec<RangeRef>> { tracked(text, trackers.get(slot).map(String::as_str).unwrap_or_default())?.into_iter().collect() };
        Ok(texts.into_iter().map(|(slot, text)| (slot, Loose { ranges: ranges(&slot, &text), text })).collect())
    }

    /// Refuse when nothing tells which cell it is that a [`Loose`] formula names by itself, or where a range is
    /// that the sheet engine lost track of. `sheets`: those that they name, by what they say, in lowercase.
    fn expect_cells_known(&self, flip: &Flip, log: &Log, loose: &BTreeMap<u32, Loose>, sheets: &BTreeMap<&str, u32>) -> Result<()> {
        let (at, reads) = (flip.info.last, Whose::OverTables.reads(&Names::new()));
        let own = flip.foot.filter(|f| !f.ours(at));
        let by_name = |name: &str| sheets.get(name.to_lowercase().as_str()).copied();
        // Whether another formula read a cell of a sheet, so that an earlier version followed it there.
        let mut others_read: BTreeMap<u32, bool> = BTreeMap::new();
        // Rows and columns that an earlier version took while such a formula stood, and that were put back since.
        let back: Vec<&SheetStep> = flip.others().filter(|o| !o.foot.moved.is_empty() && o.turned_since(at)).collect();
        for other in &back {
            // An earlier version let what waits go along, up to the last time that it turned the step.
            let along = other.turns_after(at).filter(|turn| !other.foot.ours(*turn)).last().is_some_and(|turn| other.done_at(turn) == other.done);
            let Some(edges) = self.diffs_of(other.step)?.and_then(|diffs| self.edges(&diffs, !other.done, back.len() == 1, along)) else { continue };
            if loose.values().any(|formula| edges.lost(&formula.text, |sheet, name| log.names_of(sheet, at).contains(&name.to_lowercase()))) {
                let (label, again, this) = (&other.label, if other.done { "Undo" } else { "Redo" }, if flip.undo() { "undo" } else { "redo" });
                return flip.refuse(format!("cells that {reads} may have gone with “{label}”, and nothing tells which. {again} “{label}” first, and {this} this after that"));
            }
        }
        for formula in loose.values() {
            for cell in cells_read(&formula.text) {
                let Some(sheet) = by_name(&cell.sheet) else { continue };
                if own.is_some_and(|own| own.moved.contains(&sheet)) && may_have_moved(flip.diffs, sheet, &cell) {
                    return flip.refuse(format!("cells that {reads} were moved by the same change"));
                }
                for other in flip.others().filter(|o| o.foot.moved.contains(&sheet) && o.turned_by_earlier(at)) {
                    if self.diffs_of(other.step)?.is_some_and(|diffs| !may_have_moved(&diffs, sheet, &cell)) {
                        continue;
                    }
                    let read = match others_read.get(&sheet) {
                        Some(read) => *read,
                        None => {
                            let read = self.cells_read_since(flip, &log.names_of(sheet, at))?;
                            others_read.insert(sheet, read);
                            read
                        }
                    };
                    if read {
                        return flip.refuse(format!("cells that {reads} were moved since (“{}”)", other.label));
                    }
                }
            }
            if formula.ranges.is_some() {
                continue;
            }
            // The text followed until one change took the edge of a range. It is right when that was the first.
            for range in ranges_of(&formula.text) {
                let Some(sheet) = by_name(&range.sheet) else { continue };
                let moves = |diffs: &[StepDiffs]| diffs.iter().flat_map(StepDiffs::lines).filter(|l| l.sheet == sheet).count().max(1);
                let mut times = own.filter(|own| own.moved.contains(&sheet)).map_or(0, |_| moves(flip.diffs));
                for other in flip.others().filter(|o| o.foot.moved.contains(&sheet) && o.turns_after(at).next().is_some()) {
                    times += self.diffs_of(other.step)?.map_or(2, |diffs| moves(&diffs));
                    if times > 1 {
                        return flip.refuse(format!("cells that {reads} were moved since (“{}”)", other.label));
                    }
                }
                if times > 1 {
                    return flip.refuse(format!("cells that {reads} were moved by the same change"));
                }
            }
        }
        Ok(())
    }

    /// What the formulas over Tables and the calculated columns say that were there at some time since the step
    /// was last undone or redone. `None`: nothing tells.
    fn formulas_since(&self, flip: &Flip) -> Result<Option<BTreeSet<(TextOf, String)>>> {
        let at = flip.info.last;
        if unknown_since(&self.conn, at)? {
            return Ok(None);
        }
        let mut stood: BTreeSet<u32> = self.standing.clone().unwrap_or_default();
        for other in flip.others().filter(|o| o.turns_after(at).next().is_some()) {
            let Some(diffs) = self.diffs_of(other.step)? else { return Ok(None) };
            let sheets = self.sheets();
            let both = diffs.iter().flat_map(|d| sheets.step_formulas(d, true).into_iter().chain(sheets.step_formulas(d, false)));
            stood.extend(both.filter_map(|f| slot_in(&f.text)));
        }
        let cells = storage::table_cells(&self.conn)?.into_iter().filter(|c| stood.contains(&c.slot));
        let mut out: BTreeSet<(TextOf, String)> = cells.map(|c| (TextOf::Slot(c.slot), c.formula)).collect();
        let column = |table: &str, column: &str, text: &str| (TextOf::Column { table: table.to_string(), column: column.to_string() }, text.to_string());
        out.extend(self.all_sheet_formulas()?.iter().map(|(table, name, text)| column(table, name, text)));
        for (step, parts) in all_parts(&self.conn)? {
            for part in &parts {
                match part {
                    Part::Table(kept) => out.extend(crate::tablekeep::formulas_kept(&self.conn, step)?.iter().map(|(name, text)| column(&kept.table, name, text))),
                    _ => out.extend([brings(part, true), brings(part, false)].into_iter().flatten().map(|(table, name, text)| column(table, name, text))),
                }
            }
        }
        Ok(Some(out))
    }

    /// Whether one of these formulas ([`Self::formulas_since`]) reads a cell of a sheet by itself. `called`: the
    /// names of the sheet since then, in lowercase.
    fn cells_read_since(&self, flip: &Flip, called: &BTreeSet<String>) -> Result<bool> {
        let reads = |text: &str| lost_reference(text) || cells_read(text).iter().any(|c| called.contains(&c.sheet.to_lowercase()));
        Ok(self.formulas_since(flip)?.is_none_or(|formulas| formulas.iter().any(|(_, text)| reads(text))))
    }

    /// Before 0.8.0 nothing kept which formulas over Tables read a cell that another one was pasted over. Since
    /// then they say the same as those that went there with the other one. Undo takes the cell back, and all of
    /// them would go with it.
    fn expect_own_paste_known(&self, flip: &Flip) -> Result<()> {
        let earlier = flip.undo() && flip.foot.is_some_and(|f| !f.moved.is_empty() && !f.ours(flip.info.last));
        if !earlier || flip.parts.iter().any(|p| matches!(p, Part::Shift { .. })) {
            return Ok(());
        }
        // Where the cells went that formulas over Tables read: the step wrote their anchors too (`links.rs`).
        let went: Vec<CellRef> = {
            let sheets = self.sheets();
            let links = sheets.every_sheet().into_iter().find(|(_, name)| name == LINK_SHEET).map(|(sheet, _)| sheet);
            let written = flip.diffs.iter().flat_map(|d| sheets.step_formulas(d, false));
            written.filter(|f| f.sheet.is_some() && f.sheet == links).flat_map(|f| cells_read(&f.text)).collect()
        };
        if went.is_empty() {
            return Ok(());
        }
        let formulas = self.formulas_since(flip)?;
        let kept = |of: &TextOf| flip.kept().iter().any(|t| t.of == *of);
        // Once sheets got other names, the address in the step can be out of date.
        let renamed = flip.others().any(|o| !o.foot.tabs.is_empty() || !o.foot.settings.is_empty());
        for cell in went {
            let here = |c: &CellRef| (c.row, c.column) == (cell.row, cell.column) && (renamed || same(&c.sheet, &cell.sheet));
            let times = |(of, text): &(TextOf, String)| if kept(of) { 0 } else { cells_read(text).iter().filter(|c| here(c)).count() };
            if formulas.as_ref().is_none_or(|all| all.iter().map(times).sum::<usize>() > 1) {
                let (what, cell) = (flip.what, cell.text((false, false)));
                bail!(Conflict::moved(format!("{what}: a cell was pasted over {cell}, and nothing tells which formulas over Tables read the one that was there before. Move the cell back by hand, and check these formulas.")));
            }
        }
        Ok(())
    }

    /// Before 0.8.0 a formula over Tables kept its address when a whole row or column went that was an edge of a
    /// range in it. Putting the row back moves that address on, and it is the one of other cells then. The text
    /// does not tell that from a formula that is right, but what is left of its tracker does ([`Edges`]).
    fn expect_own_edges_known(&self, flip: &Flip) -> Result<()> {
        // A formula that waited while this version undid and redid the step is as it was before that.
        if flip.ours() && flip.foot.is_some_and(|f| f.ours(flip.info.step)) {
            return Ok(());
        }
        let Some(edges) = self.edges(flip.diffs, flip.undo(), true, false) else { return Ok(()) };
        let mut known = self.entered_since(flip)?;
        known.extend(flip.kept().iter().filter_map(|t| if let TextOf::Slot(slot) = t.of { Some(slot) } else { None }));
        let names = self.sheets().every_sheet();
        let called = |sheet: u32, name: &str| names.iter().any(|(id, called)| *id == sheet && same(called, name));
        for c in storage::table_cells(&self.conn)?.iter().filter(|c| self.stands(c.slot) && !known.contains(&c.slot)) {
            if !edges.lost(&c.formula, called) {
                continue;
            }
            let place = self.sheets().slot_cells().into_iter().find(|p| p.slot == c.slot).map_or_else(|| "a sheet cell".into(), |p| p.cell.text((false, false)));
            let (label, turn) = (&flip.info.label, if flip.undo() { "undo" } else { "redo" });
            bail!(Conflict::moved(format!("{}: the formula in {place} may have read cells that it took away, and nothing tells which. Clear that cell, {turn} “{label}” in Change history, and enter the formula again.", flip.what)));
        }
        Ok(())
    }

    /// What tells whether a formula lost an edge with the rows and columns that undoing (`undo`) or redoing a step
    /// puts back. `None`: it puts none back, or no formula ever lost one. That relies on the list of the sheet with
    /// the trackers: nothing is ever taken out of it, so a lost one is there as long as the file. `alone`: nothing
    /// else moved the cells. `along`: the formulas went along when the lines were put back.
    fn edges(&self, diffs: &[StepDiffs], undo: bool, alone: bool, along: bool) -> Option<Edges> {
        let out = if undo { LineChange::Deleted } else { LineChange::Inserted };
        let lines: Vec<StepLines> = diffs.iter().flat_map(StepDiffs::lines).collect();
        if !lines.iter().any(|l| l.change == out) {
            return None;
        }
        let (mut lost, mut whole, mut unread) = (Vec::new(), Vec::new(), false);
        for formula in self.sheets().past_trackers() {
            for part in formula.split("+ROWS(") {
                let part = part.strip_prefix("ROWS(").unwrap_or(part);
                match ends_of(part.strip_suffix(')').unwrap_or(part)) {
                    Some([Some(first), Some(last)]) => whole.push([first, last]),
                    Some(ends) => lost.push(ends),
                    None => unread |= part.contains("#REF!"),
                }
            }
        }
        (unread || !lost.is_empty()).then_some(Edges { lines, alone, along, lost, whole, unread })
    }

    /// The formulas over Tables that were first entered after the step was last undone or redone. A step that moves
    /// a cell writes the same formula again, and holds it as what was there before too. When nothing tells, a
    /// formula is not among them.
    fn entered_since(&self, flip: &Flip) -> Result<BTreeSet<u32>> {
        let (mut seen, mut new) = (BTreeSet::new(), BTreeSet::new());
        let mut steps = sheet_steps(&self.conn, 0)?;
        steps.sort_by_key(|step| step.step);
        for step in steps {
            let Some(diffs) = self.diffs_of(step.step)? else { continue };
            let sheets = self.sheets();
            let slots = |undo: bool| -> BTreeSet<u32> { diffs.iter().flat_map(|d| sheets.step_formulas(d, undo)).filter_map(|f| slot_in(&f.text)).collect() };
            let (before, after) = (slots(true), slots(false));
            if step.step > flip.info.last {
                new.extend(after.iter().copied().filter(|slot| !seen.contains(slot) && !before.contains(slot)));
            }
            seen.extend(before);
            seen.extend(after);
        }
        Ok(new)
    }

    /// Before 0.8.0 a step that moved cells and brought or took a calculated column kept one text of its
    /// formula, and nothing says whether that is from before or after the cells moved. The steps of now keep
    /// both ([`Self::texts_to_keep`]).
    fn expect_own_moves_known(&self, flip: &Flip) -> Result<()> {
        let Some(moved) = flip.foot.map(|f| &f.moved).filter(|m| !m.is_empty()) else { return Ok(()) };
        for (table, name, text) in flip.parts.iter().filter_map(|p| brings(p, flip.undo())) {
            let read = sheets_read(text);
            if read.is_empty() || flip.kept().iter().any(|t| matches!(&t.of, TextOf::Column { table: t, column } if t == table && column == name)) {
                continue;
            }
            let sheets = self.sheets().every_sheet();
            let called = |id: &u32| sheets.iter().find(|s| s.0 == *id).map(|s| s.1.to_lowercase());
            if moved.iter().any(|id| called(id).is_none_or(|name| read.contains(&name))) {
                return flip.refuse(format!("cells that the formula of {name:?} in {table:?} reads were moved by the same change"));
            }
        }
        Ok(())
    }

    /// What the formulas and names say that come back with a step, and when that was right. `back`: see
    /// [`Self::slots_back`].
    fn texts_back(&self, flip: &Flip, log: &Log, back: &BTreeMap<u32, Whose>, loose: &BTreeMap<u32, Loose>) -> Result<Named> {
        let (info, kept, undo) = (flip.info, flip.kept(), flip.undo());
        let mut out = Named::default();
        // The cells of the step say what they said when it was made. What waited since the last time it was
        // undone or redone says what it said then.
        let (made, last) = ((info.step, !undo), (info.last, !undo));
        let (formulas, taken) = {
            let sheets = self.sheets();
            let all = |undo: bool| flip.diffs.iter().flat_map(|d| sheets.step_formulas(d, undo)).collect::<Vec<_>>();
            // What redo deletes again comes back as it was the first time, not as it is now.
            (all(undo), if undo { Vec::new() } else { all(true) })
        };
        let taken = taken.into_iter().filter(|f| f.taken).map(|f| (f, (info.step, false)));
        // What a formula or a name lost with rows or columns is kept anew each time that they go.
        let formulas = formulas.into_iter().map(|f| {
            let when = if f.kept { last } else { made };
            (f, when)
        });
        for (f, when) in formulas.chain(taken) {
            if slot_in(&f.text).is_none() {
                let follows = f.sheet.filter(|_| f.follows).map_or(Follows::No, Follows::With);
                out.add(&f.text, when, false, follows, &Whose::of_step(f.sheet, f.name));
            }
        }
        // Formulas over Tables: the texts that the step keeps, and for others the one they have.
        let keeps: BTreeSet<&TextOf> = kept.iter().map(|t| &t.of).collect();
        let slots: Vec<TextOf> = back.keys().map(|slot| TextOf::Slot(*slot)).filter(|of| !keeps.contains(of)).collect();
        for (of, text) in self.texts_now(slots.iter())? {
            let TextOf::Slot(slot) = of else { continue };
            match loose.get(slot) {
                Some(formula) => out.loose(*slot, formula, last, &back[slot]),
                None if !self.stands(*slot) => out.over_tables(of.clone(), &text, last, &back[slot]),
                None => {}
            }
        }
        let now = self.texts_now(kept.iter().map(|t| &t.of))?;
        for t in kept {
            let counts = match &t.of {
                TextOf::Slot(slot) => self.stands(*slot) || back.contains_key(slot),
                TextOf::Column { table, column } => {
                    now.get(&t.of).is_some_and(|now| *now == t.before || *now == t.after)
                        || flip.parts.iter().any(|p| matches!(p, Part::Column { table: t, name, added, .. } if t == table && name == column && *added != undo))
                }
            };
            if counts {
                out.over_tables(t.of.clone(), t.sides(undo).1, (t.at, !undo), &Whose::of(&t.of));
            }
        }
        let mut column = |table: &str, column: &str, text: &str| {
            let of = TextOf::Column { table: table.to_string(), column: column.to_string() };
            if !keeps.contains(&of) {
                let whose = Whose::of(&of);
                out.over_tables(of, text, last, &whose);
            }
        };
        for part in flip.parts {
            match part {
                Part::Table(kept) if kept.away => crate::tablekeep::formulas_kept(&self.conn, info.step)?.iter().for_each(|(name, text)| column(&kept.table, name, text)),
                _ => brings(part, undo).into_iter().for_each(|(table, name, text)| column(table, name, text)),
            }
        }
        // The names of a deleted sheet wait with it. Earlier versions let them follow the names of sheets.
        let back: BTreeSet<u32> = log.comes().into_iter().map(|(sheet, _)| sheet).collect();
        for (name, text) in self.sheets().names_of_sheets(&back) {
            out.add(&text, last, false, Follows::Left, &Whose::Name(name));
        }
        Ok(out)
    }

    /// Refuse to take a sheet away that formulas over Tables elsewhere read, as deleting it is refused.
    /// `was`: the sheets before the cells were put back.
    pub(crate) fn expect_unread(&self, was: &Tabs, what: &str) -> Result<()> {
        let there = self.sheets().sheet_ids();
        for (_, name, _) in was.iter().filter(|(id, ..)| !there.contains(id)) {
            let read = name.to_lowercase();
            let lost: Vec<&TextOf> = self.step.texts.iter().filter(|(_, t)| sheets_read(&t.before).contains(&read)).map(|(of, _)| of).collect();
            if lost.is_empty() {
                continue;
            }
            let cells: HashMap<u32, CellRef> = self.sheets().slot_cells().into_iter().map(|p| (p.slot, p.cell)).collect();
            let mut users: Vec<String> = lost
                .iter()
                .map(|of| match of {
                    TextOf::Column { table, column } => format!("formula column {table}.{column:?}"),
                    TextOf::Slot(slot) => cells.get(slot).map_or_else(|| "a sheet cell".into(), |c| format!("sheet cell {}", c.text((false, false)))),
                })
                .collect();
            if users.len() > 5 {
                let more = users.len() - 5;
                users.truncate(5);
                users.push(format!("{more} more"));
            }
            bail!(Conflict::values(format!("{what}: “{name}” is read by {}; change or delete {} first", users.join(", "), if users.len() == 1 { "it" } else { "them" })));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    /// Row 2 was deleted. `B2:B3` of now was `B3:B4`, or it lost its edge. In doubt it is lost.
    #[test]
    fn a_range_is_healthy_only_when_its_longer_tracker_is_there() {
        use super::{ends_of, Edges, LineChange, StepLines};
        let lines = || vec![StepLines { sheet: 1, rows: true, at: 2, count: 1, change: LineChange::Deleted }];
        let lost = |formula: &str, trackers: &[&str], along: bool, unread: bool| {
            let ends = || trackers.iter().map(|t| ends_of(t).unwrap());
            let whole = ends().filter_map(|ends| if let [Some(first), Some(last)] = ends { Some([first, last]) } else { None }).collect();
            let gone = ends().filter(|ends| ends.contains(&None)).collect();
            Edges { lines: lines(), alone: true, along, lost: gone, whole, unread }.lost(formula, |_, name| name == "Plan")
        };
        let now = "SUM(goods[x],Plan!B2:B3)";
        assert!(!lost(now, &["Plan!R3C2:R4C2", "Plan!R2C2:R3C2"], false, false));
        assert!(lost(now, &["Plan!R3C2:R4C2", "#REF!:R2C2"], false, false), "both traces");
        assert!(lost(now, &["Plan!R2C2:R3C2"], false, false), "neither trace");
        assert!(lost(now, &["Plan!R3C2:R4C2"], false, true), "a lost one that cannot be read");
        assert!(lost(now, &["#REF!:R2C2"], false, false));
        assert!(!lost("SUM(goods[x],Plan!B4:B5)", &["#REF!:R2C2"], false, false), "further down");
        assert!(!lost("SUM(goods[x],Other!B2:B3)", &["#REF!:R2C2"], false, false), "another sheet");
        // It went along when the row was put back.
        let along = "SUM(goods[x],Plan!B3:B4)";
        assert!(!lost(along, &["Plan!R3C2:R4C2"], true, false));
        assert!(lost(along, &["#REF!:R2C2"], true, false));
        assert!(lost(now, &["Plan!R3C2:R4C2"], true, false), "it cannot stand there");
    }

    #[test]
    fn the_corners_in_a_tracker() {
        let corner = |row: u32, column: u32| Some((Some(row), Some(column)));
        for (text, ends) in [
            ("Plan!R2C2:R3C2", Some([corner(2, 2), corner(3, 2)])),
            ("'a+b'!R2C2:R3C2", Some([corner(2, 2), corner(3, 2)])),
            ("'it''s: 1!'!$AB$2:#REF!", Some([corner(2, 28), None])),
            ("#REF!:R2C2", Some([None, corner(2, 2)])),
            ("#REF!:$B", Some([None, Some((None, Some(2)))])),
            ("#REF!:$2", Some([None, Some((Some(2), None))])),
            ("#REF!:#REF!", Some([None, None])),
            ("#REF!", Some([None, None])),
            ("#REF!:what", None),
        ] {
            assert_eq!(super::ends_of(text), ends, "{text}");
        }
    }

    use ironcalc::base::UserModel;

    use super::*;

    fn named(formula: &str) -> Vec<String> {
        sheets_named(formula).into_iter().map(|(first, last)| last.map_or(first.clone(), |last| format!("{first}:{last}"))).collect()
    }

    #[test]
    fn the_sheets_that_a_formula_names() {
        assert_eq!(named("=Report!C1*2+Plan!$A$1"), ["Report", "Plan"]);
        assert_eq!(named("='My Sheet'!C1&'Bob''s'!A1"), ["My Sheet", "Bob's"]);
        assert_eq!(named("=SUM(First:Last!A1)+SUM('First One:Last'!A1:B2)"), ["First:Last", "First One:Last"]);
        assert_eq!(named("=Report!A1:Plan!B2"), ["Report", "Plan"]);
        assert_eq!(named("=Report!A1:B2*Été.1!A1"), ["Report", "Été.1"]);
        assert_eq!(named("=\"Plan!A1 \"\"Plan!A1\"\"\"&Report!A1"), ["Report"], "not in a text");
        assert_eq!(named("=IF(#REF!,Report!#REF!,#N/A)+#REF!A1"), ["Report"], "an error is no name");
        assert_eq!(named("=A1#/Report!C1"), ["Report"], "nor is what a formula fills");
        assert_eq!(named("=[1]Plan!A1+'[1]My Plan'!A1+[Other.xlsx]Plan!A1+Report!A1"), ["Report"], "other workbooks");
        assert_eq!(named("=Report!R1C3*R[-1]C[2]+Plan!R[1]C[0]:R[5]C[0]"), ["Report", "Plan"], "as the engine keeps it");
        assert_eq!(named("=SUM(Goods[Plan!x])*Goods[[#Totals],[a']!]]+Calc!C1"), ["Calc"], "over Tables");
        assert_eq!(named("=SUMIFS(Goods[x],Goods[[a]:[b]],'Other 2'!B1)"), ["Other 2"]);
        assert_eq!(named("=_rf_links!$B$5+_rf_spill_5!$A$1#"), [""; 0]);
        assert_eq!(named("=rate*2+1.5E-3"), [""; 0]);
    }

    #[test]
    fn the_slot_of_a_cell() {
        assert_eq!(slot_in("=_rf_links!$B$12"), Some(12));
        assert_eq!(slot_in("_rf_links!R12C2"), Some(12));
        assert_eq!(slot_in("=_rf_spill_7!$A$1#"), Some(7));
        assert_eq!(slot_in("_rf_spill_7!R1C1#"), Some(7));
        assert_eq!(slot_in("=Report!$B$12"), None);
    }

    #[test]
    fn a_text_that_moving_the_cells_back_gives_again() {
        assert!(moves_back("=SUM(Goods[x])*Calc!C5", "=SUM(Goods[x])*Calc!C6"));
        assert!(!moves_back("=SUM(Goods[x])*Calc!C5", "=SUM(Goods[x])*#REF!"));
        assert!(moves_back("=SUMIFS(Goods[x],Goods[y],\"a\")+SUM(Calc!C1:C5)", "=SUMIFS(Goods[x],Goods[y],\"a\")+SUM(Calc!C1:C6)"));
        assert!(!moves_back("=SUM(Goods[x])+SUM(Calc!C1:C5)", "=SUM(Goods[x])+SUM(Calc!C1:C4)"));
    }

    /// Marks are kept in files, and a later version reads them. So the two numbers here never change.
    #[test]
    fn the_mark_of_what_a_formula_names() {
        assert_eq!(mark_of("=SUM(Goods[x])"), 0xcbf2_9ce4_8422_2325, "no cell");
        let mark = mark_of("=SUM(Goods[x],Calc!$C$1:C5)*Plan!A2");
        assert_eq!(mark, 0x33e7_32e6_cd2a_1e74);
        assert_eq!(mark, mark_of("=SUM(Sales[y],calc!$C$1:C5)*plan!A2"), "a Table or a column got another name");
        for other in ["=SUM(Goods[x],Calc!$C$1:C6)*Plan!A2", "=SUM(Goods[x],Calc!$C$1:C5)*Plan!A$2", "=SUM(Goods[x],Calc!$C$1:C5)*Old!A2", "=SUM(Goods[x],Calc!$C$1:C5)*#REF!"] {
            assert_ne!(mark, mark_of(other), "{other}");
        }
    }

    #[test]
    fn the_cells_that_a_step_may_have_moved() {
        let step = |change: fn(&mut UserModel) -> Result<(), String>| {
            let mut m = UserModel::new_empty("step", "en", "UTC", "en").unwrap();
            change(&mut m).unwrap();
            vec![m.take_step(vec![1])]
        };
        let moved = |diffs: &[StepDiffs], row, column| may_have_moved(diffs, 1, &CellRef { sheet: "Sheet1".into(), row, column });
        let rows = step(|m| m.insert_rows(0, 3, 2));
        assert_eq!([2, 3, 9].map(|row| moved(&rows, row, 1)), [false, true, true]);
        let columns = step(|m| m.delete_columns(0, 3, 1));
        assert_eq!([2, 3, 9].map(|column| moved(&columns, 9, column)), [false, true, true]);
        // Row 5 goes up to 3, and the two above it go down.
        let up = step(|m| m.move_rows_action(0, 5, 1, -2));
        assert_eq!([2, 3, 4].map(|row| moved(&up, row, 1)), [false, true, true]);
        // A step without whole lines does not say from where it took a cell.
        assert!(moved(&step(|m| m.set_user_input(0, 5, 5, "1")), 1, 1));
    }

    #[test]
    fn a_formula_says_the_names_that_its_sheets_have() {
        let called = BTreeMap::from([("plan".to_string(), "Report".to_string()), ("report".to_string(), "Old one".to_string())]);
        let says = |formula: &str| with_names(formula, &called);
        assert_eq!(says("=SUM(Goods[x],Plan!$A2:A3)*Report!B$1+Calc!C1").as_deref(), Some("=SUM(Goods[x],Report!$A2:A3)*'Old one'!B$1+Calc!C1"), "all at once");
        assert_eq!(says("=SUM(Goods[x])*PLAN!A2").as_deref(), Some("=SUM(Goods[x])*Report!A2"));
        assert_eq!(says("=SUM(Goods[x],Plan!A:B)").as_deref(), Some("=SUM(Goods[x],Report!A:B)"));
        assert_eq!(says("=SUM(Goods[x],Calc!A2:A3)*Calc!C1&\"Plan!A2\""), None);
        let same = BTreeMap::from([("plan".to_string(), "Plan".to_string())]);
        assert_eq!(with_names("=SUM(Goods[x])*plan!A2", &same), None, "it finds the sheet as it is");
    }
}
