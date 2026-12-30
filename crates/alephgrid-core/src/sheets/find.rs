//! S.04: find and replace in sheets. Matches are cells whose shown value (or formula, when
//! asked) contains the text, or equals it with `whole`; found in row then column order. The
//! text may be a pattern: with wildcards, or a regular expression.
//! Replacing writes every changed cell in one edit, so it is one undo step.

use std::cmp::Ordering;

use anyhow::{anyhow, bail, Result};
use ironcalc::base::cell::CellValue;
use ironcalc::base::types::CellType;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{SheetInput, Sheets, MAX_BULK_CELLS};
use crate::{FindHit, FindResult};

/// What to look for in a sheet.
#[derive(Debug, Clone, Default, Deserialize, Serialize, TS)]
pub struct SheetSearch {
    pub text: String,
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub match_case: bool,
    /// The whole cell must equal the text.
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub whole: bool,
    /// Look in formulas (the cell's input) instead of shown values.
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub formulas: bool,
    /// `*` stands for any text, `?` for one character; `~` before one of them (or before
    /// another `~`) means the character itself.
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub wildcards: bool,
    /// The text is a regular expression, and `$1` in a replacement is its first group.
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub regex: bool,
}

/// Longest pattern, and the most memory a compiled one takes. The matching itself takes time
/// in proportion to the text, whatever the pattern.
const MAX_PATTERN: usize = 1_000;
const MAX_COMPILED: usize = 1 << 20;

/// A search made ready to look at many cells.
struct Finder<'a> {
    search: &'a SheetSearch,
    pattern: Option<Regex>,
}

impl Finder<'_> {
    fn hits(&self, cell: &str) -> bool {
        let s = self.search;
        if s.text.is_empty() {
            return false;
        }
        if let Some(p) = &self.pattern {
            return p.find_iter(cell).any(|m| !m.is_empty());
        }
        let (c, t) = if s.match_case { (cell.to_string(), s.text.clone()) } else { (cell.to_lowercase(), s.text.to_lowercase()) };
        if s.whole { c == t } else { c.contains(&t) }
    }

    /// What a matching cell would hold after a replacement, and whether it is entered with the
    /// quote mark of text; `None` when it stays as it is.
    fn changed(&self, hit: &Hit, with: &str) -> Option<(String, bool)> {
        let next = self.replace(&hit.text, with);
        match hit.holds {
            // A formula is changed only when formulas were searched; otherwise its value is.
            Holds::Other if hit.text.starts_with('=') && !self.search.formulas => None,
            Holds::Other => Some((next, false)).filter(|(next, _)| *next != hit.text),
            Holds::Text { marked } => {
                let marked = marked || next.starts_with(['=', '\'']);
                Some((next, marked)).filter(|(next, _)| *next != hit.text)
            }
            // The mark goes when it is replaced together with the text after it.
            Holds::Marked => {
                let before = format!("'{}", hit.text);
                let input = self.replace(&before, with);
                let marked = input.starts_with('\'') && input != next;
                Some((next, marked)).filter(|(next, marked)| *next != if *marked { &hit.text } else { &before }.as_str())
            }
        }
    }

    /// The cell's text with what was found replaced.
    fn replace(&self, input: &str, with: &str) -> String {
        let s = self.search;
        match &self.pattern {
            Some(p) if s.regex => p.replace_all(input, with).into_owned(),
            _ if s.whole => with.to_string(),
            // One match runs to the last place it can; the empty text after it is none.
            Some(p) => p.replace_all(input, |c: &regex::Captures| if c[0].is_empty() { String::new() } else { with.to_string() }).into_owned(),
            None if s.match_case => input.replace(&s.text, with),
            None => replace_any_case(input, &s.text, with),
        }
    }
}

/// A text with `*`, `?` and `~` as a regular expression.
fn wildcard_pattern(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' => out.push_str(".*"),
            '?' => out.push('.'),
            '~' if matches!(chars.peek(), Some('*' | '?' | '~')) => out.push_str(&regex::escape(&chars.next().unwrap_or('~').to_string())),
            c => out.push_str(&regex::escape(&c.to_string())),
        }
    }
    out
}

impl SheetSearch {
    fn finder(&self) -> Result<Finder<'_>> {
        let special = self.regex || self.wildcards && self.text.contains(['*', '?', '~']);
        if !special || self.text.is_empty() {
            return Ok(Finder { search: self, pattern: None });
        }
        if self.text.chars().count() > MAX_PATTERN {
            bail!("a pattern to look for takes at most {MAX_PATTERN} characters");
        }
        let body = if self.regex { self.text.clone() } else { wildcard_pattern(&self.text) };
        let body = if self.whole { format!("^(?:{body})$") } else { body };
        let pattern = RegexBuilder::new(&body).case_insensitive(!self.match_case).dot_matches_new_line(!self.regex).size_limit(MAX_COMPILED).build().map_err(|e| match e {
            regex::Error::CompiledTooBig(_) => anyhow!("this regular expression is too large"),
            // The last line of the message says what is wrong; the others draw the place.
            e => anyhow!("this is not a regular expression: {}", e.to_string().lines().last().unwrap_or_default().trim_start_matches("error: ")),
        })?;
        Ok(Finder { search: self, pattern: Some(pattern) })
    }
}

/// How many cells of a sheet match a search (S.04, all sheets).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SheetMatches {
    pub sheet: u32,
    pub name: String,
    pub matches: u64,
}

/// What a replacement in sheets would change.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct SheetReplacePreview {
    /// Cells that match.
    pub matches: u64,
    /// Those that would change.
    pub cells: u64,
    /// Those that stay because their value comes from a formula.
    pub formulas: u64,
    /// The first 50 that would change.
    pub sample: Vec<SheetReplaced>,
}

/// A cell before and after a replacement (1,000 characters of each).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SheetReplaced {
    pub sheet: String,
    pub row: u32,
    pub column: u32,
    pub before: String,
    pub after: String,
}

/// How many changed cells a preview shows, and how much of each.
const SAMPLE: usize = 50;
fn cut(text: String) -> String {
    match text.char_indices().nth(1_000) {
        Some((end, _)) => text[..end].to_string(),
        None => text,
    }
}

/// What a replacement in a cell is written as.
#[derive(Clone, Copy, PartialEq)]
enum Holds {
    /// The cell has the format Text and holds a text: the result is text. `marked`: with a quote mark.
    Text { marked: bool },
    /// Another format, and a text with the quote mark that keeps it one.
    Marked,
    /// The result is entered as a person would type it.
    Other,
}

/// A cell that matches a search.
struct Hit {
    row: u32,
    column: u32,
    holds: Holds,
    /// What a replacement changes: the text that the cell holds, without its quote mark; what a
    /// date shows; else the text of the editor.
    text: String,
    /// The cell holds a date or time.
    date: bool,
}

impl Sheets {
    /// The visible sheets with matching cells, in tab order, with their counts.
    pub fn find_all_sheets(&self, search: &SheetSearch) -> Result<Vec<SheetMatches>> {
        let mut out = Vec::new();
        for s in self.list() {
            let n = self.matches(s.index, search)?.len() as u64;
            if n > 0 {
                out.push(SheetMatches { sheet: s.index, name: s.name, matches: n });
            }
        }
        Ok(out)
    }

    /// [`Sheets::replace_all`] in every visible sheet, as one undo step. Returns how many
    /// cells changed.
    pub fn replace_all_sheets(&mut self, search: &SheetSearch, replacement: &str) -> Result<usize> {
        let found = self.find_all_sheets(search)?;
        let total: u64 = found.iter().map(|s| s.matches).sum();
        if total as usize > MAX_BULK_CELLS {
            bail!(crate::limits::TooLarge(format!("{total} cells match; at most {MAX_BULK_CELLS} can be replaced at once")));
        }
        let before = self.undo_groups.len();
        let mut n = 0;
        for s in found {
            n += self.replace_all(s.sheet, search, replacement)?;
        }
        // Every sheet's write forms one user step.
        while self.undo_groups.len() > before + 1 {
            let last = self.undo_groups.pop().unwrap_or(0);
            if let Some(prev) = self.undo_groups.last_mut() {
                *prev += last;
            }
        }
        Ok(n)
    }

    /// Every matching cell of a sheet, in row then column order (0-based).
    fn matches(&self, index: u32, search: &SheetSearch) -> Result<Vec<Hit>> {
        self.check_index(index)?;
        let finder = search.finder()?;
        let m = self.model()?;
        let ws = m.get_model().workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        let mut out = Vec::new();
        for (row, col, cell) in ws.sheet_data.cells() {
            let shown = m.get_formatted_cell_value(index, row, col).unwrap_or_default();
            if !search.formulas && !finder.hits(&shown) {
                continue;
            }
            let mut input = self.seen_content(index, row, col);
            let mut holds = Holds::Other;
            if cell.get_formula().is_none() {
                if let super::whatif::Held::Text(text) = self.held(index, (row - 1) as u32, (col - 1) as u32)? {
                    let style = m.get_cell_style(index, row, col).map_err(|e| anyhow!(e))?;
                    if style.num_fmt == super::TEXT_FORMAT {
                        (holds, input) = (Holds::Text { marked: style.quote_prefix }, text);
                    } else if style.quote_prefix && (!search.whole || search.regex) && (!search.formulas || finder.hits(&text) || !finder.hits(&input)) {
                        // (Where formulas are searched, the mark itself can be what is looked for.)
                        (holds, input) = (Holds::Marked, text);
                    }
                }
            }
            if !search.formulas || finder.hits(&input) {
                // A date is searched as it is shown, so its shown text is what is replaced.
                let date = matches!(*cell, ironcalc::base::types::Cell::NumberCell { .. })
                    && ironcalc::base::formatter::lexer::is_likely_date_number_format(&m.get_cell_style(index, row, col).map_err(|e| anyhow!(e))?.num_fmt);
                out.push(Hit { row: (row - 1) as u32, column: (col - 1) as u32, holds, text: if date && !search.formulas { shown } else { input }, date });
            }
        }
        out.sort_by_key(|h| (h.row, h.column));
        Ok(out)
    }

    /// [`Self::matches`] in the cells of `area` only, when there is one.
    fn matches_in(&self, index: u32, search: &SheetSearch, area: Option<super::CellArea>) -> Result<Vec<Hit>> {
        let mut all = self.matches(index, search)?;
        if let Some(a) = area {
            all.retain(|h| (a.row..a.row.saturating_add(a.rows)).contains(&h.row) && (a.column..a.column.saturating_add(a.columns)).contains(&h.column));
        }
        Ok(all)
    }

    /// What to enter for `after`, which replaces the text of `hit`, and what the preview shows for
    /// it when that is known without entering it. A part of a date or time that is replaced gives
    /// another one, entered as its number, and only when the cell then shows exactly `after`;
    /// `None` leaves the cell as it is. A whole cell is entered as a person would type it.
    fn entered(&self, index: u32, hit: &Hit, (after, marked): (String, bool), search: &SheetSearch) -> Result<Option<(String, Option<String>)>> {
        if hit.holds != Holds::Other {
            let value = if marked && !after.is_empty() { format!("'{after}") } else { after.clone() };
            let input = SheetInput { row: hit.row, column: hit.column, value, base: None };
            // (Text in a cell with the format Text stays text; no other cell is changed by this.)
            return Ok(Some((self.kept_as_text(index, &[input]).into_owned().remove(0).value, Some(after))));
        }
        if !hit.date {
            return Ok(Some((after.clone(), Some(after))));
        }
        if search.whole {
            let shown = (after.is_empty() || after.starts_with('=')).then(|| after.clone());
            return Ok(Some((after, shown)));
        }
        let super::whatif::Held::Number(old) = self.held(index, hit.row, hit.column)? else { return Ok(None) };
        let code = self.number_format(index, hit.row, hit.column)?;
        let new = if search.formulas && hit.text != self.shown_text(index, hit.row, hit.column)? {
            // The text of the editor was searched, and it is `yyyy-mm-dd`: the result must be one too.
            // A time without a day, `09:15:42`, stays one.
            let time = |t: &str| t.contains(':') && !t.contains('-');
            let full = time(&hit.text) && time(&after) || after.len() >= 10 && after.bytes().take(5).enumerate().all(|(i, b)| if i < 4 { b.is_ascii_digit() } else { b == b'-' });
            super::times::date_in(&after, &code).filter(|_| full).map(|n| (n, after))
        } else {
            super::times::replaced(old, &hit.text, &after, &code, !search.match_case)
        };
        Ok(new.map(|(n, shown)| (n.to_string(), Some(shown))))
    }

    /// What a cell of the number format `code` shows after `typed` is entered in it.
    fn shown_when_typed(code: &str, typed: &str) -> Result<String> {
        let mut trial = Sheets::from_bytes(None)?;
        let index = trial.create("Sheet1")?.index;
        trial.follow_dates(index, vec![(0, 0, code.to_string())])?;
        trial.set(index, &[SheetInput { row: 0, column: 0, value: typed.to_string(), base: None }])?;
        trial.shown_text(index, 0, 0)
    }

    /// What [`Self::replace_within`] (or, without a sheet, [`Self::replace_all_sheets`]) would do.
    pub fn replace_preview(&self, index: Option<u32>, search: &SheetSearch, replacement: &str, area: Option<super::CellArea>) -> Result<SheetReplacePreview> {
        let finder = search.finder()?;
        let mut out = SheetReplacePreview::default();
        let mut typed: std::collections::HashMap<(String, String), String> = Default::default();
        for s in self.list().into_iter().filter(|s| index.is_none_or(|i| i == s.index)) {
            for hit in self.matches_in(s.index, search, area)? {
                out.matches += 1;
                match finder.changed(&hit, replacement) {
                    Some(after) => {
                        let Some((value, after)) = self.entered(s.index, &hit, after, search)? else { continue };
                        out.cells += 1;
                        if out.sample.len() < SAMPLE {
                            let after = match after {
                                Some(after) => after,
                                None => {
                                    let key = (self.number_format(s.index, hit.row, hit.column)?, value);
                                    match typed.get(&key) {
                                        Some(shown) => shown.clone(),
                                        None => {
                                            let shown = Self::shown_when_typed(&key.0, &key.1)?;
                                            typed.insert(key, shown.clone());
                                            shown
                                        }
                                    }
                                }
                            };
                            out.sample.push(SheetReplaced { sheet: s.name.clone(), row: hit.row, column: hit.column, before: cut(hit.text), after: cut(after) });
                        }
                    }
                    None if hit.holds == Holds::Other && hit.text.starts_with('=') && !search.formulas => out.formulas += 1,
                    None => {}
                }
            }
        }
        Ok(out)
    }

    /// Matches of `search` from row `from` on (or, `backwards`, up to it), in
    /// `area` when there is one: at most two rows of hits, and the total count when `count` is set (as [`FindResult`] for tables).
    pub fn find(&self, index: u32, search: &SheetSearch, from: u64, backwards: bool, count: bool, area: Option<super::CellArea>) -> Result<FindResult> {
        let all = self.matches_in(index, search, area)?;
        let mut rows: Vec<FindHit> = Vec::new();
        let ordered: Vec<&Hit> = if backwards {
            all.iter().rev().filter(|h| (h.row as u64) <= from).collect()
        } else {
            all.iter().filter(|h| (h.row as u64) >= from).collect()
        };
        for hit in ordered {
            let (row, column) = (hit.row as u64, hit.column);
            if rows.last().is_some_and(|h| h.row == row) {
                rows.last_mut().unwrap().columns.push(column);
            } else if rows.len() == 2 {
                break;
            } else {
                rows.push(FindHit { row, columns: vec![column] });
            }
        }
        for h in &mut rows {
            h.columns.sort_unstable();
        }
        Ok(FindResult { matches: count.then_some(all.len() as u64), by_column: None, hits: rows })
    }

    /// Replace `search.text` with `replacement` in every matching cell's input (formulas
    /// included when `search.formulas`), as one undo step. Returns how many cells changed.
    pub fn replace_all(&mut self, index: u32, search: &SheetSearch, replacement: &str) -> Result<usize> {
        self.replace_within(index, search, replacement, None)
    }

    /// [`Sheets::replace_all`] in the cells of `area` only.
    pub fn replace_within(&mut self, index: u32, search: &SheetSearch, replacement: &str, area: Option<super::CellArea>) -> Result<usize> {
        if search.text.is_empty() {
            bail!("say what to replace");
        }
        let all = self.matches_in(index, search, area)?;
        if all.len() > MAX_BULK_CELLS {
            bail!(crate::limits::TooLarge(format!("{} cells match; at most {MAX_BULK_CELLS} can be replaced at once", all.len())));
        }
        let finder = search.finder()?;
        let mut inputs = Vec::new();
        for hit in all {
            if let Some(next) = finder.changed(&hit, replacement) {
                if let Some((value, _)) = self.entered(index, &hit, next, search)? {
                    inputs.push(SheetInput { row: hit.row, column: hit.column, value, base: None });
                }
            }
        }
        let n = inputs.len();
        if n > 0 {
            self.set(index, &inputs)?;
        }
        Ok(n)
    }
}

/// `text` with every case-insensitive occurrence of `find` replaced. Lowercasing can change
/// a character's length (`İ` → `i̇`, `ẞ` → `ß`), so a match in the lowercased text is mapped
/// back through the characters it came from; one that starts or ends inside a character's
/// lowercase form is not a match. Never slices `text` off a character boundary (run-3).
fn replace_any_case(text: &str, find: &str, with: &str) -> String {
    let needle: String = find.chars().flat_map(char::to_lowercase).collect();
    if needle.is_empty() {
        return text.to_string();
    }
    // `lower`, and for each of its bytes the byte offset in `text` of the character it came from.
    let mut lower = String::with_capacity(text.len());
    let mut origin = Vec::with_capacity(text.len() + 1);
    for (i, ch) in text.char_indices() {
        let start = lower.len();
        lower.extend(ch.to_lowercase());
        origin.resize(origin.len() + (lower.len() - start), i);
    }
    origin.push(text.len());
    // A byte of `lower` that begins one character's lowercase form.
    let starts_char = |k: usize| k == 0 || k == lower.len() || origin[k - 1] != origin[k];
    let mut out = String::with_capacity(text.len());
    let (mut copied, mut at) = (0, 0);
    while let Some(p) = lower[at..].find(&needle).map(|p| p + at) {
        let end = p + needle.len();
        if starts_char(p) && starts_char(end) {
            out.push_str(&text[copied..origin[p]]);
            out.push_str(with);
            copied = origin[end];
            at = end;
        } else {
            // Inside a character's lowercase form: look again from the next character.
            at = p + lower[p..].chars().next().map_or(1, char::len_utf8);
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// What the rows of a range are sorted by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum SortOn {
    #[default]
    Value,
    /// The colour of the cell.
    Fill,
    /// The colour of its text.
    Text,
}

/// One key of a range sort: a column of the range (0-based within it) and its direction.
#[derive(Debug, Clone, Default, Deserialize, Serialize, TS)]
pub struct SortBy {
    pub column: u32,
    /// Largest first; for a colour, the cells that have it last.
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub desc: bool,
    #[serde(default)]
    #[ts(optional, as = "Option<SortOn>")]
    pub on: SortOn,
    /// With `fill` and `text`: the colour (`#RRGGBB`) whose cells come first. Left out: cells
    /// without a colour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub color: Option<String>,
    /// The order of the values, such as Mon, Tue, …; others come after them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub list: Option<Vec<String>>,
    /// `a` before `A`, where they are otherwise the same.
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub match_case: bool,
}

/// Most levels of a sort, and most values of a list it goes by.
const MAX_LEVELS: usize = 64;
pub(crate) const MAX_LIST: usize = 1_000;

/// What a cell is compared by.
enum SortValue {
    Num(f64),
    Text(String),
    Bool(bool),
    Error,
    Empty,
}

impl SortValue {
    fn rank(&self) -> u8 {
        match self {
            SortValue::Num(_) => 0,
            SortValue::Text(_) => 1,
            SortValue::Bool(_) => 2,
            SortValue::Error => 3,
            SortValue::Empty => 4,
        }
    }

    fn compare(&self, other: &SortValue, match_case: bool) -> Ordering {
        match (self, other) {
            (SortValue::Num(a), SortValue::Num(b)) => a.total_cmp(b),
            (SortValue::Text(a), SortValue::Text(b)) => {
                a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| if match_case { b.cmp(a) } else { Ordering::Equal })
            }
            (SortValue::Bool(a), SortValue::Bool(b)) => a.cmp(b),
            _ => self.rank().cmp(&other.rank()),
        }
    }
}

impl SortBy {
    /// The place of a cell in the list.
    fn listed(&self, value: &SortValue, shown: &str) -> Option<usize> {
        let list = self.list.as_ref()?;
        if matches!(value, SortValue::Empty) {
            return None;
        }
        let exact = list.iter().position(|v| v == shown);
        if self.match_case { exact } else { exact.or_else(|| list.iter().position(|v| v.to_lowercase() == shown.to_lowercase())) }
    }
}

/// What one level sees of a row.
struct Seen {
    value: SortValue,
    listed: Option<usize>,
    /// Whether it has the colour asked for.
    colored: bool,
}

impl Sheets {
    fn sort_value(&self, index: u32, row: i32, column: i32) -> SortValue {
        let Ok(m) = self.model() else { return SortValue::Empty };
        if matches!(m.get_cell_type(index, row, column), Ok(CellType::ErrorValue)) {
            return SortValue::Error;
        }
        match m.get_model().get_cell_value_by_index(index, row, column) {
            Ok(CellValue::Number(n)) => SortValue::Num(n),
            Ok(CellValue::Boolean(b)) => SortValue::Bool(b),
            Ok(CellValue::String(s)) if !s.is_empty() => SortValue::Text(s),
            _ => SortValue::Empty,
        }
    }

    /// Sort the rows of `area` by `keys` (S.06), keeping a first header row when `header`,
    /// as one undo step. Numbers sort before text, empty cells last, and equal rows keep their
    /// order. Formulas and formats move with their row.
    pub fn sort_range(&mut self, index: u32, area: super::CellArea, keys: &[SortBy], header: bool) -> Result<()> {
        self.check_index(index)?;
        area.check("sort")?;
        if keys.is_empty() || keys.iter().any(|k| k.column >= area.columns) {
            bail!("sort by one or more columns of the range");
        }
        if keys.len() > MAX_LEVELS || keys.iter().any(|k| k.list.as_ref().is_some_and(|l| l.len() > MAX_LIST)) {
            bail!("a sort takes at most {MAX_LEVELS} levels, and a list {MAX_LIST} values");
        }
        let start = area.row + u32::from(header);
        if start + 1 >= area.row + area.rows {
            return Ok(()); // One row, or none, is in order.
        }
        let body = super::CellArea { row: start, rows: area.row + area.rows - start, ..area };
        self.carry_values(index, body, body, crate::sheetlabels::Along::Rows)?;
        let styles = self.style_grid(index, &body)?;
        #[allow(clippy::type_complexity)]
        let mut rows: Vec<(u32, Vec<(String, bool)>, Vec<Seen>)> = Vec::new();
        {
            let m = self.model()?;
            for dr in 0..body.rows {
                let row = (body.row + dr) as i32 + 1;
                let inputs = (0..body.columns)
                    .map(|dc| {
                        let column = (body.column + dc) as i32 + 1;
                        m.get_cell_content_to_carry(index, row, column).unwrap_or_default()
                    })
                    .collect();
                let seen = keys
                    .iter()
                    .map(|k| {
                        let column = (body.column + k.column) as i32 + 1;
                        let value = self.sort_value(index, row, column);
                        let listed = k.list.is_some().then(|| m.get_formatted_cell_value(index, row, column).unwrap_or_default()).and_then(|t| k.listed(&value, &t));
                        let look = &styles[dr as usize][k.column as usize];
                        let color = match k.on {
                            SortOn::Fill => super::format::rgb(&look.fill.color),
                            _ => super::format::rgb(&look.font.color).filter(|c| c != "#000000"),
                        };
                        Seen { value, listed, colored: color == k.color.as_ref().map(|c| c.to_uppercase()) }
                    })
                    .collect();
                rows.push((body.row + dr, inputs, seen));
            }
        }
        rows.sort_by(|(_, _, a), (_, _, b)| {
            for ((k, x), y) in keys.iter().zip(a).zip(b) {
                let ord = if k.on != SortOn::Value {
                    y.colored.cmp(&x.colored)
                } else {
                    // Empty cells are last either way.
                    match (matches!(x.value, SortValue::Empty), matches!(y.value, SortValue::Empty)) {
                        (true, true) => continue,
                        (true, false) => return Ordering::Greater,
                        (false, true) => return Ordering::Less,
                        _ => {}
                    }
                    match (x.listed, y.listed) {
                        (Some(i), Some(j)) => i.cmp(&j),
                        (Some(_), None) => Ordering::Less,
                        (None, Some(_)) => Ordering::Greater,
                        _ => x.value.compare(&y.value, k.match_case),
                    }
                };
                let ord = if k.desc { ord.reverse() } else { ord };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            Ordering::Equal
        });
        // Formulas move with their row, and their relative references are rewritten as a copy
        // to the new row would.
        let mut inputs = Vec::new();
        let mut looks = Vec::with_capacity(rows.len());
        for (i, (from, row, _)) in rows.into_iter().enumerate() {
            let to = start + i as u32;
            looks.push(styles[(from - start) as usize].clone());
            for (j, (v, text)) in row.into_iter().enumerate() {
                let column = area.column + j as u32;
                let value = if v.starts_with('=') && from != to { self.translate(&v, (from, column), (index, to, column))? } else { v };
                inputs.push((SheetInput { row: to, column, value, base: None }, text));
            }
        }
        // Formats are written only when they differ from row to row.
        let plain = looks.windows(2).all(|w| w[0] == w[1]);
        self.write(index, inputs, (!plain).then_some((body, looks)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheets::{CellArea, StylePatch};

    fn search(text: &str) -> SheetSearch {
        SheetSearch { text: text.into(), wildcards: true, ..Default::default() }
    }

    #[test]
    fn wildcards_stand_for_text_and_a_tilde_for_themselves() {
        let hits = |s: &SheetSearch, cell: &str| s.finder().unwrap().hits(cell);
        assert!(hits(&search("b*k"), "a Black cat") && !hits(&search("b*k"), "blue"));
        assert!(hits(&search("gr?y"), "grey") && !hits(&search("gr?y"), "gry"));
        assert!(hits(&search("what~?"), "What?") && !hits(&search("what~?"), "whats"));
        assert!(hits(&search("~~*"), "a ~ b") && !hits(&search("~~*"), "a b"));
        assert!(hits(&search("1.5"), "1.5") && !hits(&search("1.5"), "125"), "a point is a point");
        let whole = SheetSearch { whole: true, ..search("a*") };
        assert!(hits(&whole, "Abc") && !hits(&whole, "bac"));
        // Without wildcards the characters are themselves.
        let plain = SheetSearch { text: "a*".into(), ..Default::default() };
        assert!(hits(&plain, "ba*") && !hits(&plain, "abc"));
        assert_eq!(search("b*k").finder().unwrap().replace("a black cat", "red"), "a red cat");
        assert_eq!(search("*").finder().unwrap().replace("all", "$1"), "$1", "a replacement is taken as it is");
    }

    #[test]
    fn regular_expressions_find_and_replace_with_groups() {
        let s = SheetSearch { text: r"(\d+)-(\d+)".into(), regex: true, ..Default::default() };
        let f = s.finder().unwrap();
        assert!(f.hits("tel 12-34") && !f.hits("tel 1234"));
        assert_eq!(f.replace("tel 12-34", "$2/$1"), "tel 34/12");
        let bad = SheetSearch { text: "(".into(), regex: true, ..Default::default() }.finder().err().unwrap().to_string();
        assert!(bad.starts_with("this is not a regular expression: ") && !bad.contains('\n'), "{bad}");
        assert!(SheetSearch { text: "x{1000}{1000}{1000}".into(), regex: true, ..Default::default() }.finder().is_err(), "too large");
        assert!(!SheetSearch { text: "z*".into(), regex: true, ..Default::default() }.finder().unwrap().hits("abc"), "an empty match is none");
    }

    fn column(values: &[&str]) -> Sheets {
        let mut s = Sheets::from_bytes(None).unwrap();
        s.create("S").unwrap();
        s.set(0, &values.iter().enumerate().map(|(r, v)| SheetInput { row: r as u32, column: 0, value: v.to_string(), base: None }).collect::<Vec<_>>()).unwrap();
        s
    }
    fn shown(s: &Sheets, n: u32) -> Vec<String> {
        (1..=n as i32).map(|r| s.model().unwrap().get_formatted_cell_value(0, r, 1).unwrap()).collect()
    }
    fn all(n: u32) -> CellArea {
        CellArea { row: 0, column: 0, rows: n, columns: 1 }
    }

    #[test]
    fn a_sort_goes_by_a_list_by_case_and_by_colour() {
        let mut s = column(&["Wed", "other", "mon", "", "Tue"]);
        let list = Some(["Mon", "Tue", "Wed"].map(String::from).to_vec());
        s.sort_range(0, all(5), &[SortBy { list: list.clone(), ..Default::default() }], false).unwrap();
        assert_eq!(shown(&s, 5), ["mon", "Tue", "Wed", "other", ""]);
        s.sort_range(0, all(5), &[SortBy { list, desc: true, ..Default::default() }], false).unwrap();
        assert_eq!(shown(&s, 5), ["other", "Wed", "Tue", "mon", ""]);

        let mut s = column(&["B", "a", "A", "b", "TRUE", "3"]);
        s.sort_range(0, all(6), &[SortBy { match_case: true, ..Default::default() }], false).unwrap();
        assert_eq!(shown(&s, 6), ["3", "a", "A", "b", "B", "TRUE"]);

        let mut s = column(&["1", "2", "3", "4"]);
        let paint = |s: &mut Sheets, row: u32, fill: &str| s.set_style(0, CellArea { row, column: 0, rows: 1, columns: 1 }, &StylePatch { fill: Some(fill.into()), ..Default::default() }).unwrap();
        paint(&mut s, 1, "#FFCC00");
        paint(&mut s, 3, "#FFCC00");
        let by = |desc| [SortBy { on: SortOn::Fill, color: Some("#ffcc00".into()), desc, ..Default::default() }];
        s.sort_range(0, all(4), &by(false), false).unwrap();
        assert_eq!(shown(&s, 4), ["2", "4", "1", "3"]);
        let fill = |s: &Sheets, r: i32| super::super::format::rgb(&s.model().unwrap().get_cell_style(0, r, 1).unwrap().fill.color);
        assert_eq!([1, 2, 3, 4].map(|r| fill(&s, r).is_some()), [true, true, false, false], "the colour moves with the row");
        s.sort_range(0, all(4), &by(true), false).unwrap();
        assert_eq!(shown(&s, 4), ["1", "3", "2", "4"]);
        assert!(s.undo().unwrap());
        assert_eq!((shown(&s, 4), fill(&s, 1).is_some()), (["2", "4", "1", "3"].map(String::from).to_vec(), true));
    }
}
