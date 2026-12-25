//! Alephgrid patch: calculating by hand, and circular references that go round.
//!
//! In manual mode an evaluation runs only the formulas that have no result yet (just written),
//! the ones that carry the host's own results, and what those need of each other. Every other
//! formula keeps the value it holds until `calculate_now`.
//!
//! With `iterate`, a formula that reads itself, directly or through others, gets the value the
//! cell had before, 0 when it had none. The cells on such loops then run again, all once per
//! round, until none of them changes by as much as `max_change` or the rounds are used up. A
//! loop through a dynamic array stays `#CIRC!`: its size could change with every round.

use std::collections::HashSet;

use crate::calc_result::CalcResult;
use crate::evaluation::{CellKey, Evaluation, KeyBuild};
use crate::expressions::token::Error;
use crate::expressions::types::CellReferenceIndex;
use crate::model::Model;
use crate::types::{Cell, FormulaValue};

/// When formulas are calculated, and whether they may go round.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Calculation {
    /// Only when asked to.
    pub manual: bool,
    /// Circular references are calculated round by round instead of being an error.
    pub iterate: bool,
    /// The most rounds.
    pub max_rounds: u32,
    /// Changes smaller than this end the rounds.
    pub max_change: f64,
}

impl Default for Calculation {
    fn default() -> Self {
        Calculation { manual: false, iterate: false, max_rounds: 100, max_change: 0.001 }
    }
}

/// Sheets and names of the host's own formulas start with this.
const HOST: &str = "_rf_";

impl Evaluation {
    /// Whether the evaluation leaves this formula cell as it is.
    pub(crate) fn keeps(&self, cell: &CellKey) -> bool {
        self.held.contains(cell) || self.runs.as_ref().is_some_and(|runs| !runs.contains(cell))
    }

    /// A cell on a loop was read: everything that waits for it goes round with it. Whenever a
    /// cell is marked so were all below it on the stack.
    pub(crate) fn read_a_loop(&mut self) {
        for cell in self.stack.iter().rev() {
            if !self.looped.insert((cell.sheet, cell.row, cell.column)) {
                break;
            }
        }
    }
}

impl<'a> Model<'a> {
    /// Sets when formulas are calculated. Nothing is calculated now.
    pub fn set_calculation(&mut self, calculation: Calculation) {
        self.evaluation.calculation = calculation;
        if !calculation.manual {
            self.evaluation.runs = None;
        }
    }

    /// Whether formulas kept their values since the last full calculation, so that they may be
    /// out of date.
    pub fn calculation_pending(&self) -> bool {
        self.evaluation.calculation.manual && self.evaluation.pending
    }

    /// Says so, for a model that was just loaded.
    pub fn set_calculation_pending(&mut self, pending: bool) {
        self.evaluation.pending = pending;
    }

    /// Calculates every formula, in manual mode too.
    pub fn calculate_now(&mut self) {
        self.evaluate_these(None);
        self.evaluation.pending = false;
    }

    /// Calculates the formulas of one sheet, from what the others hold.
    pub fn calculate_sheet(&mut self, sheet: u32) {
        let pending = self.evaluation.pending;
        let mut runs = self.formulas_due();
        let all = self.formula_positions();
        runs.extend(all.iter().filter(|c| c.sheet == sheet).map(|c| (c.sheet, c.row, c.column)));
        self.evaluation.pending = pending && runs.len() < all.len();
        self.evaluate_these(Some(runs));
    }

    /// The formula cells that run even in manual mode. The rest is put on record as pending.
    pub(crate) fn formulas_due(&mut self) -> HashSet<CellKey, KeyBuild> {
        let mut due: HashSet<CellKey, KeyBuild> = HashSet::default();
        let mut kept = false;
        for (sheet, worksheet) in self.workbook.worksheets.iter().enumerate() {
            if worksheet.shared_formulas.is_empty() {
                continue;
            }
            let of_host = worksheet.name.starts_with(HOST);
            let reads_host: Vec<bool> = worksheet.shared_formulas.iter().map(|f| f.contains(HOST)).collect();
            for (row, column, cell) in worksheet.sheet_data.cells() {
                let (f, v) = match &*cell {
                    Cell::CellFormula { f, v, .. } | Cell::ArrayFormula { f, v, .. } => (*f, v),
                    _ => continue,
                };
                // `#CALC!` is what a function of the host shows while its result is on the way.
                let unknown = matches!(v, FormulaValue::Unevaluated | FormulaValue::Error { ei: Error::CALC, .. });
                if of_host || unknown || reads_host.get(f as usize).copied().unwrap_or(false) {
                    due.insert((sheet as u32, row, column));
                } else {
                    kept = true;
                }
            }
        }
        self.evaluation.pending |= kept;
        due
    }

    /// Whether the loop that a read of `from` just closed is one to go round.
    pub(crate) fn may_go_round(&self, from: CellReferenceIndex) -> bool {
        if !self.evaluation.calculation.iterate || !self.evaluation.in_pass {
            return false;
        }
        let stack = &self.evaluation.stack;
        stack.iter().rposition(|c| *c == from).is_some_and(|start| {
            stack[start..].iter().all(|c| {
                !self.evaluation.circular.contains(&(c.sheet, c.row, c.column))
                    && matches!(self.fetch_cell(*c).as_deref(), Some(Cell::CellFormula { .. }))
            })
        })
    }

    /// The value a cell on a loop had before it runs: what the round starts from.
    pub(crate) fn value_last_time(&self, cell: CellReferenceIndex) -> CalcResult {
        let none = matches!(
            self.fetch_cell(cell).as_deref(),
            Some(Cell::CellFormula {
                v: FormulaValue::Unevaluated | FormulaValue::Error { ei: Error::CIRC, .. },
                ..
            })
        );
        if none { CalcResult::Number(0.0) } else { self.stored_value(cell) }
    }

    /// The rounds after the first, which `settle` made.
    pub(crate) fn go_round(&mut self) {
        let Calculation { iterate, max_rounds, max_change, .. } = self.evaluation.calculation;
        if !iterate || self.evaluation.looped.is_empty() || self.evaluation.stopped.is_some() {
            return;
        }
        let looped = std::mem::take(&mut self.evaluation.looped);
        let key = |c: &CellReferenceIndex| (c.sheet, c.row, c.column);
        let mut cells: Vec<CellReferenceIndex> = self.formula_positions();
        cells.retain(|c| looped.contains(&key(c)));
        let count = cells.len();
        // Arrays that read a loop run once it has ended.
        cells.retain(|c| matches!(self.fetch_cell(*c).as_deref(), Some(Cell::CellFormula { .. })));
        for _ in 1..max_rounds {
            let before: Vec<CalcResult> = cells.iter().map(|c| self.stored_value(*c)).collect();
            for cell in &cells {
                self.evaluation.cells.remove(&key(cell));
            }
            self.evaluation.in_pass = true;
            for cell in &cells {
                self.evaluation.root = Some(*cell);
                self.evaluate_cell(*cell);
            }
            self.evaluation.in_pass = false;
            self.evaluation.root = None;
            if self.evaluation.restart.take().is_some() || self.evaluation.stopped.is_some() {
                break;
            }
            let moved = cells.iter().zip(&before).any(|(cell, before)| match (before, self.stored_value(*cell)) {
                (CalcResult::Number(a), CalcResult::Number(b)) => (a - b).abs() >= max_change,
                (CalcResult::String(a), CalcResult::String(b)) => *a != b,
                (CalcResult::Boolean(a), CalcResult::Boolean(b)) => *a != b,
                (CalcResult::Error { error: a, .. }, CalcResult::Error { error: b, .. }) => *a != b,
                _ => true,
            });
            if !moved {
                break;
            }
        }
        if count > cells.len() && self.evaluation.stopped.is_none() {
            self.evaluation.held = cells.iter().map(key).collect();
            self.settle();
        }
        self.evaluation.looped.clear();
    }
}
