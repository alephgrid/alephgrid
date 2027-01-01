//! The advanced filter: which rows of a range to show, or to copy elsewhere, by criteria
//! written in cells. Conditions in one row all hold; one of the rows is enough.

use std::collections::HashSet;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::consolidate::SheetRange;
use crate::formula_route::Places;
use crate::goalseek::CellPlace;
use crate::sheets::whatif::{input, Held, Trial};
use crate::table_formula::{qualify_cells, references, Reference};
use crate::sheets::{column_name, CellArea, SheetInput, StylePatch, MAX_COLUMNS, MAX_LAYOUT_ROWS};
use crate::workbook::Workbook;

const MAX_CRITERIA: u32 = 1_000;
/// Formulas in the criteria, times rows of the range.
const MAX_FORMULAS: usize = 200_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct AdvancedFilter {
    /// The rows, with the names of the columns in the first one.
    pub area: CellArea,
    /// Names of columns, and conditions under them. Left out, every row passes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub criteria: Option<SheetRange>,
    /// Leave out rows that are the same as one before.
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub unique: bool,
    /// Copy the rows here; left out, the others are hidden in place. Names of columns written
    /// there choose what is copied and in which order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub to: Option<CellPlace>,
    /// Write over what is there.
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub replace: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct AdvancedFiltered {
    /// How many rows passed, of how many.
    pub passed: u32,
    pub of: u32,
    /// Where the copy is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub copied: Option<CellArea>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Op {
    Is,
    IsNot,
    Above,
    Below,
    NotAbove,
    NotBelow,
    /// Words without a sign: text that begins with them.
    Begins,
}

/// One written condition.
#[derive(Debug, Clone, PartialEq)]
struct Condition {
    op: Op,
    /// Lower case.
    words: String,
    number: Option<f64>,
    yes: Option<bool>,
}

/// A number, or a date written year first.
fn number_of(text: &str) -> Option<f64> {
    let t = text.trim();
    if let Some(p) = t.strip_suffix('%') {
        return p.trim().parse::<f64>().ok().map(|n| n / 100.0);
    }
    if let Ok(n) = t.parse::<f64>() {
        return n.is_finite().then_some(n);
    }
    let parts: Vec<&str> = t.split('-').collect();
    let [y, m, d] = parts[..] else { return None };
    let (y, m, d) = (y.parse::<i64>().ok()?, m.parse::<u32>().ok()?, d.parse::<u32>().ok()?);
    let serial = crate::sheets::series::serial_from_civil(y, m, d);
    (y >= 1900 && crate::sheets::series::civil_from_serial(serial) == (y, m, d)).then_some(serial as f64)
}

impl Condition {
    fn of(held: &Held) -> Option<Condition> {
        let text = match held {
            Held::Empty => return None,
            Held::Text(t) => t.as_str(),
            Held::Number(n) => return Some(Condition { op: Op::Is, words: held.words(), number: Some(*n), yes: None }),
            Held::Bool(b) => return Some(Condition { op: Op::Is, words: held.words().to_lowercase(), number: None, yes: Some(*b) }),
            Held::Error(e) => return Some(Condition { op: Op::Is, words: e.to_lowercase(), number: None, yes: None }),
        };
        let (op, rest) = [("<>", Op::IsNot), (">=", Op::NotBelow), ("<=", Op::NotAbove), ("=", Op::Is), (">", Op::Above), ("<", Op::Below)]
            .into_iter()
            .find_map(|(sign, op)| text.strip_prefix(sign).map(|r| (op, r)))
            .unwrap_or((Op::Begins, text));
        let yes = match rest.trim().to_lowercase().as_str() { "true" => Some(true), "false" => Some(false), _ => None };
        Some(Condition { op, words: rest.to_lowercase(), number: number_of(rest), yes })
    }

    fn holds(&self, v: &Held) -> bool {
        use std::cmp::Ordering::*;
        // Nothing after the sign: empty cells, or filled ones.
        if self.words.is_empty() {
            return match self.op { Op::Is => v.is_empty(), Op::IsNot => !v.is_empty(), _ => !v.is_empty() };
        }
        let is = || match (v, self.number, self.yes) {
            (Held::Number(n), Some(m), _) => (n - m).abs() <= 1e-9 * m.abs().max(1.0) * 1e-3,
            (Held::Bool(b), _, Some(y)) => *b == y,
            (Held::Text(t), ..) => like(&t.to_lowercase(), &self.words, false),
            (Held::Error(e), ..) => e.to_lowercase() == self.words,
            _ => false,
        };
        let order = || match (v, self.number) {
            (Held::Number(n), Some(m)) => n.partial_cmp(&m),
            (Held::Text(t), None) => Some(t.to_lowercase().as_str().cmp(self.words.as_str())),
            _ => None,
        };
        match self.op {
            Op::Is => is(),
            Op::IsNot => !is(),
            Op::Above => order() == Some(Greater),
            Op::Below => order() == Some(Less),
            Op::NotAbove => matches!(order(), Some(Less | Equal)),
            Op::NotBelow => matches!(order(), Some(Greater | Equal)),
            Op::Begins => match (v, self.number) {
                (Held::Number(_), Some(_)) | (Held::Bool(_), _) => is(),
                (Held::Text(t), _) => like(&t.to_lowercase(), &self.words, true),
                _ => false,
            },
        }
    }
}

/// `*` stands for any text, `?` for one character, `~` takes the next one as it is.
fn like(text: &str, pattern: &str, begins: bool) -> bool {
    #[derive(PartialEq)]
    enum P { Any, One, Char(char) }
    let mut p = Vec::new();
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        p.push(match c { '*' => P::Any, '?' => P::One, '~' => P::Char(chars.next().unwrap_or('~')), c => P::Char(c) });
    }
    if begins {
        p.push(P::Any);
    }
    let t: Vec<char> = text.chars().collect();
    let (mut i, mut j) = (0, 0);
    // Where to go on when the text after a `*` turns out not to match.
    let mut back: Option<(usize, usize)> = None;
    while i < t.len() {
        match p.get(j) {
            Some(P::Any) => { back = Some((i, j)); j += 1; }
            Some(P::One) => { i += 1; j += 1; }
            Some(P::Char(c)) if *c == t[i] => { i += 1; j += 1; }
            _ => {
                let Some((from, star)) = back else { return false };
                back = Some((from + 1, star));
                (i, j) = (from + 1, star + 1);
            }
        }
    }
    p[j..].iter().all(|x| *x == P::Any)
}

/// Whether a formula reads a Table: by its name, by address or through a defined name. The copy of the sheets
/// on which the criteria are worked out knows none: it has an error or empty cells there.
fn reads_a_table(formula: &str, home: &str, places: &Places, tables: &HashSet<String>) -> bool {
    let Ok((qualified, _)) = qualify_cells(formula.trim_start(), home) else { return false };
    let refs = references(&qualified).unwrap_or_default();
    let named = refs.iter().any(|r| match r {
        Reference::Column { .. } | Reference::Columns { .. } => true,
        Reference::Table { table, .. } => tables.contains(&table.to_lowercase()),
        _ => false,
    });
    named || places.addressed(&refs) || places.indirect(formula, home).is_some()
}

enum Test {
    Column(usize, Condition),
    /// A formula written for the first row, by its place among the formulas.
    Formula(usize),
}

impl Workbook {
    /// Which data rows of the range pass (true), in order.
    fn passing(&self, sheet: u32, area: &CellArea, values: &[Vec<Held>], criteria: Option<&SheetRange>) -> Result<Vec<bool>> {
        let data = &values[1..];
        let Some(range) = criteria else { return Ok(vec![true; data.len()]) };
        range.area.check("criteria")?;
        self.refuse_area_over_tables(range.sheet, range.area.column, range.area.columns, "criteria")?;
        let places = Places::load(&self.db())?;
        let tables: HashSet<String> = crate::storage::user_tables(&self.conn)?.into_iter().map(|t| t.to_lowercase()).collect();
        let s = self.sheets();
        let place = s.used_part(range.sheet, &range.area)?;
        if place.rows < 2 {
            bail!("the criteria need a row of column names and at least one row of conditions under it");
        }
        if place.rows > MAX_CRITERIA || place.columns > MAX_CRITERIA {
            bail!(crate::limits::TooLarge(format!("the criteria take at most {MAX_CRITERIA} rows")));
        }
        let heads: Vec<String> = values[0].iter().map(|h| h.words().trim().to_lowercase()).collect();
        let written = s.area_values(range.sheet, &place)?;
        let mut formulas: Vec<(String, (u32, u32))> = Vec::new();
        let mut any: Vec<Vec<Test>> = Vec::new();
        for r in 1..place.rows {
            let mut all = Vec::new();
            for c in 0..place.columns {
                let head = written[0][c as usize].words().trim().to_lowercase();
                let column = heads.iter().position(|h| *h == head && !head.is_empty());
                let at = (place.row + r, place.column + c);
                let typed = s.typed(range.sheet, at.0, at.1)?;
                match column {
                    Some(i) => all.extend(Condition::of(&written[r as usize][c as usize]).map(|k| Test::Column(i, k))),
                    None if typed.starts_with('=') => {
                        if range.sheet != sheet {
                            bail!("a formula among the criteria stands on the sheet of the range it filters");
                        }
                        all.push(Test::Formula(formulas.len()));
                        formulas.push((typed, at));
                    }
                    None if typed.is_empty() => {}
                    None if head.is_empty() => bail!("a condition of the criteria has no column name over it"),
                    None => bail!("the range has no column called {:?}, which the criteria name", written[0][c as usize].words()),
                }
            }
            any.push(all);
        }
        // Each formula as it reads for every row, worked out together on a copy.
        let mut answers: Vec<Vec<bool>> = Vec::new();
        if !formulas.is_empty() {
            let home = s.name_of(sheet)?;
            if let Some((_, (row, column))) = formulas.iter().find(|(typed, _)| reads_a_table(typed, &home, &places, &tables)) {
                bail!("the criteria formula in {}{} reads a Table, which the advanced filter cannot work out. Put the formula in a column of the range and name that column in the criteria.", column_name(*column), row + 1);
            }
            if formulas.len() * data.len() > MAX_FORMULAS {
                bail!(crate::limits::TooLarge("too many formulas in the criteria for this many rows".into()));
            }
            let free = s.info(sheet)?.columns.max(area.column + area.columns) + 1;
            if free + formulas.len() as u32 >= MAX_COLUMNS {
                bail!("there is no room on this sheet to work the criteria out");
            }
            let mut trial = Trial::open(&s.for_trial("a filter by formulas")?)?;
            let put = |k: usize, i: usize| CellPlace { sheet, row: area.row + 1 + i as u32, column: free + k as u32 };
            for (k, (typed, at)) in formulas.iter().enumerate() {
                for i in 0..data.len() {
                    let as_read = s.translate(typed, *at, (sheet, at.0 + i as u32, at.1))?;
                    trial.put(put(k, i), &as_read)?;
                }
            }
            if !trial.work_out() {
                bail!(crate::limits::TooLarge("the criteria take too long to work out".into()));
            }
            answers = (0..formulas.len()).map(|k| (0..data.len()).map(|i| match trial.held(put(k, i)) { Held::Bool(b) => b, Held::Number(n) => n != 0.0, _ => false }).collect()).collect();
        }
        Ok(data.iter().enumerate().map(|(i, line)| any.iter().any(|all| all.iter().all(|t| match t { Test::Column(c, k) => k.holds(&line[*c]), Test::Formula(k) => answers[*k][i] }))).collect())
    }

    /// Filter a range in place, or copy its rows that pass, as one undo step.
    pub fn advanced_filter(&mut self, sheet: u32, filter: &AdvancedFilter) -> Result<AdvancedFiltered> {
        filter.area.check("filter")?;
        self.refuse_area_over_tables(sheet, filter.area.column, filter.area.columns, "the advanced filter")?;
        if filter.to.is_none() && !self.sheet_tables(Some(sheet))?.is_empty() {
            bail!("filtering cells hides whole rows of the sheet, and with them records of the table on it; copy the rows to another place instead");
        }
        let area = self.sheets().used_part(sheet, &filter.area)?;
        if area.rows < 2 {
            bail!("the range has no rows below its column names");
        }
        if area.rows > MAX_LAYOUT_ROWS {
            bail!(crate::limits::TooLarge(format!("the advanced filter covers at most {MAX_LAYOUT_ROWS} rows")));
        }
        let values = self.sheets().area_values(sheet, &area)?;
        let mut pass = self.passing(sheet, &area, &values, filter.criteria.as_ref())?;
        // The columns to copy; all of them in place.
        let mut columns: Vec<usize> = (0..area.columns as usize).collect();
        if let Some(to) = &filter.to {
            let s = self.sheets();
            s.info(to.sheet)?;
            let mut named = Vec::new();
            while to.column + (named.len() as u32) < MAX_COLUMNS && named.len() < area.columns as usize {
                let head = s.held(to.sheet, to.row, to.column + named.len() as u32)?;
                if head.is_empty() {
                    break;
                }
                let Some(i) = values[0].iter().position(|h| h.words().trim().to_lowercase() == head.words().trim().to_lowercase()) else {
                    // Something else stands there: `expect_room` says so.
                    named.clear();
                    break;
                };
                named.push(i);
            }
            if !named.is_empty() {
                columns = named;
            }
        }
        if filter.unique {
            let mut seen = HashSet::new();
            for (p, line) in pass.iter_mut().zip(&values[1..]) {
                *p = *p && seen.insert(columns.iter().map(|c| match &line[*c] { Held::Text(t) => format!("t{}", t.to_lowercase()), v => format!("v{}", v.input()) }).collect::<Vec<_>>());
            }
        }
        let passed = pass.iter().filter(|p| **p).count() as u32;
        let of = pass.len() as u32;
        let Some(to) = filter.to else {
            self.mutating("sheet_advanced_filter", None, |wb| wb.with_sheets(|s| s.hide_rows_where(sheet, area.row + 1, &pass.iter().map(|p| !p).collect::<Vec<_>>())))?;
            return Ok(AdvancedFiltered { passed, of, copied: None });
        };
        let out = CellArea { row: to.row, column: to.column, rows: passed + 1, columns: columns.len() as u32 };
        // Column names that chose the columns are no obstacle.
        let below = CellArea { row: out.row + 1, rows: passed.max(1), ..out };
        self.expect_room(to.sheet, if self.names_match(&to, &values[0], &columns)? { &below } else { &out }, filter.replace)?;
        if to.sheet == sheet && out.row < area.row + area.rows && area.row < out.row + out.rows && out.column < area.column + area.columns && area.column < out.column + out.columns {
            bail!("the copy, {}, would lie over the range itself; choose another place", crate::xlsxparts::area_ref(&out));
        }
        let formats: Vec<String> = { let s = self.sheets(); columns.iter().map(|c| s.number_format(sheet, area.row + 1, area.column + *c as u32)).collect::<Result<_>>()? };
        let tested = self.label_of_tests(sheet, &area, &values[0], filter.criteria.as_ref())?;
        let labels: Vec<_> = columns.iter().map(|c| {
            let own = self.label_of_values(sheet, &CellArea { column: area.column + *c as u32, columns: 1, ..area }, crate::Taken::Values)?;
            Ok(crate::labelcarry::strictest(own.into_iter().chain(tested)))
        }).collect::<Result<_>>()?;
        let lines = std::iter::once(&values[0]).chain(values[1..].iter().zip(&pass).filter(|(_, p)| **p).map(|(l, _)| l));
        let inputs: Vec<SheetInput> = lines.enumerate().flat_map(|(r, line)| columns.iter().enumerate().map(move |(c, from)| input(to.row + r as u32, to.column + c as u32, line[*from].input()))).collect();
        self.mutating("sheet_advanced_filter", None, |wb| {
            wb.with_sheets(|s| {
                s.set(to.sheet, &inputs)?;
                for (c, f) in formats.iter().enumerate().filter(|(_, f)| passed > 0 && !f.is_empty() && *f != "general") {
                    s.set_style(to.sheet, CellArea { row: to.row + 1, column: to.column + c as u32, rows: passed, columns: 1 }, &StylePatch { num_fmt: Some(f.clone()), ..Default::default() })?;
                }
                Ok(())
            })?;
            for (c, label) in labels.into_iter().enumerate() {
                wb.carry_label(label, to.sheet, &CellArea { column: out.column + c as u32, columns: 1, ..out }, "filtered from masked cells")?;
            }
            Ok(())
        })?;
        Ok(AdvancedFiltered { passed, of, copied: Some(out) })
    }

    /// The label of what the criteria test: which rows pass tells about it. A formula among them
    /// can read any cell of the range.
    fn label_of_tests(&self, sheet: u32, area: &CellArea, heads: &[Held], criteria: Option<&SheetRange>) -> Result<Option<(crate::Label, crate::Mask)>> {
        let Some(range) = criteria else { return Ok(None) };
        let (place, formulas, names) = {
            let s = self.sheets();
            let place = s.used_part(range.sheet, &range.area)?;
            let names: Vec<String> = s.area_values(range.sheet, &CellArea { rows: 1, ..place })?.concat().iter().map(|h| h.words().trim().to_lowercase()).collect();
            (place, s.holds_formula(range.sheet, &place)?, names)
        };
        let mut reads = vec![SheetRange { sheet: range.sheet, area: place, gone: None }];
        let tested = heads.iter().enumerate().filter(|(_, h)| formulas || names.contains(&h.words().trim().to_lowercase()));
        reads.extend(tested.map(|(c, _)| SheetRange { sheet, area: CellArea { column: area.column + c as u32, columns: 1, ..*area }, gone: None }));
        self.label_of_reads(&reads)
    }

    /// Whether the cells at `to` hold exactly the names of `columns`.
    fn names_match(&self, to: &CellPlace, heads: &[Held], columns: &[usize]) -> Result<bool> {
        let s = self.sheets();
        for (i, c) in columns.iter().enumerate() {
            if s.held(to.sheet, to.row, to.column + i as u32)?.words().trim().to_lowercase() != heads[*c].words().trim().to_lowercase() {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn holds(condition: &str, v: Held) -> bool {
        Condition::of(&Held::Text(condition.into())).unwrap().holds(&v)
    }
    fn text(t: &str) -> Held {
        Held::Text(t.into())
    }

    #[test]
    fn conditions_read_as_they_are_written() {
        assert!(holds("Ber", text("Berlin")) && holds("ber", text("BERN")) && !holds("Ber", text("Oberberg")));
        assert!(holds("=Bern", text("bern")) && !holds("=Ber", text("Bern")));
        assert!(holds("*berg", text("Oberberg")) && holds("B?rn", text("Born")) && !holds("=B?rn", text("Borneo")));
        assert!(holds("=5~*", text("5*")) && !holds("=5~*", text("55")));
        assert!(holds(">10", Held::Number(11.0)) && !holds(">10", Held::Number(10.0)) && !holds(">10", text("11")));
        assert!(holds("<=2026-01-31", Held::Number(46053.0)) && !holds("<=2026-01-31", Held::Number(46054.0)));
        assert!(holds("<>Bern", text("Basel")) && holds("<>Bern", Held::Empty) && !holds("<>Bern", text("Bern")));
        assert!(holds("=", Held::Empty) && holds("<>", text("x")) && !holds("<>", Held::Empty));
        assert!(holds(">=M", text("Nora")) && !holds(">=M", text("Lena")));
    }
}
