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
//!   versions too. Following the address in place of refusing is for a later version.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{bail, Result};
use duckdb::{params, OptionalExt};
use ironcalc::base::{LineChange, StepDiffs, StepSheet};
use serde::{Deserialize, Serialize};

use crate::cellshift::CellShift;
use crate::limits;
use crate::links::sheets_read;
use crate::model::{Conflict, FormulaLanguage};
use crate::sheetlocks::Tabs;
use crate::sheets::{LINK_SHEET, SPILL_PREFIX};
use crate::steps::{Footprint, Part, SheetStep, StepInfo, TOO_MUCH};
use crate::storage;
use crate::table_formula::{lost_reference, references, rename_column, rename_table, rename_table_column, CellRef, FormulaError, Reference, Remember};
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

/// The sheets by stable id, with what they are called. `None`: a copy, which is named when it is made.
type Names = BTreeMap<u32, Option<String>>;

/// The sheets at an earlier revision, and what is known of the time since.
#[derive(Clone)]
struct Then {
    names: Names,
    /// Every name that a sheet has had since.
    had: BTreeMap<u32, BTreeSet<String>>,
    /// Sheets that were made since. One that undo or redo brought back is none of them.
    made: BTreeSet<u32>,
    /// Sheets changed by a step that keeps nothing to tell how, with its label.
    unsure: BTreeMap<u32, String>,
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

/// When a text was right: at this revision, with the step itself done or not.
type When = (u64, bool);

/// What the texts that come back name.
#[derive(Default)]
struct Named {
    /// By the sheet's name (lowercase), when the text was right, and whether it is a formula over Tables.
    sheets: BTreeMap<(String, When, bool), (String, Whose)>,
    /// Those that read several sheets at once.
    spans: BTreeMap<When, Whose>,
    /// Formulas over Tables that came or went with this step.
    formulas: Vec<(TextOf, When)>,
}

impl Named {
    fn add(&mut self, text: &str, when: When, over: bool, whose: &Whose) {
        if !text.contains('!') {
            return;
        }
        for (first, last) in sheets_named(text) {
            if last.is_some() {
                self.spans.entry(when).or_insert_with(|| whose.clone());
            }
            for name in std::iter::once(first).chain(last) {
                self.sheets.entry((name.to_lowercase(), when, over)).or_insert_with(|| (name, whose.clone()));
            }
        }
    }

    fn over_tables(&mut self, of: TextOf, text: &str, when: When, whose: &Whose) {
        self.add(text, when, true, whose);
        self.formulas.push((of, when));
    }
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn changes_of(diffs: &[StepDiffs]) -> Vec<StepSheet> {
    diffs.iter().flat_map(StepDiffs::sheet_changes).collect()
}

/// What undoing or redoing a step makes of the sheets, in order: what each is called after it
/// (`Some(None)`: not known), or `None` when it goes.
fn given(changes: &[StepSheet], undo: bool) -> Vec<(u32, Option<Option<&str>>)> {
    let mut out: Vec<_> = changes
        .iter()
        .map(|change| match change {
            StepSheet::Added { sheet, name } => (*sheet, (!undo).then_some(name.as_deref())),
            StepSheet::Removed { sheet, name } => (*sheet, undo.then_some(Some(name.as_str()))),
            StepSheet::Renamed { sheet, from, to } => (*sheet, Some(Some(if undo { from.as_str() } else { to.as_str() }))),
        })
        .collect();
    if undo {
        out.reverse();
    }
    out
}

fn play(names: &mut Names, changes: &[StepSheet], undo: bool) {
    for (sheet, name) in given(changes, undo) {
        match name {
            Some(name) => names.insert(sheet, name.map(str::to_string)),
            None => names.remove(&sheet),
        };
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

/// Why a text that names the sheet `name` does not read what it read, if so. `was`: the sheets when it
/// was right, `now`: those of now, both as the step leaves them. `moved` gives the step that moved cells
/// of a sheet since, `reads` who reads it.
fn read_otherwise(name: &str, over: bool, was: &Names, now: &Names, then: &Then, moved: impl Fn(u32) -> Option<String>, reads: &str) -> Option<String> {
    let called = |names: &Names| names.iter().find(|(_, n)| n.as_ref().is_some_and(|n| same(n, name))).map(|(id, _)| *id);
    let (before, there) = (called(was), called(now));
    let unsure = match (before, there) {
        (None, None) => then.unsure.values().next(),
        _ => before.and_then(|id| then.unsure.get(&id)).or_else(|| there.and_then(|id| then.unsure.get(&id))),
    };
    if let Some(label) = unsure {
        return Some(format!("“{name}” was changed since (“{label}”), and {reads} it"));
    }
    let lines = |id: u32| moved(id).map(|label| format!("rows, columns or cells of “{name}” were moved since (“{label}”), and {reads} them"));
    match (before, there) {
        (_, Some(sheet)) => {
            // A text follows the new names of a sheet. So it may have read another one that had such a name
            // and is gone.
            let of_another = |had: &String| was.iter().any(|(id, n)| *id != sheet && n.as_ref().is_some_and(|n| same(n, had)));
            let had = |is: &dyn Fn(&String) -> bool| then.had.get(&sheet).is_some_and(|had| had.iter().any(is));
            let new = before.is_some_and(|id| id != sheet)
                || had(&of_another)
                || match was.get(&sheet) {
                    Some(called) => called.is_none(),
                    // The sheet was away when the text was right, and came back since under the name that
                    // the text went on saying.
                    None => then.made.contains(&sheet) || had(&|had| !same(had, name)),
                };
            if new { Some(format!("there is a new sheet called “{name}”, and {reads} the one from before")) } else { lines(sheet) }
        }
        (Some(sheet), None) => match now.get(&sheet) {
            Some(Some(called)) => Some(format!("“{name}” is called “{called}” now, and {reads} it")),
            // A plain formula goes on naming a deleted sheet, and shows an error.
            _ if !over => lines(sheet),
            _ => Some(format!("“{name}” was deleted since, and {reads} it")),
        },
        // It named no sheet, and still names none.
        (None, None) => None,
    }
}

/// The size of each range of a formula over Tables, less one. A range without a colon is one cell of a
/// Table far down, which is there or not.
fn ranges(formula: &str) -> Vec<(u32, u32)> {
    if !formula.contains(':') {
        return Vec::new();
    }
    let size = |r: Reference| match r {
        Reference::Range { range: r, .. } => Some((r.end_row.saturating_sub(r.row), r.end_column.saturating_sub(r.column))),
        _ => None,
    };
    references(formula).map(|refs| refs.into_iter().filter_map(size).collect()).unwrap_or_default()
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
fn slot_in(content: &str) -> Option<u32> {
    let content = content.strip_prefix('=').unwrap_or(content);
    if let Some(rest) = content.strip_prefix(SPILL_PREFIX) {
        return rest.split_once('!')?.0.parse().ok();
    }
    let cell = content.strip_prefix(LINK_SHEET)?.strip_prefix('!')?;
    cell.strip_prefix("$B$").or_else(|| cell.strip_prefix('R')?.strip_suffix("C2"))?.parse().ok()
}

/// The sheets of this workbook that a formula names, as written; with the last one for a span of sheets
/// (`First:Last!A1`). Reads plain formulas in either notation, and those over Tables.
fn sheets_named(formula: &str) -> Vec<(String, Option<String>)> {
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
    fn stands(&self, slot: u32) -> bool {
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
            if now.get(&text.of).is_some_and(|now| now == from || now == to) {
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

    /// Whether a calculated column says what the step that is being undone or redone left: `text`, or what
    /// it keeps of it.
    pub(crate) fn column_as_kept(&self, table: &str, column: &str, text: &str, undo: bool) -> Result<bool> {
        let Some(now) = self.formula_text(table, column)? else { return Ok(false) };
        let of = TextOf::Column { table: table.to_string(), column: column.to_string() };
        let kept: Vec<&str> = self.step.kept.iter().filter(|t| t.of == of).map(|t| t.sides(undo).0).collect();
        Ok(if kept.is_empty() { now == text } else { kept.contains(&now.as_str()) })
    }

    /// The change in progress undid or redid `step`: it keeps what the way back needs. `kept` is what it
    /// kept so far, `texts` what was rewritten now; for `mixed` see [`mixes`].
    pub(crate) fn finish_flip(&mut self, step: u64, kept: Vec<StepText>, texts: BTreeMap<TextOf, Rewritten>, mixed: bool) -> Result<()> {
        let new = self.inexact(texts, mixed, &kept)?;
        if kept.is_empty() && new.is_empty() {
            return Ok(());
        }
        let stored: Option<(Option<String>, bool)> =
            self.conn.query_row("SELECT sheets, done FROM _rf_steps WHERE step = ?", [step as i64], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let Some((Some(sheets), done)) = stored else { return Ok(()) };
        let mut foot: Footprint = serde_json::from_str(&sheets)?;
        foot.texts = kept;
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
        let blocked = (foot.texts.iter().map(StepText::size).sum::<usize>() > limits::UNDO_STEP_BYTES).then_some(TOO_MUCH);
        if blocked.is_some() {
            foot.texts.clear();
        }
        self.conn.execute("UPDATE _rf_steps SET sheets = ?, blocked = coalesce(blocked, ?) WHERE step = ?", params![serde_json::to_string(&foot)?, blocked, step as i64])?;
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
    /// Refuse when a sheet that comes back, or gets its earlier name back, finds another one with it.
    pub(crate) fn expect_free_names(&self, diffs: &[StepDiffs], undo: bool, what: &str) -> Result<()> {
        let changes = changes_of(diffs);
        if changes.is_empty() {
            return Ok(());
        }
        let tabs = self.sheets().tabs();
        let mut names: Names = tabs.iter().map(|(id, name, _)| (*id, Some(name.clone()))).collect();
        for (sheet, name) in given(&changes, undo) {
            let Some(name) = name else {
                names.remove(&sheet);
                continue;
            };
            let other = names.iter().find(|(id, n)| **id != sheet && n.as_deref().zip(name).is_some_and(|(n, name)| same(n, name)));
            if let Some((other, Some(called))) = other {
                let hidden = tabs.iter().any(|(id, _, hidden)| id == other && *hidden);
                let first = if hidden { "Show it and rename it" } else { "Rename it" };
                bail!(Conflict::values(format!("{what}: there is a new sheet called “{called}”. {first}, and try again.")));
            }
            names.insert(sheet, name.map(str::to_string));
        }
        Ok(())
    }

    /// Refuse to undo or redo a step when a formula that comes back with it would read other cells than it
    /// did. `since` are the steps that changed sheets after this one was made.
    pub(crate) fn expect_same_cells(&self, info: &StepInfo, foot: Option<&Footprint>, parts: &[Part], diffs: &[StepDiffs], since: &[SheetStep], what: &str) -> Result<()> {
        let undo = info.done;
        let _known = Remember::formulas();
        let kept = foot.map(|f| f.texts.as_slice()).unwrap_or_default();
        self.expect_own_moves_known(foot, kept, parts, undo, what)?;
        let others: Vec<&SheetStep> = since.iter().filter(|o| o.step != info.step).collect();
        if others.iter().all(|o| o.foot.moved.is_empty() && o.foot.tabs.is_empty() && o.foot.settings.is_empty()) {
            return Ok(());
        }
        let own = changes_of(diffs);
        let named = self.texts_back(info, kept, parts, diffs, &own)?;
        // Another step that is in force now and was not then, or the other way round.
        let turned = |at: u64, by: &dyn Fn(&SheetStep) -> bool| others.iter().find(|o| o.turned_since(at) && by(o)).map(|o| o.label.clone());
        let after = {
            let mut names: Names = self.sheets().every_sheet().into_iter().map(|(id, name)| (id, Some(name))).collect();
            play(&mut names, &own, undo);
            names
        };
        let refused = |why: String| -> Result<()> { bail!(Conflict::moved(format!("{what}: {why}; nothing was changed"))) };
        let keeps: BTreeSet<&TextOf> = others.iter().flat_map(|o| o.foot.texts.iter().map(|t| &t.of)).collect();
        for (of, (at, _)) in named.formulas.iter().filter(|(of, _)| keeps.contains(of)) {
            if let Some(label) = turned(*at, &|o| o.foot.texts.iter().any(|t| t.of == *of)) {
                return refused(format!("cells that {} were moved since (“{label}”)", Whose::of(of).reads(&after)));
            }
        }
        for ((at, _), whose) in &named.spans {
            if let Some(label) = turned(*at, &|o| !o.foot.moved.is_empty()) {
                return refused(format!("rows, columns or cells were moved since (“{label}”), and {} several sheets at once", whose.reads(&after)));
            }
        }
        let revisions: BTreeSet<u64> = named.sheets.keys().map(|(_, (at, _), _)| *at).collect();
        let then = self.sheets_then(&revisions, (info.step, &own), since)?;
        // The sheets as the step leaves them when it is done, or not done.
        let left = |names: &Names, is: bool, wanted: bool| {
            let mut names = names.clone();
            if is != wanted {
                play(&mut names, &own, is);
            }
            names
        };
        let own_done = |at: u64| since.iter().find(|s| s.step == info.step).is_none_or(|s| s.done_at(at));
        let now: Names = self.sheets().every_sheet().into_iter().map(|(id, name)| (id, Some(name))).collect();
        let mut sides: BTreeMap<When, (Names, Names)> = BTreeMap::new();
        for ((_, when, over), (name, whose)) in &named.sheets {
            let (at, done) = *when;
            let Some(then) = then.get(&at) else { continue };
            let (was, is) = sides.entry(*when).or_insert_with(|| (left(&then.names, own_done(at), done), left(&now, info.done, done)));
            let moved = |id: u32| turned(at, &|o| o.foot.moved.contains(&id));
            if let Some(why) = read_otherwise(name, *over, was, is, then, moved, &whose.reads(&after)) {
                return refused(why);
            }
        }
        Ok(())
    }

    /// Before 0.8.0 a step that moved cells and brought or took a calculated column kept one text of its
    /// formula, and nothing says whether that is from before or after the cells moved. The steps of now keep
    /// both ([`Self::texts_to_keep`]).
    fn expect_own_moves_known(&self, foot: Option<&Footprint>, kept: &[StepText], parts: &[Part], undo: bool, what: &str) -> Result<()> {
        let Some(moved) = foot.map(|f| &f.moved).filter(|m| !m.is_empty()) else { return Ok(()) };
        for (table, name, text) in parts.iter().filter_map(|p| brings(p, undo)) {
            let read = sheets_read(text);
            if read.is_empty() || kept.iter().any(|t| matches!(&t.of, TextOf::Column { table: t, column } if t == table && column == name)) {
                continue;
            }
            let sheets = self.sheets().every_sheet();
            let called = |id: &u32| sheets.iter().find(|s| s.0 == *id).map(|s| s.1.to_lowercase());
            if moved.iter().any(|id| called(id).is_none_or(|name| read.contains(&name))) {
                bail!(Conflict::moved(format!("{what}: cells that the formula of {name:?} in {table:?} reads were moved by the same change; nothing was changed")));
            }
        }
        Ok(())
    }

    /// What the formulas and names say that come back with a step, and when that was right.
    fn texts_back(&self, info: &StepInfo, kept: &[StepText], parts: &[Part], diffs: &[StepDiffs], own: &[StepSheet]) -> Result<Named> {
        let undo = info.done;
        let mut out = Named::default();
        // The cells of the step say what they said when it was made. What waited since the last time it was
        // undone or redone says what it said then.
        let (made, last) = ((info.step, !undo), (info.last, !undo));
        let (formulas, taken) = {
            let sheets = self.sheets();
            let all = |undo: bool| diffs.iter().flat_map(|d| sheets.step_formulas(d, undo)).collect::<Vec<_>>();
            // What redo deletes again comes back as it was the first time, not as it is now.
            (all(undo), if undo { Vec::new() } else { all(true) })
        };
        let whose = |sheet: Option<u32>, name: &Option<String>| match (name, sheet) {
            (Some(name), _) => Whose::Name(name.clone()),
            (None, Some(sheet)) => Whose::On(sheet),
            (None, None) => Whose::OverTables,
        };
        let mut come: BTreeMap<u32, Whose> = BTreeMap::new();
        for f in &formulas {
            match slot_in(&f.text) {
                Some(slot) => drop(come.insert(slot, whose(f.sheet, &f.name))),
                None => out.add(&f.text, made, false, &whose(f.sheet, &f.name)),
            }
        }
        for f in taken.iter().filter(|f| f.taken && slot_in(&f.text).is_none()) {
            out.add(&f.text, (info.step, false), false, &whose(f.sheet, &f.name));
        }
        // Formulas over Tables: the texts that the step keeps, and for others the one they have.
        let keeps: BTreeSet<&TextOf> = kept.iter().map(|t| &t.of).collect();
        let slots: Vec<TextOf> = come.keys().map(|slot| TextOf::Slot(*slot)).filter(|of| !keeps.contains(of)).collect();
        for (of, text) in self.texts_now(slots.iter())? {
            let TextOf::Slot(slot) = of else { continue };
            if !self.stands(*slot) {
                out.over_tables(of.clone(), &text, last, &come[slot]);
            }
        }
        let now = self.texts_now(kept.iter().map(|t| &t.of))?;
        for t in kept {
            let counts = match &t.of {
                TextOf::Slot(slot) => self.stands(*slot) || come.contains_key(slot),
                TextOf::Column { table, column } => {
                    now.get(&t.of).is_some_and(|now| *now == t.before || *now == t.after)
                        || parts.iter().any(|p| matches!(p, Part::Column { table: t, name, added, .. } if t == table && name == column && *added != undo))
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
        for part in parts {
            match part {
                Part::Table(kept) if kept.away => crate::tablekeep::formulas_kept(&self.conn, info.step)?.iter().for_each(|(name, text)| column(&kept.table, name, text)),
                _ => brings(part, undo).into_iter().for_each(|(table, name, text)| column(table, name, text)),
            }
        }
        // The names of a deleted sheet wait with it.
        let there = self.sheets().sheet_ids();
        let back: BTreeSet<u32> = given(own, undo).into_iter().filter(|(id, name)| name.is_some() && !there.contains(id)).map(|(id, _)| id).collect();
        if !back.is_empty() {
            for (name, text) in self.sheets().names_of_sheets(&back) {
                out.add(&text, last, false, &Whose::Name(name));
            }
        }
        Ok(out)
    }

    /// The sheets as they were at each of these revisions: from now back through the steps that added,
    /// removed or renamed some. `own`: the step that is undone or redone, with what it does to the sheets.
    fn sheets_then(&self, revisions: &BTreeSet<u64>, own: (u64, &[StepSheet]), since: &[SheetStep]) -> Result<BTreeMap<u64, Then>> {
        let names: Names = self.sheets().every_sheet().into_iter().map(|(id, name)| (id, Some(name))).collect();
        let had = names.iter().map(|(id, name)| (*id, name.iter().cloned().collect())).collect();
        let mut then = Then { names, had, made: BTreeSet::new(), unsure: BTreeMap::new() };
        // The first of its revisions made a step, the next one undid it, and so on.
        let mut turns: Vec<(u64, &SheetStep, usize)> = since
            .iter()
            .filter(|s| !s.foot.tabs.is_empty() || !s.foot.settings.is_empty())
            .flat_map(|s| s.flips.iter().enumerate().map(move |(n, revision)| (*revision, s, n)))
            .collect();
        turns.sort_by_key(|(revision, ..)| std::cmp::Reverse(*revision));
        let mut changes: HashMap<u64, Option<Vec<StepSheet>>> = HashMap::from([(own.0, Some(own.1.to_vec()))]);
        let mut wanted = revisions.iter().rev().copied().peekable();
        let mut out = BTreeMap::new();
        for (revision, step, turn) in turns {
            while let Some(at) = wanted.next_if(|at| *at >= revision) {
                out.insert(at, then.clone());
            }
            if wanted.peek().is_none() {
                break;
            }
            let made = match changes.entry(step.step) {
                Entry::Occupied(known) => known.into_mut(),
                Entry::Vacant(new) => new.insert(self.diffs_of(step.step)?.map(|diffs| changes_of(&diffs))),
            };
            match made {
                Some(made) => {
                    if turn == 0 {
                        then.made.extend(made.iter().filter_map(|change| match change {
                            StepSheet::Added { sheet, .. } => Some(*sheet),
                            _ => None,
                        }));
                    }
                    play(&mut then.names, made, turn % 2 == 0);
                    for (id, name) in &then.names {
                        then.had.entry(*id).or_default().extend(name.clone());
                    }
                }
                None => step.foot.tabs.union(&step.foot.settings).for_each(|id| {
                    then.unsure.entry(*id).or_insert_with(|| step.label.clone());
                }),
            }
        }
        out.extend(wanted.map(|at| (at, then.clone())));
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

    fn sheets(names: &[(u32, &str)]) -> Names {
        names.iter().map(|(id, name)| (*id, Some(name.to_string()))).collect()
    }

    /// What is said when the text was right with `was`, and the sheets are `now`; `had` are names that they had
    /// in between, and the sheet `moved` had its cells moved since. One that is only in `now` was made since.
    fn said(name: &str, over: bool, was: &[(u32, &str)], now: &[(u32, &str)], had: &[(u32, &str)], moved: Option<u32>) -> Option<String> {
        let mut names_had: BTreeMap<u32, BTreeSet<String>> = BTreeMap::new();
        for (id, name) in now.iter().chain(had) {
            names_had.entry(*id).or_default().insert(name.to_string());
        }
        let known: BTreeSet<u32> = was.iter().chain(had).map(|(id, _)| *id).collect();
        let made = now.iter().map(|(id, _)| *id).filter(|id| !known.contains(id)).collect();
        let then = Then { names: sheets(was), had: names_had, made, unsure: BTreeMap::new() };
        read_otherwise(name, over, &sheets(was), &sheets(now), &then, |id| (moved == Some(id)).then(|| "insert rows".to_string()), "formulas read")
    }

    #[test]
    fn an_address_is_right_only_on_the_same_sheet() {
        let was = [(1, "Report"), (2, "Plan")];
        assert_eq!(said("report", true, &was, &was, &[], None), None, "nothing happened");
        assert_eq!(said("Report", true, &was, &was, &[], Some(2)), None, "cells of another sheet moved");
        assert!(said("Report", false, &was, &was, &[], Some(1)).unwrap().contains("were moved since (“insert rows”)"));
        assert!(said("Report", false, &was, &[(1, "Old"), (2, "Plan")], &[(1, "Report")], None).unwrap().contains("is called “Old” now"));
        // A text in a sheet follows its new name.
        assert_eq!(said("Old", false, &was, &[(1, "Old"), (2, "Plan")], &[(1, "Report")], None), None);
        // A new sheet has the name of a deleted one.
        assert!(said("Report", false, &was, &[(2, "Plan"), (3, "Report")], &[], None).unwrap().contains("there is a new sheet"));
        // Another one took the name of the deleted one and was renamed again: the text went with it.
        assert!(said("Later", false, &was, &[(2, "Later")], &[(2, "Plan"), (2, "Report")], None).unwrap().contains("there is a new sheet"));
        // Gone: a plain formula keeps the name, one over Tables has an error in its place.
        assert_eq!(said("Report", false, &was, &[(2, "Plan")], &[], None), None);
        assert!(said("Report", true, &was, &[(2, "Plan")], &[], None).unwrap().contains("was deleted since"));
        assert_eq!(said("Nowhere", false, &was, &was, &[], Some(1)), None);
        // It was away already when the text was right, and came back since: as it was, with other cells in the
        // place, or when another one that came back got its name.
        assert_eq!(said("Calc", false, &was, &[(1, "Report"), (2, "Plan"), (5, "Calc")], &[(5, "Calc")], None), None);
        assert!(said("Calc", false, &was, &[(1, "Report"), (2, "Plan"), (5, "Calc")], &[(5, "Calc")], Some(5)).unwrap().contains("were moved since"));
        assert!(said("Calc", false, &was, &[(1, "Report"), (2, "Plan"), (5, "Calc")], &[(5, "Other")], None).unwrap().contains("there is a new sheet"));
        assert!(said("Calc", false, &was, &[(1, "Report"), (2, "Plan"), (6, "Calc")], &[], None).unwrap().contains("there is a new sheet"));
    }

    #[test]
    fn a_step_is_played_both_ways() {
        let changes = [
            StepSheet::Removed { sheet: 1, name: "Report".into() },
            StepSheet::Added { sheet: 3, name: Some("Sheet1".into()) },
            StepSheet::Renamed { sheet: 3, from: "Sheet1".into(), to: "Report".into() },
        ];
        let mut names = sheets(&[(1, "Report"), (2, "Plan")]);
        play(&mut names, &changes, false);
        assert_eq!(names, sheets(&[(2, "Plan"), (3, "Report")]));
        play(&mut names, &changes, true);
        assert_eq!(names, sheets(&[(1, "Report"), (2, "Plan")]));
    }
}
