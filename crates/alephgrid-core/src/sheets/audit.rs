//! Formula auditing: the parts of a formula and what each gives (`Reader::sheet_formula_steps`),
//! common mistakes in cells (`Reader::sheet_checks`), and finding cells by what they are
//! (`Reader::sheet_special`). All of it only reads.

use std::collections::HashMap;

use anyhow::{anyhow, bail, Result};
use ironcalc::base::expressions::lexer::util::{get_tokens, MarkedToken};
use ironcalc::base::expressions::token::{OpSum, TokenType};
use ironcalc::base::expressions::types::ParsedReference;
use ironcalc::base::formula_part::PartValue;
use ironcalc::base::types::{Cell, FormulaValue, SpillValue};
use ironcalc::base::Model;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::links::slot_of;
use super::trace::{collect, Block, Ref};
use super::{column_name, CellArea, Sheets, MAX_COLUMNS, MAX_ROWS};
use crate::limits::TooLarge;

/// Workbooks with more cells outside Tables are not copied to step through a formula.
const MAX_COPIED: usize = 500_000;
/// Parts of one formula that are worked out.
const MAX_PARTS: usize = 200;
/// Brackets inside brackets that are followed.
const MAX_DEPTH: usize = 60;
/// Values shown of a range.
const SHOWN_VALUES: usize = 8;
/// Characters shown of one value.
const SHOWN_TEXT: usize = 200;
/// Cells looked at for one answer.
const MAX_LOOKED_AT: usize = 1_000_000;
/// Mistakes listed at once.
const MAX_CHECKS: usize = 1_000;
/// Areas listed at once.
const MAX_AREAS: usize = 1_000;

// ------------------------------------------------------------------ steps of a formula

/// One part of a formula and what it gives.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct FormulaStep {
    /// Where it stands in the formula, in characters; `end` is after it.
    pub start: u32,
    pub end: u32,
    /// Its value as a formula writes it: texts in quotes, several values in braces.
    pub value: String,
    pub error: bool,
}

/// A formula taken apart, in the order it is worked out. The last step is all of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct FormulaSteps {
    /// The formula as the cell shows it, with its `=`.
    pub formula: String,
    pub steps: Vec<FormulaStep>,
    /// Why there are fewer steps than parts, when that is so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
}

enum Part {
    /// A number, text or other constant: nothing to work out.
    Constant,
    /// A reference, a name, or something that is only worked out whole.
    Whole,
    /// An operator and its sides.
    Operator(Vec<Piece>),
    /// Brackets around one part.
    Brackets(Box<Piece>),
    Call(String, Vec<Option<Piece>>),
}

struct Piece {
    start: usize,
    end: usize,
    part: Part,
}

/// Functions that name values or call a function many times: their arguments have no value alone.
const WHOLE: [&str; 9] = ["LET", "LAMBDA", "MAP", "REDUCE", "SCAN", "MAKEARRAY", "BYROW", "BYCOL", "ISOMITTED"];

/// Takes a formula apart, with the precedence of the sheet engine's parser.
struct Pieces<'a> {
    tokens: &'a [MarkedToken],
    at: usize,
    depth: usize,
}

impl Pieces<'_> {
    fn peek(&self) -> Option<&TokenType> {
        self.tokens.get(self.at).map(|t| &t.token)
    }
    fn eat(&mut self, wanted: &TokenType) -> Option<usize> {
        (self.peek()? == wanted).then(|| {
            self.at += 1;
            self.tokens[self.at - 1].end as usize
        })
    }

    /// `level` 0 compares, 1 joins, 2 adds, 3 multiplies, 4 raises.
    fn binary(&mut self, level: usize) -> Option<Piece> {
        let next = |p: &mut Self| if level == 4 { p.signed() } else { p.binary(level + 1) };
        let mut left = next(self)?;
        while self.peek().is_some_and(|t| match t {
            TokenType::Compare(_) => level == 0,
            TokenType::And => level == 1,
            TokenType::Addition(_) => level == 2,
            TokenType::Product(_) => level == 3,
            TokenType::Power => level == 4,
            _ => false,
        }) {
            self.at += 1;
            let right = next(self)?;
            left = Piece { start: left.start, end: right.end, part: Part::Operator(vec![left, right]) };
        }
        Some(left)
    }

    fn expression(&mut self) -> Option<Piece> {
        self.depth += 1;
        let out = if self.depth > MAX_DEPTH { None } else { self.binary(0) };
        self.depth -= 1;
        out
    }

    fn signed(&mut self) -> Option<Piece> {
        let start = self.tokens.get(self.at)?.start as usize;
        let mut minus = false;
        while let Some(TokenType::Addition(op)) = self.peek() {
            minus |= *op == OpSum::Minus;
            self.at += 1;
        }
        let mut piece = self.range()?;
        if minus {
            // -5 is a number, not a step.
            let part = if matches!(piece.part, Part::Constant) { Part::Constant } else { Part::Operator(vec![piece_of(&mut piece)]) };
            piece = Piece { start, end: piece.end, part };
        }
        while let Some(end) = self.eat(&TokenType::Percent) {
            let part = if matches!(piece.part, Part::Constant) { Part::Constant } else { Part::Operator(vec![piece_of(&mut piece)]) };
            piece = Piece { start: piece.start, end, part };
        }
        Some(piece)
    }

    fn range(&mut self) -> Option<Piece> {
        let start = self.tokens.get(self.at)?.start as usize;
        let at = self.eat(&TokenType::At).is_some();
        let mut piece = self.primary()?;
        let mut whole = at;
        if let Some(end) = self.eat(&TokenType::Spill) {
            piece.end = end;
            whole = true;
        }
        if self.eat(&TokenType::Colon).is_some() {
            piece.end = self.primary()?.end;
            whole = true;
        }
        Some(if whole { Piece { start, end: piece.end, part: Part::Whole } } else { piece })
    }

    fn primary(&mut self) -> Option<Piece> {
        let token = self.tokens.get(self.at)?;
        let (start, end) = (token.start as usize, token.end as usize);
        self.at += 1;
        let mut piece = match &token.token {
            TokenType::Number(_) | TokenType::String(_) | TokenType::Error(_) => Piece { start, end, part: Part::Constant },
            // TRUE and TRUE()
            TokenType::Boolean(_) => {
                let end = if self.eat(&TokenType::LeftParenthesis).is_some() { self.eat(&TokenType::RightParenthesis)? } else { end };
                Piece { start, end, part: Part::Constant }
            }
            TokenType::Reference { .. } | TokenType::Range { .. } | TokenType::StructuredReference { .. } => Piece { start, end, part: Part::Whole },
            TokenType::LeftBrace => loop {
                let t = self.tokens.get(self.at)?;
                self.at += 1;
                if t.token == TokenType::RightBrace {
                    break Piece { start, end: t.end as usize, part: Part::Constant };
                }
            },
            TokenType::LeftParenthesis => {
                let inside = self.expression()?;
                if self.eat(&TokenType::Comma).is_some() {
                    // Several references in one argument.
                    loop {
                        self.expression()?;
                        if let Some(end) = self.eat(&TokenType::RightParenthesis) {
                            break Piece { start, end, part: Part::Whole };
                        }
                        self.eat(&TokenType::Comma)?;
                    }
                } else {
                    let end = self.eat(&TokenType::RightParenthesis)?;
                    Piece { start, end, part: Part::Brackets(Box::new(inside)) }
                }
            }
            TokenType::Ident(name) => {
                let name = name.to_uppercase();
                match self.peek() {
                    Some(TokenType::LeftParenthesis) => {
                        let (arguments, end) = self.arguments()?;
                        let plain = name.trim_start_matches("_XLFN.").trim_start_matches("_XLWS.").to_string();
                        let part = if WHOLE.contains(&plain.as_str()) { Part::Whole } else { Part::Call(plain, arguments) };
                        Piece { start, end, part }
                    }
                    _ => Piece { start, end, part: Part::Whole },
                }
            }
            _ => return None,
        };
        // A function that gives a function, called at once.
        while self.peek() == Some(&TokenType::LeftParenthesis) {
            let (_, end) = self.arguments()?;
            piece = Piece { start, end, part: Part::Whole };
        }
        Some(piece)
    }

    fn arguments(&mut self) -> Option<(Vec<Option<Piece>>, usize)> {
        self.eat(&TokenType::LeftParenthesis)?;
        let mut out = Vec::new();
        loop {
            if let Some(end) = self.eat(&TokenType::RightParenthesis) {
                out.push(None);
                return Some((out, end));
            }
            if self.eat(&TokenType::Comma).is_some() {
                out.push(None);
                continue;
            }
            out.push(Some(self.expression()?));
            if let Some(end) = self.eat(&TokenType::RightParenthesis) {
                return Some((out, end));
            }
            self.eat(&TokenType::Comma)?;
        }
    }
}

/// Moves a piece out, leaving a constant in its place.
fn piece_of(p: &mut Piece) -> Piece {
    Piece { start: p.start, end: p.end, part: std::mem::replace(&mut p.part, Part::Constant) }
}

/// The tokens of a formula's body, each from its first character (the lexer counts the blanks
/// before it), or `None` when it cannot be read.
fn marked(body: &str) -> Option<Vec<MarkedToken>> {
    let chars: Vec<char> = body.chars().collect();
    let mut tokens = get_tokens(body);
    for t in &mut tokens {
        if matches!(t.token, TokenType::Illegal(_)) {
            return None;
        }
        while t.start < t.end && chars.get(t.start as usize).is_some_and(|c| c.is_whitespace()) {
            t.start += 1;
        }
    }
    Some(tokens)
}

fn pieces(body: &str) -> Option<Piece> {
    let tokens = marked(body)?;
    let mut p = Pieces { tokens: &tokens, at: 0, depth: 0 };
    let out = p.expression()?;
    (p.at == tokens.len()).then_some(out)
}

fn shorten(text: &str) -> String {
    if text.chars().count() <= SHOWN_TEXT { text.to_string() } else { format!("{}…", text.chars().take(SHOWN_TEXT).collect::<String>()) }
}

/// Works the parts out, innermost first.
struct Stepper {
    model: Model<'static>,
    at: (u32, i32, i32),
    body: Vec<char>,
    steps: Vec<FormulaStep>,
    note: Option<String>,
}

impl Stepper {
    fn text(&self, v: &PartValue) -> String {
        match v {
            PartValue::Number(n) => ironcalc::base::number_format::format_number(*n, "general", "en").text,
            PartValue::Text(s) => format!("\"{}\"", shorten(s).replace('"', "\"\"")),
            PartValue::Boolean(b) => if *b { "TRUE" } else { "FALSE" }.into(),
            PartValue::Error(e) => e.clone(),
            PartValue::Empty => "0".into(),
            PartValue::Function => "LAMBDA".into(),
            PartValue::Array(rows, columns, first) => {
                let mut out = String::from("{");
                for (i, v) in first.iter().take(SHOWN_VALUES).enumerate() {
                    if i > 0 {
                        out.push_str(if *columns > 0 && i % columns == 0 { "; " } else { ", " });
                    }
                    out.push_str(&if *v == PartValue::Empty { String::new() } else { self.text(v) });
                }
                out.push_str(if rows * columns > SHOWN_VALUES { ", …}" } else { "}" });
                out
            }
            PartValue::Range { sheet, row1, column1, row2, column2 } => {
                if (row1, column1) == (row2, column2) {
                    return self.held(*sheet, *row1, *column1).unwrap_or_else(|| "0".into());
                }
                let mut out = String::from("{");
                let mut n = 0;
                'all: for r in *row1..=*row2 {
                    for c in *column1..=*column2 {
                        if n == SHOWN_VALUES {
                            out.push_str(", …");
                            break 'all;
                        }
                        if n > 0 {
                            out.push_str(if c == *column1 { "; " } else { ", " });
                        }
                        out.push_str(&self.held(*sheet, r, c).unwrap_or_default());
                        n += 1;
                    }
                }
                out.push('}');
                out
            }
        }
    }

    /// What a cell holds, as a formula writes it; `None` for an empty one.
    fn held(&self, sheet: u32, row: i32, column: i32) -> Option<String> {
        use ironcalc::base::cell::CellValue;
        let shown = || self.model.get_formatted_cell_value(sheet, row, column).unwrap_or_default();
        match self.model.get_cell_value_by_index(sheet, row, column).ok()? {
            CellValue::None => None,
            CellValue::String(s) if self.error_at(sheet, row, column) => Some(s),
            CellValue::String(s) => Some(self.text(&PartValue::Text(s))),
            CellValue::Boolean(b) => Some(self.text(&PartValue::Boolean(b))),
            CellValue::Number(_) => Some(shown()),
        }
    }

    fn error_at(&self, sheet: u32, row: i32, column: i32) -> bool {
        self.model.workbook.worksheet(sheet).ok().and_then(|ws| ws.cell(row, column).map(|c| is_error(&c))).unwrap_or(false)
    }

    fn work_out(&mut self, start: usize, end: usize) -> Option<PartValue> {
        if self.steps.len() >= MAX_PARTS {
            self.note.get_or_insert(format!("Only the first {MAX_PARTS} parts are shown."));
            return None;
        }
        let text: String = self.body[start..end].iter().collect();
        let value = match self.model.evaluate_part(&text, self.at.0, self.at.1, self.at.2) {
            Ok(v) => v,
            Err(e) => {
                self.note.get_or_insert(format!("A part could not be worked out by itself: {e}"));
                return None;
            }
        };
        // A reference to one cell is what the cell holds.
        let error = match &value {
            PartValue::Error(_) => true,
            PartValue::Range { sheet, row1, column1, row2, column2 } if (row1, column1) == (row2, column2) => self.error_at(*sheet, *row1, *column1),
            _ => false,
        };
        let single = marked(&text).filter(|t| t.len() == 1).and_then(|mut t| match t.remove(0).token {
            TokenType::Reference { sheet, row, column, .. } => Some((sheet, row, column)),
            _ => None,
        });
        let shown = single
            .and_then(|(sheet, row, column)| {
                let on = match sheet {
                    Some(name) => self.model.workbook.worksheets.iter().position(|w| w.get_name().eq_ignore_ascii_case(&name))? as u32,
                    None => self.at.0,
                };
                self.held(on, row, column)
            })
            .unwrap_or_else(|| self.text(&value));
        // From 1: the formula has its `=` first.
        self.steps.push(FormulaStep { start: start as u32 + 1, end: end as u32 + 1, value: shown, error });
        Some(value)
    }

    fn walk(&mut self, piece: &Piece) -> Option<PartValue> {
        match &piece.part {
            Part::Constant => {
                let text: String = self.body[piece.start..piece.end].iter().collect();
                self.model.evaluate_part(&text, self.at.0, self.at.1, self.at.2).ok()
            }
            Part::Whole => self.work_out(piece.start, piece.end),
            Part::Brackets(inside) => self.walk(inside),
            Part::Operator(sides) => {
                for s in sides {
                    self.walk(s);
                }
                self.work_out(piece.start, piece.end)
            }
            Part::Call(name, arguments) => {
                let walk = |me: &mut Self, i: usize| arguments.get(i).and_then(|a| a.as_ref()).and_then(|a| me.walk(a));
                match name.as_str() {
                    // Only the side that is taken is worked out.
                    "IF" => match walk(self, 0) {
                        Some(PartValue::Boolean(b)) => { walk(self, if b { 1 } else { 2 }); }
                        Some(PartValue::Number(n)) => { walk(self, if n != 0.0 { 1 } else { 2 }); }
                        Some(PartValue::Empty) => { walk(self, 2); }
                        Some(PartValue::Array(..)) => { walk(self, 1); walk(self, 2); }
                        _ => {}
                    },
                    "IFERROR" | "IFNA" => {
                        if let Some(PartValue::Error(e)) = walk(self, 0) {
                            if name == "IFERROR" || e == "#N/A" {
                                walk(self, 1);
                            }
                        }
                    }
                    "CHOOSE" => {
                        if let Some(PartValue::Number(n)) = walk(self, 0) {
                            if (1.0..255.0).contains(&n) {
                                walk(self, n as usize);
                            }
                        }
                    }
                    // Conditions in turn, up to the first that holds.
                    "IFS" => {
                        for i in (0..arguments.len()).step_by(2) {
                            match walk(self, i) {
                                Some(PartValue::Boolean(false) | PartValue::Empty) => {}
                                Some(PartValue::Number(0.0)) => {}
                                Some(PartValue::Boolean(true) | PartValue::Number(_)) => { walk(self, i + 1); break; }
                                _ => break,
                            }
                        }
                    }
                    "SWITCH" => { walk(self, 0); }
                    _ => (0..arguments.len()).for_each(|i| { walk(self, i); }),
                }
                self.work_out(piece.start, piece.end)
            }
        }
    }
}

// ------------------------------------------------------------------ mistakes

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CheckKind {
    /// The formula gives an error.
    Error,
    /// A number held as text, which sums leave out.
    NumberAsText,
    /// The formulas on both sides are the same, and this one is another.
    Differs,
    /// The cells next to the range it reads hold numbers too.
    LeavesOut,
}

/// A cell that may hold a mistake.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SheetCheck {
    pub row: u32,
    pub column: u32,
    pub kind: CheckKind,
    /// What the cell holds.
    pub input: String,
    /// What it would hold without the mistake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fix: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct SheetChecks {
    pub checks: Vec<SheetCheck>,
    /// There are more than are listed.
    pub more: bool,
}

fn is_error(c: &Cell) -> bool {
    matches!(
        c,
        Cell::ErrorCell { .. }
            | Cell::CellFormula { v: FormulaValue::Error { .. }, .. }
            | Cell::ArrayFormula { v: FormulaValue::Error { .. }, .. }
            | Cell::SpillCell { v: SpillValue::Error(_), .. }
    )
}

/// The number a text reads as, for a text somebody meant as one: no leading zeros (`007` is a
/// code) and no more digits than a number keeps.
fn number_in(text: &str) -> Option<String> {
    let t = text.trim();
    let digits = t.strip_prefix(['-', '+']).unwrap_or(t);
    let digits = digits.strip_suffix('%').unwrap_or(digits);
    let plain = digits.replace(',', "");
    let (whole, part) = plain.split_once('.').unwrap_or((&plain, ""));
    let all = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !all(whole) || !all(part) || (whole.len() > 1 && whole.starts_with('0')) || whole.len() + part.len() > 15 {
        return None;
    }
    // Commas only where thousands are.
    if digits.contains(',') {
        let groups: Vec<&str> = digits.split('.').next().unwrap_or("").split(',').collect();
        if groups[0].is_empty() || groups[0].len() > 3 || groups[1..].iter().any(|g| g.len() != 3) || part.contains(',') {
            return None;
        }
    }
    Some(t.trim_start_matches('+').replace(',', ""))
}

/// A range's text with other rows and columns, `$` kept.
fn range_text(left: &ParsedReference, right: &ParsedReference, to: &Block) -> String {
    let side = |p: &ParsedReference, r: i32, c: i32| {
        format!("{}{}{}{}", if p.absolute_column { "$" } else { "" }, column_name(c as u32 - 1), if p.absolute_row { "$" } else { "" }, r)
    };
    format!("{}:{}", side(left, to.r0, to.c0), side(right, to.r1, to.c1))
}

// ------------------------------------------------------------------ cells by what they are

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SpecialKind {
    Blanks,
    Formulas,
    Constants,
    Errors,
    /// Cells with a colour rule or allowed values.
    Rules,
    Notes,
    /// Cells that no hidden row or column takes out of sight.
    Visible,
    /// The block of filled cells around the cell.
    Region,
    /// The cells one formula fills.
    Array,
}

/// The cells that were looked for, as areas that do not overlap, from the top.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct SpecialCells {
    pub areas: Vec<CellArea>,
    /// Cells in all of them, those not listed too.
    #[ts(type = "number")]
    pub cells: u64,
    /// There are more areas than are listed.
    pub more: bool,
}

/// Puts cells together to areas: along rows first, then equal runs under each other.
#[derive(Default)]
struct Areas {
    done: Vec<CellArea>,
    /// Areas that end on the row before, or on this one, by first column and width.
    open: HashMap<(u32, u32), CellArea>,
    cells: u64,
}

impl Areas {
    /// Runs come by row, then by column.
    fn run(&mut self, row: u32, column: u32, columns: u32, rows: u32) {
        self.cells += columns as u64 * rows as u64;
        match self.open.get_mut(&(column, columns)) {
            Some(a) if a.row + a.rows == row => a.rows += rows,
            _ => {
                if let Some(a) = self.open.insert((column, columns), CellArea { row, column, rows, columns }) {
                    self.done.push(a);
                }
            }
        }
    }
    fn close(mut self) -> SpecialCells {
        self.done.extend(self.open.into_values());
        self.done.sort_unstable_by_key(|a| (a.row, a.column));
        let more = self.done.len() > MAX_AREAS;
        self.done.truncate(MAX_AREAS);
        SpecialCells { areas: self.done, cells: self.cells, more }
    }
}

fn overlap(a: &CellArea, b: &CellArea) -> Option<CellArea> {
    let (r0, c0) = (a.row.max(b.row), a.column.max(b.column));
    let r1 = (a.row as u64 + a.rows as u64).min(b.row as u64 + b.rows as u64);
    let c1 = (a.column as u64 + a.columns as u64).min(b.column as u64 + b.columns as u64);
    (r1 > r0 as u64 && c1 > c0 as u64).then(|| CellArea { row: r0, column: c0, rows: (r1 - r0 as u64) as u32, columns: (c1 - c0 as u64) as u32 })
}

/// Lengths of the runs of `true` in `n` lines: where each starts and how long it is.
fn runs(n: u32, mut on: impl FnMut(u32) -> bool) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for i in 0..n {
        if on(i) {
            match out.last_mut() {
                Some((s, len)) if *s + *len == i => *len += 1,
                _ => out.push((i, 1)),
            }
        }
    }
    out
}

impl Sheets {
    /// A formula taken apart, in the order it is worked out, with what each part gives now.
    fn formula_steps(&self, index: u32, row: u32, column: u32) -> Result<FormulaSteps> {
        self.check_index(index)?;
        let m = self.model()?;
        let (r, c) = (row as i32 + 1, column as i32 + 1);
        let content = m.get_cell_content(index, r, c).map_err(|e| anyhow!(e))?;
        if self.is_veiled(index, r, c) {
            bail!("the formula of this cell is hidden");
        }
        if !content.starts_with('=') {
            bail!("the cell holds no formula");
        }
        let formula = self.shown_input(index, content.clone());
        let shown = m.get_formatted_cell_value(index, r, c).map_err(|e| anyhow!(e))?;
        let error = m.get_model().workbook.worksheet(index).ok().and_then(|ws| ws.cell(r, c).map(|c| is_error(&c))).unwrap_or(false);
        let all = FormulaStep { start: 1, end: formula.chars().count() as u32, value: shown, error };
        let only = |formula: String, note: &str| Ok(FormulaSteps { formula, steps: vec![all.clone()], note: Some(note.into()) });
        if slot_of(&content).is_some() {
            return only(formula, "This formula reads a Table: only its result is shown.");
        }
        let body = formula[1..].to_string();
        let Some(piece) = pieces(&body) else { return only(formula, "This formula could not be taken apart: only its result is shown.") };
        if m.get_model().workbook.worksheets.iter().map(|w| w.sheet_data.cells().count()).sum::<usize>() > MAX_COPIED {
            bail!(TooLarge(format!("stepping through a formula works in workbooks with at most {MAX_COPIED} cells outside Tables")));
        }
        let mut model = m.get_model().copy_to_read().map_err(|e| anyhow!(e))?;
        model.set_evaluation_limits(crate::limits::SHEET_EVALUATION_CELLS, self.cancel.clone());
        let mut s = Stepper { model, at: (index, r, c), body: body.chars().collect(), steps: Vec::new(), note: None };
        s.walk(&piece);
        // The whole formula is what the cell shows, in the cell's own format.
        if s.steps.last().is_some_and(|x| x.start == all.start && x.end == all.end) {
            s.steps.pop();
        }
        s.steps.push(all);
        Ok(FormulaSteps { formula, steps: s.steps, note: s.note })
    }

    /// Common mistakes in the cells of an area.
    fn checks(&self, index: u32, area: &CellArea) -> Result<SheetChecks> {
        self.check_index(index)?;
        let m = self.model()?;
        let model = m.get_model();
        let ws = model.workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        let mut out = SheetChecks::default();
        // A sheet formula's place in the engine's list: equal ones read the same relative cells.
        let same = |r: i32, c: i32| match (r > 0 && c > 0).then(|| ws.cell(r, c)).flatten().as_deref() {
            Some(Cell::CellFormula { f, .. }) => Some(*f),
            _ => None,
        };
        let number = |r: i32, c: i32| match (r > 0 && c > 0).then(|| ws.cell(r, c)).flatten().as_deref() {
            Some(Cell::NumberCell { v, .. } | Cell::CellFormula { v: FormulaValue::Number(v), .. }) => Some(*v),
            _ => None,
        };
        // A total is where a run of numbers ends: those over it have been added up already.
        let total = |r: i32, c: i32| match same(r, c) {
            Some(_) => total_head(&m.get_cell_content(index, r, c).unwrap_or_default(), r, c),
            None => None,
        };
        let counted = |r: i32, c: i32| number(r, c).filter(|_| total(r, c).is_none());
        let mut read: HashMap<i32, Option<Ref>> = HashMap::new();
        let mut left = MAX_LOOKED_AT;
        let last_row = ws.dimension().max_row.min(area.row.saturating_add(area.rows).min(MAX_ROWS) as i32);
        let last_column = area.column.saturating_add(area.columns).min(MAX_COLUMNS) as i32;
        for r in area.row as i32 + 1..=last_row {
            for (c, cell) in ws.sheet_data.cells_in_row_between(r, area.column as i32 + 1, last_column) {
                left -= 1;
                if left == 0 || out.checks.len() == MAX_CHECKS {
                    out.more = true;
                    return Ok(out);
                }
                if self.is_veiled(index, r, c) {
                    continue;
                }
                let content = || self.shown_input(index, m.get_cell_content(index, r, c).unwrap_or_default());
                let mut found = |kind, fix| out.checks.push(SheetCheck { row: r as u32 - 1, column: c as u32 - 1, kind, input: content().chars().take(2_000).collect(), fix });
                if is_error(&cell) {
                    // The cells an array formula fills say the same as its first one.
                    if !matches!(*cell, Cell::SpillCell { .. }) {
                        found(CheckKind::Error, None);
                    }
                    continue;
                }
                match &*cell {
                    Cell::SharedString { si, .. } => {
                        if let Some(n) = model.workbook.shared_strings.get(*si as usize).and_then(|s| number_in(s)) {
                            found(CheckKind::NumberAsText, Some(n));
                        }
                    }
                    Cell::CellFormula { f, .. } => {
                        let reads = read.entry(*f).or_insert_with(|| {
                            let (mut refs, mut names) = (Vec::new(), Vec::new());
                            if let Some((node, _)) = model.parsed_formulas.get(index as usize).and_then(|s| s.get(*f as usize)) {
                                collect(node, &mut refs, &mut names);
                            }
                            (refs.len() == 1 && names.is_empty()).then(|| refs[0])
                        });
                        if let Some(wider) = reads.and_then(|x| left_out(&x.from(r, c), index, r, c, &counted)) {
                            if let Some(fix) = with_range(&content(), &wider) {
                                found(CheckKind::LeavesOut, Some(fix));
                                continue;
                            }
                        }
                        for (a, b) in [((r, c - 1), (r, c + 1)), ((r - 1, c), (r + 1, c))] {
                            if self.is_veiled(index, a.0, a.1) || self.is_veiled(index, b.0, b.1) { continue }
                            let Some(other) = same(a.0, a.1).filter(|x| x != f && same(b.0, b.1) == Some(*x)) else { continue };
                            let theirs = m.get_cell_content(index, a.0, a.1).unwrap_or_default();
                            let _ = other;
                            // An average between two sums, or a subtotal among the lines it adds up.
                            if total(r, c).is_some_and(|own| total(a.0, a.1).as_ref() != Some(&own)) { continue }
                            let fix = self.translate(&theirs, (a.0 as u32 - 1, a.1 as u32 - 1), (index, r as u32 - 1, c as u32 - 1)).ok();
                            found(CheckKind::Differs, fix.filter(|_| slot_of(&theirs).is_none()));
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(out)
    }

    /// Cells by what they hold. `skip` are columns whose cells are a Table's.
    fn by_content(&self, index: u32, kind: SpecialKind, area: &CellArea, skip: &[(u32, u32)]) -> Result<SpecialCells> {
        let ws = self.model()?.get_model().workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        let mut out = Areas::default();
        let mut left = MAX_LOOKED_AT as u64;
        let skipped = |c: u32| skip.iter().any(|(a, b)| c >= *a && c < *b);
        let end = area.column + area.columns;
        for row in area.row..area.row + area.rows {
            let mut open: Option<(u32, u32)> = None;
            let mut blank_from = area.column;
            left = left.checked_sub(1).ok_or_else(|| anyhow!(TooLarge("that is too many cells to look through at once".into())))?;
            let blanks = |from: u32, to: u32, out: &mut Areas| {
                let mut c = from;
                while c < to {
                    if skipped(c) { c += 1; continue; }
                    let first = c;
                    while c < to && !skipped(c) { c += 1; }
                    out.run(row, first, c - first, 1);
                }
            };
            for (c, cell) in ws.sheet_data.cells_in_row_between(row as i32 + 1, area.column as i32 + 1, end as i32) {
                left = left.checked_sub(1).ok_or_else(|| anyhow!(TooLarge("that is too many cells to look through at once".into())))?;
                let c = c as u32 - 1;
                let empty = matches!(*cell, Cell::EmptyCell { .. });
                let hit = !skipped(c) && match kind {
                    SpecialKind::Formulas => matches!(*cell, Cell::CellFormula { .. } | Cell::ArrayFormula { .. }),
                    SpecialKind::Constants => matches!(*cell, Cell::NumberCell { .. } | Cell::BooleanCell { .. } | Cell::SharedString { .. } | Cell::ErrorCell { .. }),
                    SpecialKind::Errors => is_error(&cell),
                    _ => false,
                };
                if kind == SpecialKind::Blanks && !empty {
                    blanks(blank_from, c, &mut out);
                    blank_from = c + 1;
                }
                if hit {
                    match open.as_mut() {
                        Some((s, n)) if *s + *n == c => *n += 1,
                        _ => {
                            if let Some((s, n)) = open.replace((c, 1)) {
                                out.run(row, s, n, 1);
                            }
                        }
                    }
                }
            }
            if let Some((s, n)) = open {
                out.run(row, s, n, 1);
            }
            if kind == SpecialKind::Blanks {
                blanks(blank_from, end, &mut out);
            }
        }
        Ok(out.close())
    }

    fn array_at(&self, index: u32, row: u32, column: u32) -> Result<CellArea> {
        let ws = self.model()?.get_model().workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        let cell = |r: i32, c: i32| ws.cell(r, c).map(|c| c.into_owned());
        let mut at = (row as i32 + 1, column as i32 + 1);
        if let Some(Cell::SpillCell { a, .. }) = cell(at.0, at.1) {
            at = a;
        }
        match cell(at.0, at.1) {
            Some(Cell::ArrayFormula { r, .. }) => Ok(CellArea { row: at.0 as u32 - 1, column: at.1 as u32 - 1, rows: r.1.max(1) as u32, columns: r.0.max(1) as u32 }),
            _ => bail!("this cell is not filled by a formula that fills several cells"),
        }
    }
}

/// The start of a formula that sums up cells of its own column or row, up to their range:
/// `SUBTOTAL(9,`. `None` for every other formula.
fn total_head(content: &str, r: i32, c: i32) -> Option<String> {
    const SUMS_UP: [&str; 13] = ["SUBTOTAL", "AGGREGATE", "SUM", "AVERAGE", "COUNT", "COUNTA", "MIN", "MAX", "PRODUCT", "MEDIAN", "STDEV", "STDEV.S", "STDEV.P"];
    let body = content.strip_prefix('=')?;
    if !SUMS_UP.contains(&body.split('(').next()?.trim().to_uppercase().as_str()) {
        return None;
    }
    let tokens = marked(body)?;
    let t = tokens.iter().find(|t| matches!(t.token, TokenType::Range { sheet: None, .. }))?;
    let TokenType::Range { left, right, .. } = &t.token else { return None };
    let own = left.column == c && right.column == c || left.row == r && right.row == r;
    own.then(|| body.chars().take(t.start as usize).filter(|c| !c.is_whitespace()).collect::<String>().to_uppercase())
}

/// The range with the numbers next to it, when a formula reads a line of cells on its own row or
/// column and leaves some of them out: between the range and the formula, or before the range.
fn left_out(b: &Block, sheet: u32, r: i32, c: i32, number: &impl Fn(i32, i32) -> Option<f64>) -> Option<Block> {
    if b.sheet != sheet || (b.r1 - b.r0 + 1) as i64 * (b.c1 - b.c0 + 1) as i64 > 1_000_000 {
        return None;
    }
    let down = b.c0 == b.c1 && b.c0 == c && b.r1 > b.r0;
    let across = b.r0 == b.r1 && b.r0 == r && b.c1 > b.c0;
    if !down && !across {
        return None;
    }
    // Along the line: the first and last cell of the range, and the formula.
    let (first, last, own) = if down { (b.r0, b.r1, r) } else { (b.c0, b.c1, c) };
    let at = |i: i32| if down { number(i, c) } else { number(r, i) };
    let far = |mut i: i32, step: i32| { while i + step != own && at(i + step).is_some() { i += step; } i };
    let (mut from, mut to) = (first, last);
    if own > last {
        to = far(last, 1);
        // Between the range and the formula only when nothing else is there.
        if to + 1 != own { to = last; }
        from = far(first, -1);
    } else if own < first {
        to = far(last, 1);
        from = far(first, -1);
        if from - 1 != own { from = first; }
    }
    // A year on top of numbers is a heading.
    if from + 1 == first && at(from).is_some_and(|v| v.fract() == 0.0 && (1900.0..=2100.0).contains(&v)) {
        from = first;
    }
    if (from, to) == (first, last) {
        return None;
    }
    Some(if down { Block { r0: from, r1: to, ..*b } } else { Block { c0: from, c1: to, ..*b } })
}

/// A formula with its one range made `to`.
fn with_range(formula: &str, to: &Block) -> Option<String> {
    let body = formula.strip_prefix('=')?;
    let chars: Vec<char> = body.chars().collect();
    let tokens = marked(body)?;
    let t = tokens.iter().find(|t| matches!(t.token, TokenType::Range { sheet: None, .. }))?;
    let TokenType::Range { left, right, .. } = &t.token else { return None };
    let part = |a: usize, b: usize| chars[a..b].iter().collect::<String>();
    Some(format!("={}{}{}", part(0, t.start as usize), range_text(left, right, to), part(t.end as usize, chars.len())))
}

impl crate::Reader {
    /// The parts of the formula in a cell (from 0) and what each gives, in the order they are
    /// worked out. Worked out on a copy: nothing changes.
    pub fn sheet_formula_steps(&self, sheet: u32, row: u32, column: u32) -> Result<FormulaSteps> {
        // It copies the sheets: one at a time in a workbook.
        let _one = match self.shared().seeking.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => bail!("another formula of this workbook is being worked out; try again in a few seconds"),
        };
        self.sheets().formula_steps(sheet, row, column)
    }

    /// Cells of an area that may hold a mistake.
    pub fn sheet_checks(&self, sheet: u32, area: CellArea) -> Result<SheetChecks> {
        self.sheets().checks(sheet, &area)
    }

    /// Cells by what they are, in `area` or (without one) on the used part of the sheet. The cell
    /// at (`row`, `column`) is the one a region or an array is looked for around.
    pub fn sheet_special(&self, sheet: u32, kind: SpecialKind, row: u32, column: u32, area: Option<CellArea>) -> Result<SpecialCells> {
        // Before the sheets are taken: these take them too.
        let skip: Vec<(u32, u32)> = self.sheet_tables(None)?.into_iter().filter(|t| t.sheet == sheet).map(|t| (t.column, t.column + t.shown_columns().len() as u32)).collect();
        let marked: Vec<CellArea> = match kind {
            SpecialKind::Notes => self.cell_notes(sheet)?.into_iter().map(|n| CellArea { row: n.row, column: n.column, rows: 1, columns: 1 }).collect(),
            SpecialKind::Rules => {
                let rules = self.sheet_rules(sheet)?;
                let all: Vec<CellArea> = rules.colors.into_iter().map(|r| r.area).chain(rules.validations.into_iter().map(|r| r.area)).collect();
                all.into_iter().fold(Vec::new(), |mut out, a| { if !out.contains(&a) { out.push(a); } out })
            }
            _ => vec![],
        };
        let s = self.sheets();
        s.check_index(sheet)?;
        let one = |a: CellArea| SpecialCells { cells: a.rows as u64 * a.columns as u64, areas: vec![a], more: false };
        let (rows, columns) = super::used_size(s.model()?, sheet);
        let used = CellArea { row: 0, column: 0, rows, columns };
        match kind {
            SpecialKind::Region => return Ok(one(s.current_region(sheet, row, column)?)),
            SpecialKind::Array => return Ok(one(s.array_at(sheet, row, column)?)),
            SpecialKind::Notes | SpecialKind::Rules => {
                let mut areas: Vec<CellArea> = marked.into_iter().filter_map(|a| match &area { Some(b) => overlap(&a, b), None => Some(a) }).collect();
                areas.sort_unstable_by_key(|a| (a.row, a.column));
                let cells = areas.iter().map(|a| a.rows as u64 * a.columns as u64).sum();
                let more = areas.len() > MAX_AREAS;
                areas.truncate(MAX_AREAS);
                return Ok(SpecialCells { areas, cells, more });
            }
            _ => {}
        }
        let Some(area) = (match &area { Some(a) => overlap(a, &used), None => (rows > 0).then_some(used) }) else { return Ok(SpecialCells::default()) };
        if kind != SpecialKind::Visible {
            return s.by_content(sheet, kind, &area, &skip);
        }
        let model = s.model()?.get_model();
        let columns = runs(area.columns, |c| !model.is_column_hidden(sheet, (area.column + c) as i32 + 1).unwrap_or(false));
        let mut out = Areas::default();
        for (r, n) in runs(area.rows, |r| !model.is_row_hidden(sheet, (area.row + r) as i32 + 1).unwrap_or(false)) {
            for (c, width) in &columns {
                out.run(area.row + r, area.column + c, *width, n);
            }
        }
        Ok(out.close())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SheetInput;

    fn sheets(cells: &[(u32, u32, &str)]) -> Sheets {
        let mut s = Sheets::from_bytes(None).unwrap();
        s.create("Sheet1").unwrap();
        s.set(0, &cells.iter().map(|(r, c, v)| SheetInput { row: *r, column: *c, value: v.to_string(), base: None }).collect::<Vec<_>>()).unwrap();
        s
    }
    fn steps(s: &Sheets, row: u32, column: u32) -> Vec<(String, String)> {
        let f = s.formula_steps(0, row, column).unwrap();
        let chars: Vec<char> = f.formula.chars().collect();
        // The engine may write a formula with other spaces than were typed.
        f.steps.iter().map(|x| (chars[x.start as usize..x.end as usize].iter().filter(|c| !c.is_whitespace()).collect(), x.value.clone())).collect()
    }
    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(a, b)| (a.replace(' ', ""), b.to_string())).collect()
    }
    const ALL: CellArea = CellArea { row: 0, column: 0, rows: 100, columns: 26 };

    #[test]
    fn a_formula_is_worked_out_part_by_part() {
        let s = sheets(&[(0, 0, "2"), (1, 0, "3"), (2, 0, "x"), (0, 1, "=(A1 + A2) * 2^2"), (1, 1, "=IF(A1>1, SUM(A1:A2), 1/0)"), (2, 1, "=A3&\"y\""), (3, 1, "=-A1^2")]);
        assert_eq!(steps(&s, 0, 1), pairs(&[("A1", "2"), ("A2", "3"), ("A1 + A2", "5"), ("2^2", "4"), ("(A1 + A2) * 2^2", "20")]));
        // The side that is not taken is not worked out.
        assert_eq!(steps(&s, 1, 1), pairs(&[("A1", "2"), ("A1>1", "TRUE"), ("A1:A2", "{2; 3}"), ("SUM(A1:A2)", "5"), ("IF(A1>1, SUM(A1:A2), 1/0)", "5")]));
        assert_eq!(steps(&s, 2, 1), pairs(&[("A3", "\"x\""), ("A3&\"y\"", "xy")]));
        // A sign binds before a power, as the engine has it.
        assert_eq!(steps(&s, 3, 1), pairs(&[("A1", "2"), ("-A1", "-2"), ("-A1^2", "4")]));
        assert!(s.formula_steps(0, 0, 0).is_err());
    }

    #[test]
    fn steps_read_what_cells_hold_and_name_the_part_that_fails() {
        let s = sheets(&[(0, 0, "0"), (0, 1, "=1/A1"), (0, 2, "=IFERROR(B1, 7) + 1"), (0, 3, "=LET(x, 2, x*3)"), (0, 4, "=E9")]);
        let f = s.formula_steps(0, 0, 2).unwrap();
        assert!(f.steps[0].error && f.steps[0].value == "#DIV/0!", "{f:?}");
        assert_eq!(steps(&s, 0, 2)[1..], pairs(&[("IFERROR(B1, 7)", "7"), ("IFERROR(B1, 7) + 1", "8")]));
        // Names of LET have no value outside it.
        assert_eq!(steps(&s, 0, 3), pairs(&[("LET(x, 2, x*3)", "6")]));
    }

    #[test]
    fn mistakes_are_found_with_their_repair() {
        let s = sheets(&[
            (0, 0, "10"), (1, 0, "20"), (2, 0, "30"), (3, 0, "=SUM(A1:A2)"),
            (0, 1, "'12"), (1, 1, "'007"), (2, 1, "=1/0"),
            (5, 0, "1"), (5, 1, "2"), (5, 2, "3"),
            (6, 0, "=A6*2"), (6, 1, "=B6*3"), (6, 2, "=C6*2"),
            (0, 4, "2024"), (1, 4, "5"), (2, 4, "6"), (3, 4, "=SUM(E2:E3)"),
        ]);
        let found: Vec<_> = s.checks(0, &ALL).unwrap().checks.into_iter().map(|c| ((c.row, c.column), c.kind, c.fix)).collect();
        assert_eq!(found, vec![
            ((0, 1), CheckKind::NumberAsText, Some("12".into())),
            ((2, 1), CheckKind::Error, None),
            ((3, 0), CheckKind::LeavesOut, Some("=SUM(A1:A3)".into())),
            ((6, 1), CheckKind::Differs, Some("=B6*2".into())),
        ]);
    }

    #[test]
    fn totals_that_differ_from_their_neighbours_are_no_mistakes() {
        let s = sheets(&[
            (0, 0, "1"), (1, 0, "2"), (2, 0, "=SUBTOTAL(9,A1:A2)"),
            (3, 0, "3"), (4, 0, "4"), (5, 0, "=SUBTOTAL(9,A4:A5)"), (6, 0, "=SUBTOTAL(9,A1:A6)"),
            // A row of totals of several kinds.
            (0, 2, "1"), (0, 3, "2"), (0, 4, "3"), (1, 2, "4"), (1, 3, "5"), (1, 4, "6"),
            (2, 2, "=SUM(C1:C2)"), (2, 3, "=AVERAGE(D1:D2)"), (2, 4, "=SUM(E1:E2)"),
        ]);
        assert_eq!(s.checks(0, &ALL).unwrap().checks.len(), 0, "{:?}", s.checks(0, &ALL).unwrap().checks);
        // The same function over fewer cells is one.
        let s = sheets(&[(0, 0, "1"), (0, 1, "2"), (0, 2, "3"), (1, 0, "4"), (1, 1, "5"), (1, 2, "6"), (2, 0, "7"), (2, 1, "8"), (2, 2, "9"),
            (3, 0, "=SUM(A1:A3)"), (3, 1, "=SUM(B1:B2)"), (3, 2, "=SUM(C1:C3)")]);
        assert_eq!(s.checks(0, &ALL).unwrap().checks.len(), 1);
    }

    #[test]
    fn texts_that_read_as_numbers() {
        for (text, number) in [("12", Some("12")), (" 1,234.5 ", Some("1234.5")), ("-3%", Some("-3%")), ("0.5", Some("0.5"))] {
            assert_eq!(number_in(text).as_deref(), number, "{text}");
        }
        for text in ["007", "1,23", "12a", "", "-", "1234567890123456", "1.2.3", "2026-01-01"] {
            assert_eq!(number_in(text), None, "{text}");
        }
    }

    #[test]
    fn cells_by_what_they_hold() {
        let s = sheets(&[(0, 0, "1"), (0, 2, "a"), (1, 0, "2"), (1, 1, "=A1"), (1, 2, "=1/0"), (4, 0, "=SEQUENCE(2,2)")]);
        let used = CellArea { row: 0, column: 0, rows: 2, columns: 3 };
        let find = |k| { let f = s.by_content(0, k, &used, &[]).unwrap(); (f.areas.iter().map(|a| (a.row, a.column, a.rows, a.columns)).collect::<Vec<_>>(), f.cells) };
        assert_eq!(find(SpecialKind::Blanks), (vec![(0, 1, 1, 1)], 1));
        assert_eq!(find(SpecialKind::Formulas), (vec![(1, 1, 1, 2)], 2));
        assert_eq!(find(SpecialKind::Constants), (vec![(0, 0, 2, 1), (0, 2, 1, 1)], 3));
        assert_eq!(find(SpecialKind::Errors), (vec![(1, 2, 1, 1)], 1));
        let array = s.array_at(0, 5, 1).unwrap();
        assert_eq!((array.row, array.column, array.rows, array.columns), (4, 0, 2, 2));
        assert!(s.array_at(0, 0, 0).is_err());
        assert_eq!(runs(5, |i| i != 2), vec![(0, 2), (3, 2)]);
    }
}
