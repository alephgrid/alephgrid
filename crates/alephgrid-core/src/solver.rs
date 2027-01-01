//! The solver: which values of some cells make a formula largest, smallest or equal to a
//! number, while conditions on other cells hold. It works on a copy of the sheets, so nothing
//! changes until somebody writes the answer.
//!
//! Linear models go to the simplex method, whole numbers by branch and bound; that answer is
//! the best there is. Other models go to a search from a few starting points, whose answer is
//! the best one found.

use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::datatables::CellSpot;
use crate::goalseek::CellPlace;
use crate::sheets::blind::Judge;
use crate::sheets::whatif::{Held, Trial};
use crate::sheets::{column_name, CellArea};
use crate::Reader;

mod general;
mod linear;

use general::{Bounds, Seen, NEAR};
use linear::{Answer, Kind, Row};

const MAX_VARIABLES: usize = 200;
/// Without a linear model each step tries every variable twice.
const MAX_GENERAL: usize = 50;
const MAX_LIMITS: usize = 500;
const MAX_SECONDS: u32 = 60;
const MAX_NODES: u32 = 5_000;
const MAX_GENERAL_NODES: u32 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum SolveAim {
    Max,
    Min,
    Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum LimitKind {
    /// At most.
    Le,
    Eq,
    /// At least.
    Ge,
    /// Whole numbers; for cells that change.
    Whole,
    /// 0 or 1; for cells that change.
    Binary,
}

/// A condition on every cell of a range: against one number, one cell, or as many cells.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SolveLimit {
    pub cells: CellArea,
    pub kind: LimitKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub area: Option<CellArea>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum SolveMethod {
    /// Linear when the model is, else a search.
    #[default]
    Auto,
    Linear,
    Search,
}

/// What to solve; all cells are on one sheet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SolveModel {
    /// The cell whose formula is made largest, smallest or equal to `value`.
    pub cell: CellSpot,
    pub aim: SolveAim,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub value: Option<f64>,
    /// The cells that change.
    pub by: Vec<CellArea>,
    #[serde(default)]
    #[ts(optional, as = "Option<Vec<SolveLimit>>")]
    pub limits: Vec<SolveLimit>,
    /// Changing cells without a lower limit of their own stay at 0 or above.
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub positive: bool,
    #[serde(default)]
    #[ts(optional, as = "Option<SolveMethod>")]
    pub method: SolveMethod,
    /// How long to look, 1 to 60; 30 when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub seconds: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum SolveOutcome {
    /// There is no better answer (linear models).
    Best,
    /// The best one the search came to; there may be a better one elsewhere.
    Found,
    /// No values meet all limits (linear models).
    Impossible,
    /// The search came to no values that meet all limits.
    Unmet,
    /// The formula goes on without end: a limit is missing.
    Endless,
    /// Stopped by somebody, with the best answer so far.
    Stopped,
    /// Time was up, with the best answer so far.
    Late,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SolvedCell {
    pub row: u32,
    pub column: u32,
    pub value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub before: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct Solved {
    pub outcome: SolveOutcome,
    pub linear: bool,
    /// What the formula gives with the values in `cells`; none without an answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub result: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub before: Option<f64>,
    pub cells: Vec<SolvedCell>,
    /// How many limits do not hold with these values, a cell at a time.
    pub unmet: u32,
    /// How many times the workbook was worked out.
    pub tried: u32,
}

/// How far a solver that runs is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SolveProgress {
    pub running: bool,
    pub tried: u32,
    /// The best result so far that meets all limits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub best: Option<f64>,
}

/// The run in progress, for whoever asks about it.
#[derive(Debug, Clone)]
pub(crate) struct Solving {
    run: String,
    tried: u32,
    best: Option<f64>,
    stop: bool,
}

/// One side of a condition, cell by cell.
enum Side {
    Number(f64),
    Cell(usize),
}

/// The model over a copy of the sheets.
struct Field<'a> {
    trial: Trial,
    sheet: u32,
    variables: Vec<CellSpot>,
    objective: CellSpot,
    /// Cells read for the conditions.
    read: Vec<CellSpot>,
    /// `left - right`, turned so that met is at most 0 (or exactly 0).
    conditions: Vec<(Side, Side, Kind)>,
    until: Instant,
    shared: &'a crate::catalog::Shared,
    tried: u32,
    failed: bool,
}

/// The formula's value and every condition's `left - right`, as they are.
struct Raw {
    result: f64,
    gaps: Vec<f64>,
    sizes: Vec<f64>,
}

impl Field<'_> {
    fn solving<T>(&self, f: impl FnOnce(&mut Option<Solving>) -> T) -> T {
        f(&mut self.shared.solving.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn stopped(&self) -> bool {
        self.solving(|s| s.as_ref().is_some_and(|s| s.stop))
    }

    fn go_on(&self) -> bool {
        Instant::now() < self.until && !self.stopped()
    }

    fn at(&mut self, x: &[f64]) -> Option<Raw> {
        self.tried += 1;
        let tried = self.tried;
        self.solving(|s| if let Some(s) = s { s.tried = tried });
        let place = |s: &CellSpot| CellPlace { sheet: self.sheet, row: s.row, column: s.column };
        for (v, x) in self.variables.iter().zip(x) {
            if !x.is_finite() {
                return None;
            }
            self.trial.put(place(v), &format!("{x}")).ok()?;
        }
        if !self.trial.work_out() {
            self.failed = true;
            return None;
        }
        let result = self.trial.held(place(&self.objective)).number()?;
        // An empty cell counts as 0, as it does in formulas.
        let values: Vec<f64> = self.read.iter().map(|s| match self.trial.held(place(s)) { Held::Empty => Some(0.0), v => v.number() }).collect::<Option<_>>()?;
        let side = |s: &Side| match s { Side::Number(n) => *n, Side::Cell(i) => values[*i] };
        let (gaps, sizes) = self.conditions.iter().map(|(l, r, _)| (side(l) - side(r), side(r).abs().max(1.0))).unzip();
        Some(Raw { result, gaps, sizes })
    }
}

/// What the aim makes of a result: less is better.
fn cost(aim: SolveAim, value: f64, result: f64) -> f64 {
    match aim {
        SolveAim::Max => -result,
        SolveAim::Min => result,
        SolveAim::Value => (result - value).abs(),
    }
}

fn seen(raw: &Raw, conditions: &[(Side, Side, Kind)], aim: SolveAim, value: f64) -> Seen {
    let off = raw.gaps.iter().zip(&raw.sizes).zip(conditions).map(|((g, size), c)| if c.2 == Kind::Ge { -g / size } else { g / size }).collect();
    // Squared, the way to a value is smooth.
    let cost = if aim == SolveAim::Value { (raw.result - value).powi(2) } else { cost(aim, value, raw.result) };
    Seen { cost, off }
}

/// Numbers to try that are the same in every run.
struct Dice(u64);
impl Dice {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// The model written as numbers: `result = at0 + slope · x`, and a row for each condition.
struct Lines {
    at0: f64,
    slope: Vec<f64>,
    rows: Vec<Row>,
}

/// Read the model as a linear one, or find that it is none.
fn linear_model(f: &mut Field, x0: &[f64], lower: &[f64], upper: &[f64]) -> Option<Lines> {
    let n = x0.len();
    let base = f.at(x0)?;
    let mut columns: Vec<(f64, Vec<f64>)> = Vec::with_capacity(n);
    for i in 0..n {
        if !f.go_on() {
            return None;
        }
        let mut x = x0.to_vec();
        let step = x0[i].abs().max(1.0);
        x[i] += if x0[i] + step <= upper[i] { step } else { -step };
        let d = x[i] - x0[i];
        let raw = f.at(&x)?;
        columns.push(((raw.result - base.result) / d, raw.gaps.iter().zip(&base.gaps).map(|(a, b)| (a - b) / d).collect()));
    }
    let start = |b: f64, slope: &dyn Fn(usize) -> f64| b - (0..n).map(|i| slope(i) * x0[i]).sum::<f64>();
    let slope: Vec<f64> = columns.iter().map(|c| c.0).collect();
    let at0 = start(base.result, &|i| slope[i]);
    let rows: Vec<(Vec<f64>, f64)> = (0..base.gaps.len()).map(|k| (columns.iter().map(|c| c.1[k]).collect::<Vec<f64>>(), start(base.gaps[k], &|i| columns[i].1[k]))).collect();
    // The same slopes must hold far from here, in several directions.
    let mut dice = Dice(20_261_224);
    let size = x0.iter().fold(10.0f64, |m, x| m.max(x.abs()));
    for round in 0..4 {
        let far = size * [1.0, 10.0, 100.0, 0.1][round];
        let x: Vec<f64> = (0..n).map(|i| {
            let (a, b) = (lower[i].max(-far), upper[i].min(far));
            if a < b { a + (b - a) * dice.next() } else { lower[i].max(upper[i].min(0.0)) }
        }).collect();
        let raw = f.at(&x)?;
        let fits = |told: f64, slope: &mut dyn Iterator<Item = f64>, at0: f64| {
            let (mut sum, mut scale) = (at0, at0.abs().max(1.0));
            for (a, x) in slope.zip(&x) {
                sum += a * x;
                scale = scale.max((a * x).abs());
            }
            (told - sum).abs() <= 1e-7 * scale
        };
        if !fits(raw.result, &mut slope.iter().copied(), at0) || rows.iter().zip(&raw.gaps).any(|((s, c), g)| !fits(*g, &mut s.iter().copied(), *c)) {
            return None;
        }
    }
    // What is left of rounding is no slope.
    let clean = |v: Vec<f64>| { let m = v.iter().fold(0.0f64, |m, a| m.max(a.abs())); v.into_iter().map(|a| if a.abs() < m * 1e-10 { 0.0 } else { a }).collect::<Vec<f64>>() };
    Some(Lines { at0, slope: clean(slope), rows: rows.into_iter().zip(&f.conditions).map(|((s, c), k)| Row { coefficients: clean(s), kind: k.2, right: -c }).collect() })
}

/// Branch and bound: `relax` solves without the whole numbers, between bounds.
/// Returns the best point and whether everything was looked through.
#[allow(clippy::type_complexity)]
fn whole_numbers(whole: &[bool], lower: Vec<f64>, upper: Vec<f64>, max: u32, first: (Vec<f64>, f64), relax: &mut dyn FnMut(&[f64], &[f64], &[f64]) -> Result<Option<(Vec<f64>, f64)>, ()>) -> (Option<(Vec<f64>, f64)>, bool) {
    let mut best: Option<(Vec<f64>, f64)> = None;
    let mut open = vec![(lower, upper, first)];
    let mut nodes = 0;
    while let Some((lower, upper, (x, cost))) = open.pop() {
        if best.as_ref().is_some_and(|b| cost >= b.1 - 1e-9 * b.1.abs().max(1.0)) {
            continue;
        }
        // The one farthest from a whole number.
        let broken = (0..x.len()).filter(|i| whole[*i]).map(|i| (i, (x[i] - x[i].round()).abs())).filter(|(_, d)| *d > 1e-6).max_by(|a, b| a.1.total_cmp(&b.1));
        let Some((i, _)) = broken else {
            best = Some((x, cost));
            continue;
        };
        nodes += 1;
        if nodes > max {
            return (best, false);
        }
        let (mut down, mut up) = (upper.clone(), lower.clone());
        down[i] = x[i].floor();
        up[i] = x[i].ceil();
        let mut next = Vec::new();
        for (l, u) in [(lower, down), (up, upper)] {
            if l[i] > u[i] {
                continue;
            }
            match relax(&l, &u, &x) {
                Ok(Some(answer)) => next.push((l, u, answer)),
                Ok(None) => {}
                Err(()) => return (best, false),
            }
        }
        // The better half first.
        next.sort_by(|a, b| b.2 .1.total_cmp(&a.2 .1));
        open.extend(next);
    }
    (best, true)
}

struct Found {
    outcome: SolveOutcome,
    x: Option<Vec<f64>>,
}

fn solve_linear(f: &mut Field, lines: &Lines, aim: SolveAim, value: f64, lower: &[f64], upper: &[f64], whole: &[bool]) -> Found {
    let n = lower.len();
    // For a value: how far above and below it, whose sum is made least.
    let extra = if aim == SolveAim::Value { 2 } else { 0 };
    let mut costs: Vec<f64> = match aim {
        SolveAim::Max => lines.slope.iter().map(|a| -a).collect(),
        SolveAim::Min => lines.slope.clone(),
        SolveAim::Value => vec![0.0; n],
    };
    costs.extend(std::iter::repeat_n(1.0, extra));
    let mut rows: Vec<Row> = lines.rows.iter().map(|r| { let mut r = r.clone(); r.coefficients.extend(std::iter::repeat_n(0.0, extra)); r }).collect();
    if extra > 0 {
        let mut coefficients = lines.slope.clone();
        coefficients.extend([-1.0, 1.0]);
        rows.push(Row { coefficients, kind: Kind::Eq, right: value - lines.at0 });
    }
    let widen = |b: &[f64], with: f64| { let mut b = b.to_vec(); b.extend(std::iter::repeat_n(with, extra)); b };
    let whole = { let mut w = whole.to_vec(); w.extend(std::iter::repeat_n(false, extra)); w };
    let mut endless = false;
    let mut cut = false;
    let mut relax = |l: &[f64], u: &[f64], _: &[f64]| -> Result<Option<(Vec<f64>, f64)>, ()> {
        match linear::minimize(&costs, &rows, l, u, || f.go_on()) {
            Answer::Best(x) => { let c = x.iter().zip(&costs).map(|(a, b)| a * b).sum(); Ok(Some((x, c))) }
            Answer::Infeasible => Ok(None),
            Answer::Unbounded => { endless = true; Err(()) }
            Answer::Unfinished => { cut = true; Err(()) }
        }
    };
    let (l, u) = (widen(lower, 0.0), widen(upper, f64::INFINITY));
    let first = relax(&l, &u, &[]);
    let (best, all) = match first {
        Ok(Some(first)) => whole_numbers(&whole, l, u, MAX_NODES, first, &mut relax),
        Ok(None) => (None, true),
        Err(()) => (None, false),
    };
    let x = best.map(|(x, _)| x.iter().take(n).zip(&whole).map(|(x, w)| if *w { x.round() } else { *x }).collect::<Vec<f64>>());
    let outcome = if endless { SolveOutcome::Endless } else if all { if x.is_some() { SolveOutcome::Best } else { SolveOutcome::Impossible } } else if f.stopped() { SolveOutcome::Stopped } else { SolveOutcome::Late };
    Found { outcome, x }
}

#[allow(clippy::too_many_arguments)]
fn solve_general(f: &mut Field, aim: SolveAim, value: f64, x0: &[f64], lower: &[f64], upper: &[f64], whole: &[bool]) -> Result<Found> {
    let n = x0.len();
    let equal: Vec<bool> = f.conditions.iter().map(|c| c.2 == Kind::Eq).collect();
    let field = std::cell::RefCell::new(f);
    let go_on = || field.borrow().go_on();
    // The best point so far that meets every limit, for when the search is cut short.
    let held: std::cell::RefCell<Option<(Vec<f64>, f64)>> = Default::default();
    let look = |lower: &[f64], upper: &[f64], start: &[f64]| {
        let bounds = Bounds { lower, upper, equal: &equal };
        let mut see = |x: &[f64]| {
            let mut f = field.borrow_mut();
            let raw = f.at(x)?;
            let s = seen(&raw, &f.conditions, aim, value);
            if bounds.miss(&s.off) <= NEAR && x.iter().zip(whole).all(|(x, w)| !w || (x - x.round()).abs() < 1e-6) {
                let mut held = held.borrow_mut();
                if held.as_ref().is_none_or(|h| s.cost < h.1) {
                    *held = Some((x.to_vec(), s.cost));
                }
                f.solving(|p| if let Some(p) = p {
                    if p.best.is_none_or(|b| cost(aim, value, raw.result) < cost(aim, value, b)) { p.best = Some(raw.result); }
                });
            }
            Some(s)
        };
        general::minimize(start, &bounds, &mut see, &go_on).map(|(x, s)| { let miss = bounds.miss(&s.off); (x, s.cost, miss) })
    };
    // From here, from the middle, and from a few other places.
    let mut dice = Dice(7);
    let size = x0.iter().fold(10.0f64, |m, x| m.max(2.0 * x.abs()));
    let mut starts = vec![x0.to_vec()];
    for k in 0..if n <= 10 { 4 } else { 2 } {
        starts.push((0..n).map(|i| {
            let (a, b) = (lower[i].max(-size), upper[i].min(size).max(lower[i].max(-size)));
            a + (b - a) * if k == 0 { 0.5 } else { dice.next() }
        }).collect());
    }
    let mut best: Option<(Vec<f64>, f64, f64)> = None;
    for s in &starts {
        if !go_on() {
            break;
        }
        if let Some(a) = look(lower, upper, s) {
            let better = best.as_ref().is_none_or(|b| if a.2 <= NEAR && b.2 <= NEAR { a.1 < b.1 - 1e-9 * b.1.abs().max(1.0) } else { a.2 < b.2 });
            if better {
                best = Some(a);
            }
        }
    }
    let Some((x, c, miss)) = best else {
        if field.borrow().failed {
            bail!(crate::limits::TooLarge("the workbook takes too long to work out for the solver".into()));
        }
        bail!("the cell to solve for, or a cell of a limit, gives no number for the values that were tried");
    };
    if miss > NEAR {
        return Ok(Found { outcome: ended(&field.borrow(), SolveOutcome::Unmet), x: Some(x) });
    }
    if !whole.contains(&true) {
        return Ok(Found { outcome: ended(&field.borrow(), SolveOutcome::Found), x: Some(x) });
    }
    let mut relax = |l: &[f64], u: &[f64], x: &[f64]| if !go_on() { Err(()) } else { Ok(look(l, u, x).filter(|a| a.2 <= NEAR).map(|a| (a.0, a.1))) };
    let (best, _) = whole_numbers(whole, lower.to_vec(), upper.to_vec(), MAX_GENERAL_NODES, (x.clone(), c), &mut relax);
    // What the halving came to, or a better point met on the way.
    let best = match (best, held.take()) {
        (Some(a), Some(b)) => Some(if b.1 < a.1 { b } else { a }),
        (a, b) => a.or(b),
    };
    Ok(match best {
        Some((x, _)) => Found { outcome: ended(&field.borrow(), SolveOutcome::Found), x: Some(x.iter().zip(whole).map(|(x, w)| if *w { x.round() } else { *x }).collect()) },
        // Cut short before any whole answer: the point without whole numbers is no answer.
        None => Found { outcome: ended(&field.borrow(), SolveOutcome::Unmet), x: None },
    })
}

fn ended(f: &Field, otherwise: SolveOutcome) -> SolveOutcome {
    if f.stopped() { SolveOutcome::Stopped } else if !f.go_on() { SolveOutcome::Late } else { otherwise }
}

/// Fewer digits when they do as well.
fn tidy(x: f64, digits: usize) -> f64 {
    format!("{x:.*e}", digits - 1).parse().unwrap_or(x)
}

fn spots(a: &CellArea) -> impl Iterator<Item = CellSpot> + '_ {
    (a.row..a.row + a.rows).flat_map(|row| (a.column..a.column + a.columns).map(move |column| CellSpot { row, column }))
}

fn name(s: &CellSpot) -> String {
    format!("{}{}", column_name(s.column), s.row + 1)
}

impl Reader {
    /// Look for the values of the changing cells that serve the aim best. `run` names the run
    /// for [`Reader::solve_progress`] and [`Reader::stop_solving`].
    pub fn solve(&self, sheet: u32, model: &SolveModel, run: &str) -> Result<Solved> {
        let value = match (model.aim, model.value) {
            (SolveAim::Value, None) => bail!("give the value the formula is to reach"),
            (_, v) => v.unwrap_or(0.0),
        };
        if !value.is_finite() {
            bail!("the value to reach is a number");
        }
        for a in model.by.iter().chain(model.limits.iter().flat_map(|l| std::iter::once(&l.cells).chain(l.area.as_ref()))) {
            a.check("solver")?;
        }
        let size = |a: &CellArea| a.rows as usize * a.columns as usize;
        if model.by.iter().map(size).sum::<usize>() > MAX_VARIABLES {
            bail!(crate::limits::TooLarge(format!("the solver changes at most {MAX_VARIABLES} cells")));
        }
        if model.limits.iter().filter(|l| !matches!(l.kind, LimitKind::Whole | LimitKind::Binary)).map(|l| size(&l.cells)).sum::<usize>() > MAX_LIMITS {
            bail!(crate::limits::TooLarge(format!("the solver takes at most {MAX_LIMITS} limits, one for each cell of a range")));
        }
        let mut variables: Vec<CellSpot> = Vec::new();
        for s in model.by.iter().flat_map(spots) {
            if !variables.contains(&s) {
                variables.push(s);
            }
        }
        if variables.is_empty() {
            bail!("name the cells to change");
        }
        let n = variables.len();
        let (mut lower, mut upper, mut whole) = (vec![f64::NEG_INFINITY; n], vec![f64::INFINITY; n], vec![false; n]);
        let mut read: Vec<CellSpot> = Vec::new();
        let mut conditions = Vec::new();
        for l in &model.limits {
            let which = |s: &CellSpot| variables.iter().position(|v| v == s);
            if matches!(l.kind, LimitKind::Whole | LimitKind::Binary) {
                for s in spots(&l.cells) {
                    let Some(i) = which(&s) else { bail!("{} is no changing cell; only those are held to whole numbers", name(&s)) };
                    whole[i] = true;
                    if l.kind == LimitKind::Binary {
                        (lower[i], upper[i]) = (lower[i].max(0.0), upper[i].min(1.0));
                    }
                }
                continue;
            }
            let right: Vec<CellSpot> = l.area.as_ref().map(|a| spots(a).collect()).unwrap_or_default();
            if l.area.is_none() && !l.value.is_some_and(f64::is_finite) {
                bail!("a limit needs a number or a cell on its right side");
            }
            if right.len() > 1 && right.len() != size(&l.cells) {
                bail!("the two sides of a limit have as many cells, or the right side has one");
            }
            for (k, s) in spots(&l.cells).enumerate() {
                if let (Some(i), Some(v), true) = (which(&s), l.value, right.is_empty()) {
                    if l.kind != LimitKind::Ge { upper[i] = upper[i].min(v); }
                    if l.kind != LimitKind::Le { lower[i] = lower[i].max(v); }
                    continue;
                }
                let mut cell = |s: CellSpot| Side::Cell(read.iter().position(|r| *r == s).unwrap_or_else(|| { read.push(s); read.len() - 1 }));
                let left = cell(s);
                let right = match right.len() { 0 => Side::Number(l.value.unwrap_or(0.0)), 1 => cell(right[0]), _ => cell(right[k]) };
                conditions.push((left, right, match l.kind { LimitKind::Le => Kind::Le, LimitKind::Ge => Kind::Ge, _ => Kind::Eq }));
            }
        }
        for i in 0..n {
            if model.positive && lower[i] == f64::NEG_INFINITY {
                lower[i] = 0.0;
            }
            if whole[i] {
                (lower[i], upper[i]) = (lower[i].ceil(), upper[i].floor());
            }
        }
        // It holds one of the workbook's few readers for as long as it looks.
        let _one = match self.shared().seeking.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => bail!("a goal seek or a solver is running in this workbook; try again when it is done"),
        };
        let judge = Judge::of(&self.db())?;
        let place = |s: &CellSpot| CellPlace { sheet, row: s.row, column: s.column };
        let bytes = {
            let s = self.sheets();
            s.info(sheet)?;
            if !s.typed(sheet, model.cell.row, model.cell.column)?.starts_with('=') {
                bail!("the cell to solve for, {}, holds no formula", name(&model.cell));
            }
            for v in &variables {
                if s.typed(sheet, v.row, v.column)?.starts_with('=') {
                    bail!("the changing cell {} holds a formula; choose cells that hold numbers", name(v));
                }
                if matches!(s.held(sheet, v.row, v.column)?, Held::Text(_) | Held::Bool(_)) {
                    bail!("the changing cell {} holds a text; choose cells that hold numbers", name(v));
                }
            }
            let tried: Vec<CellPlace> = variables.iter().map(place).collect();
            let results: Vec<CellPlace> = std::iter::once(&model.cell).chain(&read).map(place).collect();
            if let Some(why) = judge.why(&s, &tried, &results) {
                bail!("{}", why.refusal("The solver"));
            }
            s.for_trial("the solver")?
        };
        let trial = Trial::open(&bytes)?;
        drop(bytes);
        let before: Vec<Option<f64>> = variables.iter().map(|v| trial.held(place(v)).number()).collect();
        let result_before = trial.held(place(&model.cell)).number();
        *self.shared().solving.lock().unwrap_or_else(|e| e.into_inner()) = Some(Solving { run: run.to_string(), tried: 0, best: None, stop: false });
        let seconds = model.seconds.unwrap_or(30).clamp(1, MAX_SECONDS);
        let mut f = Field { trial, sheet, variables, objective: model.cell, read, conditions, until: Instant::now() + Duration::from_secs(seconds as u64), shared: self.shared(), tried: 0, failed: false };
        let out = run_model(&mut f, model, value, &before, result_before, &lower, &upper, &whole);
        f.solving(|s| *s = None);
        out
    }

    /// How far the run is; `running` is false once it ended.
    pub fn solve_progress(&self, run: &str) -> SolveProgress {
        let s = self.shared().solving.lock().unwrap_or_else(|e| e.into_inner());
        match s.as_ref().filter(|s| s.run == run) {
            Some(s) => SolveProgress { running: true, tried: s.tried, best: s.best },
            None => SolveProgress { running: false, tried: 0, best: None },
        }
    }

    /// Ask the run to end; it answers with the best it has.
    pub fn stop_solving(&self, run: &str) -> SolveProgress {
        if let Some(s) = self.shared().solving.lock().unwrap_or_else(|e| e.into_inner()).as_mut().filter(|s| s.run == run) {
            s.stop = true;
        }
        self.solve_progress(run)
    }
}

#[allow(clippy::too_many_arguments)]
fn run_model(f: &mut Field, model: &SolveModel, value: f64, before: &[Option<f64>], result_before: Option<f64>, lower: &[f64], upper: &[f64], whole: &[bool]) -> Result<Solved> {
    let n = before.len();
    let nothing = |outcome, linear, tried| Solved { outcome, linear, result: None, before: result_before, cells: vec![], unmet: 0, tried };
    if (0..n).any(|i| lower[i] > upper[i]) {
        return Ok(nothing(SolveOutcome::Impossible, true, 0));
    }
    let x0: Vec<f64> = (0..n).map(|i| { let x = before[i].unwrap_or(0.0).max(lower[i]).min(upper[i]); if whole[i] { x.round() } else { x } }).collect();
    let lines = if model.method == SolveMethod::Search { None } else { linear_model(f, &x0, lower, upper) };
    if model.method == SolveMethod::Linear && lines.is_none() && f.go_on() {
        bail!("this model is not linear: a result does not follow the changing cells in straight lines. Choose the automatic method or the search");
    }
    let mut found = lines.as_ref().map(|l| solve_linear(f, l, model.aim, value, lower, upper, whole));
    // The formulas have the last word: a bend the probes missed shows here.
    if let (Some(Found { outcome: SolveOutcome::Best, x: Some(x) }), Some(l)) = (&found, &lines) {
        let told = l.at0 + l.slope.iter().zip(x).map(|(a, b)| a * b).sum::<f64>();
        let fits = f.at(x).is_some_and(|raw| {
            let s = seen(&raw, &f.conditions, model.aim, value);
            let equal: Vec<bool> = f.conditions.iter().map(|c| c.2 == Kind::Eq).collect();
            (raw.result - told).abs() <= 1e-6 * told.abs().max(1.0) && Bounds { lower, upper, equal: &equal }.miss(&s.off) <= NEAR
        });
        if !fits && model.method != SolveMethod::Linear {
            found = None;
        }
    }
    let linear = found.is_some();
    let found = match found {
        Some(f) => f,
        None => {
            if n > MAX_GENERAL {
                bail!(crate::limits::TooLarge(format!("this model is not linear; for such models the solver changes at most {MAX_GENERAL} cells")));
            }
            solve_general(f, model.aim, value, &x0, lower, upper, whole)?
        }
    };
    let Some(mut x) = found.x else { return Ok(nothing(found.outcome, linear, f.tried)) };
    let equal: Vec<bool> = f.conditions.iter().map(|c| c.2 == Kind::Eq).collect();
    let bounds = Bounds { lower, upper, equal: &equal };
    let Some(mut raw) = f.at(&x) else { bail!("the cell to solve for gives no number with the values that were found") };
    let miss = |raw: &Raw, f: &Field| bounds.miss(&seen(raw, &f.conditions, model.aim, value).off);
    let least = cost(model.aim, value, raw.result);
    for digits in [4usize, 6, 9, 12] {
        let y: Vec<f64> = x.iter().map(|v| tidy(*v, digits)).collect();
        if y == x {
            break;
        }
        if y.iter().enumerate().any(|(i, y)| *y < lower[i] || *y > upper[i]) {
            continue;
        }
        if let Some(r) = f.at(&y) {
            // Of a search, whose last digits are chance, a little may be given up.
            let room = if linear { 1e-9 } else { 1e-7 };
            if cost(model.aim, value, r.result) <= least + room * least.abs().max(1.0) && miss(&r, f) <= miss(&raw, f).max(1e-9) {
                (x, raw) = (y, r);
                break;
            }
        }
    }
    let s = seen(&raw, &f.conditions, model.aim, value);
    let unmet = s.off.iter().zip(&equal).filter(|(g, eq)| if **eq { g.abs() > NEAR } else { **g > NEAR }).count() as u32;
    let cells = f.variables.iter().zip(&x).zip(before).map(|((v, x), b)| SolvedCell { row: v.row, column: v.column, value: if *x == 0.0 { 0.0 } else { *x }, before: *b }).collect();
    Ok(Solved { outcome: found.outcome, linear, result: Some(raw.result), before: result_before, cells, unmet, tried: f.tried })
}
