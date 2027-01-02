//! Goal seek: which number in one cell makes a formula in another give a wanted result. It is
//! worked out on a copy of the sheets, so nothing changes until somebody writes the answer.

use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use ironcalc::base::cell::CellValue;
use ironcalc::base::UserModel;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sheets::blind::Judge;
use crate::Reader;

/// Sheets with more cells are not copied for this.
const MAX_CELLS: usize = 500_000;
const MAX_TRIES: u32 = 200;
const MAX_TIME: Duration = Duration::from_secs(10);

#[cfg(test)]
thread_local! {
    /// On this thread time is up after so many tries, and not by the clock: a test must not go by the speed of
    /// the machine.
    pub(crate) static TIME_FOR_TRIES: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

fn time_is_up(until: Instant, tries: u32) -> bool {
    #[cfg(test)]
    if let Some(most) = TIME_FOR_TRIES.get() {
        return tries > most;
    }
    let _ = tries;
    Instant::now() > until
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct GoalSought {
    /// The number to write, or the nearest that was found.
    pub value: f64,
    /// What the formula gives with it.
    pub result: f64,
    /// Whether the result is the goal.
    pub found: bool,
    /// What the changing cell holds now, if a number.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<f64>,
    /// Time was up before the search came to its end: there may be an answer that was not reached.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub late: bool,
}

/// A cell, from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct CellPlace {
    pub sheet: u32,
    pub row: u32,
    pub column: u32,
}

/// Look for `x` with `f(x) = goal`: steps along the slope, and halves once the goal lies
/// between two results. `f` is None where the formula gives no number, or when time is up.
/// Returns the best `x` and its result.
fn seek(mut f: impl FnMut(f64) -> Option<f64>, start: f64, goal: f64) -> Option<(f64, f64, bool)> {
    let near = goal.abs().max(1.0) * 1e-9;
    let mut best: Option<(f64, f64)> = None;
    let mut tries = 0;
    // The distance from the goal at x.
    let mut off = |x: f64, best: &mut Option<(f64, f64)>| -> Option<f64> {
        tries += 1;
        if tries > MAX_TRIES || !x.is_finite() {
            return None;
        }
        let y = f(x).filter(|y| y.is_finite())?;
        if best.is_none_or(|(_, b)| (y - goal).abs() < (b - goal).abs()) {
            *best = Some((x, y));
        }
        Some(y - goal)
    };
    let done = |best: Option<(f64, f64)>| best.map(|(x, y)| (x, y, (y - goal).abs() <= near));
    let first = off(start, &mut best);
    if first.is_some_and(|d| d.abs() <= near) {
        return done(best);
    }
    let step = (start.abs() * 0.01).max(0.01);
    let mut bracket: Option<((f64, f64), (f64, f64))> = None;
    // Along the slope, which finds the answer of most formulas in a few steps.
    if let (Some(d0), Some(d1)) = (first, off(start + step, &mut best)) {
        let (mut a, mut b) = ((start, d0), (start + step, d1));
        for _ in 0..40 {
            if b.1.abs() <= near {
                return done(best);
            }
            if a.1.signum() != b.1.signum() {
                bracket = Some((a, b));
                break;
            }
            if a.1 == b.1 {
                break;
            }
            let x = b.0 - b.1 * (b.0 - a.0) / (b.1 - a.1);
            let Some(d) = off(x, &mut best) else { break };
            (a, b) = (b, (x, d));
        }
    }
    // Otherwise outwards on both sides, until the goal is between two results.
    if bracket.is_none() {
        let (mut left, mut right) = (first.map(|d| (start, d)), first.map(|d| (start, d)));
        for k in 0..60 {
            let far = step * 2f64.powi(k);
            for (last, x) in [(&mut right, start + far), (&mut left, start - far)] {
                let Some(d) = off(x, &mut best) else { *last = None; continue };
                if let Some(l) = last.filter(|l| l.1.signum() != d.signum()) {
                    bracket.get_or_insert((l, (x, d)));
                }
                *last = Some((x, d));
            }
            if bracket.is_some() {
                break;
            }
        }
    }
    if let Some((mut a, mut b)) = bracket {
        for i in 0..100 {
            // By the slope between the two, and every third time by halves, which always narrows.
            let cut = b.0 - b.1 * (b.0 - a.0) / (b.1 - a.1);
            let x = if i % 3 == 2 || !cut.is_finite() { a.0 + (b.0 - a.0) / 2.0 } else { cut };
            let Some(d) = off(x, &mut best) else { break };
            if d.abs() <= near || x == a.0 || x == b.0 {
                break;
            }
            if d.signum() == a.1.signum() { a = (x, d) } else { b = (x, d) }
        }
    }
    done(best)
}

/// Fewer digits when they do as well: 12.5 rather than 12.499999999998.
fn rounded(x: f64) -> impl Iterator<Item = f64> {
    [6usize, 9, 12].into_iter().filter_map(move |digits| format!("{x:.*e}", digits - 1).parse().ok())
}

impl Reader {
    /// The number for `by` that makes the formula in `cell` give `goal`.
    pub fn goal_seek(&self, cell: CellPlace, goal: f64, by: CellPlace) -> Result<GoalSought> {
        if !goal.is_finite() {
            bail!("the goal is a number");
        }
        // It holds one of the workbook's few readers for seconds.
        let _one = match self.shared().seeking.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => bail!("another goal seek is running in this workbook; try again in a few seconds"),
        };
        let judge = Judge::of(&self.db())?;
        let (bytes, before, hidden) = {
            let s = self.sheets();
            s.info(cell.sheet)?;
            s.info(by.sheet)?;
            let m = s.model()?;
            if m.get_model().workbook.worksheets.iter().map(|w| w.sheet_data.cells().count()).sum::<usize>() > MAX_CELLS {
                bail!(crate::limits::TooLarge(format!("goal seek works in workbooks with at most {MAX_CELLS} cells outside Tables")));
            }
            if !m.get_cell_content(cell.sheet, cell.row as i32 + 1, cell.column as i32 + 1).map_err(|e| anyhow!(e))?.starts_with('=') {
                bail!("the cell to set holds no formula");
            }
            let content = m.get_cell_content(by.sheet, by.row as i32 + 1, by.column as i32 + 1).map_err(|e| anyhow!(e))?;
            if content.starts_with('=') {
                bail!("the cell to change holds a formula; choose one that holds a number");
            }
            let before = match m.get_model().get_cell_value_by_index(by.sheet, by.row as i32 + 1, by.column as i32 + 1) {
                Ok(CellValue::Number(n)) => Some(n),
                _ if content.is_empty() => None,
                _ => bail!("the cell to change holds a text; choose one that holds a number"),
            };
            if let Some(why) = judge.why(&s, &[by], &[cell]) {
                bail!("{}", why.refusal("Goal seek"));
            }
            (m.to_bytes(), before, s.hidden_formulas())
        };
        let mut copy = UserModel::from_bytes(&bytes, "en").map_err(|e| anyhow!(e))?;
        copy.set_hidden_formulas(hidden);
        drop(bytes);
        copy.set_evaluation_limits(crate::limits::SHEET_EVALUATION_CELLS, None);
        let until = Instant::now() + MAX_TIME;
        let (mut late, mut tries) = (false, 0);
        let mut result = |x: f64| -> Option<f64> {
            tries += 1;
            if time_is_up(until, tries) {
                late = true;
                return None;
            }
            copy.set_user_input(by.sheet, by.row as i32 + 1, by.column as i32 + 1, &format!("{x}")).ok()?;
            if copy.evaluation_stopped().is_some() {
                return None;
            }
            match copy.get_model().get_cell_value_by_index(cell.sheet, cell.row as i32 + 1, cell.column as i32 + 1) {
                Ok(CellValue::Number(n)) => Some(n),
                _ => None,
            }
        };
        let sought = seek(&mut result, before.unwrap_or(0.0), goal);
        let near = goal.abs().max(1.0) * 1e-9;
        let better = sought.filter(|s| s.2).and_then(|(x, ..)| rounded(x).find_map(|r| result(r).filter(|y| (y - goal).abs() <= near).map(|y| (r, y, true))));
        let Some((value, result, found)) = better.or(sought) else {
            bail!(if late { "this takes too long to work out" } else { "the formula gives no number to start from" });
        };
        Ok(GoalSought { value, result, found, before, late: late && !found })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_finds_answers_and_says_when_there_is_none() {
        let near = |f: fn(f64) -> f64, start: f64, goal: f64| seek(|x| Some(f(x)), start, goal).unwrap();
        for (f, start, goal, want) in [
            ((|x| 3.0 * x + 1.0) as fn(f64) -> f64, 0.0, 10.0, 3.0),
            (|x| x * x, 1.0, 49.0, 7.0),
            (|x| x.powi(3), -1.0, 27.0, 3.0),
            (|x| (x / 100.0).exp(), 0.0, 20.0, 299.57322735539907),
        ] {
            let (x, _, found) = near(f, start, goal);
            assert!(found && (x - want).abs() < 1e-5, "{x} for {want}");
        }
        // Flat at the start, a step further on, and no answer at all.
        assert!(!near(|x| if x > 50.0 { 9.0 } else { 1.0 }, 0.0, 5.0).2);
        assert!(near(|x| (x - 50.0).max(0.0), 0.0, 5.0).2);
        assert!(!near(|x| x * x, 3.0, -4.0).2);
        assert_eq!(rounded(12.499999999998).next(), Some(12.5));
    }
}
