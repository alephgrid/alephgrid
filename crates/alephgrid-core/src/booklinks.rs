//! Cells of an imported file that read other workbooks. No other file is ever read here: the
//! cells hold the last values the file had, and this is the record of where those came from,
//! until the links are broken.

use std::collections::HashSet;

use anyhow::{bail, Result};
use ironcalc::base::outside::TakenFormula;
use ironcalc::base::StepLines;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sheetfollow::{line_after, SheetThing};
use crate::sheets::column_name;
use crate::workbook::Workbook;
use crate::Reader;

/// Most cells kept on record for a sheet.
const MAX_LINKS: usize = 20_000;
/// Most cells listed for a workbook.
const LISTED: usize = 2_000;

/// A cell whose value came from another workbook.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct BookLink {
    pub sheet: u32,
    pub row: u32,
    pub column: u32,
    /// The names of the workbooks its formula read, without folders.
    pub books: Vec<String>,
    /// The formula it had, or `as C3` for one that was filled from that cell.
    pub formula: String,
    /// The value it holds.
    pub value: String,
}

/// The links of a workbook.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct BookLinks {
    pub links: Vec<BookLink>,
    /// All of them; `links` lists the first ones.
    #[ts(type = "number")]
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Kept {
    row: u32,
    column: u32,
    books: Vec<String>,
    formula: String,
    /// What the cell held then: one that was written over is no longer a link.
    held: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SheetBookLinks {
    links: Vec<Kept>,
}

impl SheetThing for SheetBookLinks {
    const KEY: &'static str = "sheet_book_links";
    const NAME: &'static str = "links to other workbooks";
    fn follow(&mut self, line: &StepLines) -> bool {
        let before = self.links.clone();
        self.links.retain_mut(|l| {
            let at = if line.rows { &mut l.row } else { &mut l.column };
            line_after(*at, line).map(|to| *at = to).is_some()
        });
        before != self.links
    }
}

/// Where the references to other workbooks are in a formula, `[1]` in `[1]Sheet1!A1` or
/// `'[1]My sheet'!A1`: the span of the brackets and the number in them.
fn outside(formula: &str) -> Vec<(usize, usize, usize)> {
    let b = formula.as_bytes();
    let mut out = Vec::new();
    let (mut text, mut quoted, mut i) = (false, false, 0);
    while i < b.len() {
        match b[i] {
            b'"' if !quoted => text = !text,
            b'\'' if !text => quoted = !quoted,
            // `Table1[2024]` is a column: a name stands right before the bracket.
            b'[' if !text && (quoted || i == 0 || !(b[i - 1].is_ascii_alphanumeric() || matches!(b[i - 1], b'_' | b'.' | b'[' | b']') || b[i - 1] >= 128)) => {
                let digits = b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
                let end = i + 1 + digits;
                let sheet_follows = || {
                    let rest = &formula[end + 1..];
                    match rest.find('!') {
                        Some(at) if quoted => rest[..at].ends_with('\''),
                        Some(at) => !rest[..at].contains([' ', ',', ';', '(', ')', '+', '-', '*', '/', '&', '=', '<', '>', '[', ']', '"', '\'']),
                        None => false,
                    }
                };
                if digits > 0 && b.get(end) == Some(&b']') && sheet_follows() {
                    if let Ok(n) = formula[i + 1..end].parse() {
                        out.push((i, end + 1, n));
                    }
                    i = end;
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

pub(crate) fn reads_outside(formula: &str) -> bool {
    formula.contains('[') && !outside(formula).is_empty()
}

/// The last part of the address a file gives another workbook.
pub(crate) fn book_name(target: &str) -> String {
    let last = target.rsplit(['/', '\\']).next().unwrap_or(target);
    let (mut bytes, mut i, b) = (Vec::new(), 0, last.as_bytes());
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| b.get(i + 1..i + 3)).flatten().and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        bytes.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&bytes).chars().filter(|c| !c.is_control()).take(200).collect()
}

/// What an import took out of a sheet, to be kept once the sheet is in place.
pub(crate) struct TakenLinks {
    /// The sheet's name in the file.
    pub sheet: String,
    links: Vec<Kept>,
}

/// The record of the formulas taken out of `sheets`, whose books are named `books` in order.
pub(crate) fn record(taken: Vec<TakenFormula>, sheets: &[String], books: &[String]) -> Vec<TakenLinks> {
    let mut out: Vec<TakenLinks> = Vec::new();
    for t in taken {
        let Some(sheet) = sheets.get(t.sheet as usize) else { continue };
        let mut names: Vec<String> = Vec::new();
        let mut formula = format!("={}", t.formula);
        for (from, to, n) in outside(&formula).into_iter().rev() {
            let name = n.checked_sub(1).and_then(|i| books.get(i)).cloned().unwrap_or_else(|| format!("workbook {n}"));
            formula.replace_range(from..to, &format!("[{name}]"));
            if !names.contains(&name) {
                names.insert(0, name);
            }
        }
        if t.first != (t.row, t.column) {
            formula = format!("as {}{}", column_name(t.first.1 as u32 - 1), t.first.0);
        }
        if out.last().is_none_or(|l| l.sheet != *sheet) {
            out.push(TakenLinks { sheet: sheet.clone(), links: Vec::new() });
        }
        if let Some(l) = out.last_mut() {
            l.links.push(Kept { row: t.row as u32 - 1, column: t.column as u32 - 1, books: names, formula: formula.chars().take(500).collect(), held: String::new() });
        }
    }
    out
}

impl Workbook {
    /// Keep what an import took out, now that its sheets are in place.
    pub(crate) fn keep_book_links(&mut self, made: &[(String, u32)]) -> Result<Vec<String>> {
        let taken = self.sheets().take_outside();
        let mut notes = Vec::new();
        for mut t in taken {
            let Some((_, index)) = made.iter().find(|(n, _)| *n == t.sheet) else { continue };
            if t.links.len() > MAX_LINKS {
                notes.push(format!("{}: {} cells read other workbooks; the first {MAX_LINKS} are listed in Links.", t.sheet, t.links.len()));
                t.links.truncate(MAX_LINKS);
            }
            {
                let s = self.sheets();
                for l in &mut t.links {
                    l.held = s.typed_in(*index, l.row, l.column);
                }
            }
            self.put_thing(*index, &SheetBookLinks { links: t.links })?;
        }
        Ok(notes)
    }

    /// Forget the links to `book`, or to every other workbook: the cells keep their values.
    /// How many cells were freed.
    pub fn break_book_links(&mut self, book: Option<&str>) -> Result<usize> {
        if book.is_none() {
            // Nothing to break is no change, and no error.
            let mut any = false;
            let sheets = self.sheets().list();
            for info in sheets {
                any |= !self.thing::<SheetBookLinks>(info.index)?.links.is_empty();
            }
            if !any {
                return Ok(0);
            }
        }
        self.mutating("break_book_links", None, |wb| {
            let mut freed = 0;
            let sheets = wb.sheets().list();
            for info in sheets {
                let before: SheetBookLinks = wb.thing(info.index)?;
                let kept: Vec<Kept> = before.links.iter().filter(|l| book.is_some_and(|b| !l.books.iter().any(|n| n == b))).cloned().collect();
                if kept.len() < before.links.len() {
                    freed += before.links.len() - kept.len();
                    wb.put_thing(info.index, &SheetBookLinks { links: kept })?;
                }
            }
            if freed == 0 {
                bail!("no cell has a link to {}", book.unwrap_or("another workbook"));
            }
            Ok(freed)
        })
    }
}

impl Reader {
    /// The cells whose values came from other workbooks and are still what they were.
    pub fn book_links(&self) -> Result<BookLinks> {
        let mut out = BookLinks::default();
        let sheets = self.sheets().list();
        for info in sheets {
            let kept: SheetBookLinks = self.thing(info.index)?;
            let s = self.sheets();
            let mut seen = HashSet::new();
            for l in kept.links {
                if !seen.insert((l.row, l.column)) || s.typed_in(info.index, l.row, l.column) != l.held {
                    continue;
                }
                out.count += 1;
                if out.links.len() < LISTED {
                    let formula = if s.is_veiled(info.index, l.row as i32 + 1, l.column as i32 + 1) { "a hidden formula".to_string() } else { l.formula };
                    out.links.push(BookLink { sheet: info.index, row: l.row, column: l.column, books: l.books, formula, value: l.held.chars().take(200).collect() });
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_to_other_workbooks_are_told_from_columns() {
        for f in ["[1]Sheet1!A1", "SUM([2]Data!A1:B2)*2", "'[1]My sheet'!$A$1+1", "IF(A1>0,[1]S!A1,0)", "[1]!Total"] {
            assert!(reads_outside(f), "{f}");
        }
        for f in ["Table1[2024]", "Table1[[2024]:[2025]]", "\"[1]Sheet1!A1\"", "A1+B2", "Sales[1]&Sheet1!A1", "'It''s'!A1&\"[1]a!\""] {
            assert!(!reads_outside(f), "{f}");
        }
    }

    #[test]
    fn books_go_by_their_file_names() {
        assert_eq!(book_name("file:///C:\\Users\\a\\Budget%202026.xlsx"), "Budget 2026.xlsx");
        assert_eq!(book_name("../Plan.xlsx"), "Plan.xlsx");
        assert_eq!(book_name("50%.xlsx"), "50%.xlsx");
    }

    #[test]
    fn the_record_names_the_books() {
        let taken = |row, first| TakenFormula { sheet: 0, row, column: 2, formula: "[1]S!A1+'[2]T u'!B1".into(), first };
        let out = record(vec![taken(3, (3, 2)), taken(4, (3, 2))], &["Data".into()], &["a.xlsx".into(), "b.xlsx".into()]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].links[0].formula, "=[a.xlsx]S!A1+'[b.xlsx]T u'!B1");
        assert_eq!(out[0].links[0].books, ["a.xlsx", "b.xlsx"]);
        assert_eq!(out[0].links[1].formula, "as B3");
    }
}
