//! `FORECAST.ETS`, `.CONFINT`, `.SEASONALITY` and `.STAT`: additive exponential smoothing with a
//! trend and, if there is one, a season (Holt-Winters; "AAA").
//!
//! The method is public; how other programs look for the best smoothing weights is not. On data
//! without noise every way gives the same forecast. On noisy data the numbers here are close to
//! those of other programs, not equal to them.

use statrs::distribution::{ContinuousCDF, Normal};

use super::{fail, given};
use crate::{
    calc_result::CalcResult,
    expressions::{
        parser::{ArrayNode, Node},
        token::Error,
        types::CellReferenceIndex,
    },
    formatter::dates::from_excel_date,
    model::Model,
};

/// The longest season: the hours of a year.
const LONGEST_SEASON: i64 = 8760;
/// The most points a filled series may have.
const MOST_POINTS: usize = 200_000;
/// The most steps ahead a confidence interval adds up.
const MOST_STEPS: f64 = 100_000.0;

/// Values at equal distances in time.
#[derive(Debug)]
struct Series {
    values: Vec<f64>,
    start: f64,
    step: f64,
    /// The timeline counts months: a date on the same day of every month.
    monthly: bool,
    /// The distance between two dates of the timeline as it was given.
    given_step: f64,
    /// The first date of the timeline as it was given.
    given_start: f64,
}

#[derive(Debug, Clone, Copy)]
struct Weights {
    alpha: f64,
    beta: f64,
    gamma: f64,
}

struct Fit {
    weights: Weights,
    season: usize,
    level: f64,
    trend: f64,
    /// The season's offsets, the next point's first.
    offsets: Vec<f64>,
    residuals: Vec<f64>,
}

/// A date as a number of months, with the part of the month that has passed.
fn months(date: f64) -> Option<(f64, u32, bool)> {
    use chrono::Datelike;
    let day = from_excel_date(date.floor() as i64).ok()?;
    let last = day.succ_opt()?.month() != day.month();
    let count = f64::from(day.year()) * 12.0 + f64::from(day.month0());
    Some((count, day.day(), last))
}

/// The smallest gap of the sorted times, if every gap is a whole number of it.
fn constant_step(times: &[f64]) -> Option<f64> {
    let gaps = times.windows(2).map(|w| w[1] - w[0]);
    let step = gaps.clone().reduce(f64::min)?;
    if step.is_nan() || step <= 0.0 {
        return None;
    }
    let whole = |gap: f64| {
        let n = (gap / step).round();
        (gap - n * step).abs() <= 1e-6 * step * n.max(1.0)
    };
    gaps.clone().all(whole).then_some(step)
}

fn combine(values: &mut [f64], how: i64) -> Option<f64> {
    let n = values.len() as f64;
    Some(match how {
        1 => values.iter().sum::<f64>() / n,
        2 | 3 => n,
        4 => values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        5 => {
            values.sort_by(f64::total_cmp);
            let half = values.len() / 2;
            if values.len() % 2 == 1 {
                values[half]
            } else {
                (values[half - 1] + values[half]) / 2.0
            }
        }
        6 => values.iter().copied().fold(f64::INFINITY, f64::min),
        7 => values.iter().sum(),
        _ => return None,
    })
}

/// Orders the points, joins those at the same time and fills the missing ones.
fn build_series(
    mut points: Vec<(f64, f64)>,
    fill: bool,
    aggregation: i64,
) -> Result<Series, (Error, &'static str)> {
    if !(1..=7).contains(&aggregation) {
        return Err((Error::NUM, "The aggregation is a number from 1 to 7"));
    }
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut times: Vec<f64> = Vec::new();
    let mut values: Vec<f64> = Vec::new();
    for same in points.chunk_by(|a, b| a.0 == b.0) {
        let mut group: Vec<f64> = same.iter().map(|p| p.1).collect();
        times.push(same[0].0);
        values.push(combine(&mut group, aggregation).ok_or((Error::NUM, "Bad aggregation"))?);
    }
    if times.len() < 3 {
        return Err((Error::NUM, "A forecast needs at least three points"));
    }
    let given_step = times.windows(2).map(|w| w[1] - w[0]).fold(f64::INFINITY, f64::min);
    let given_start = times[0];
    let mut monthly = false;
    let step = match constant_step(&times) {
        Some(step) => step,
        None => {
            // Months, quarters and years have no constant length in days
            let as_months: Option<Vec<(f64, u32, bool)>> = times.iter().map(|t| months(*t)).collect();
            let as_months = as_months.filter(|m| {
                m.iter().all(|x| x.1 == m[0].1) || m.iter().all(|x| x.2)
            });
            let counts: Option<Vec<f64>> = as_months.map(|m| m.iter().map(|x| x.0).collect());
            match counts.as_deref().and_then(constant_step) {
                Some(step) => {
                    times = counts.unwrap_or_default();
                    monthly = true;
                    step
                }
                None => return Err((Error::NUM, "The timeline has no constant step")),
            }
        }
    };
    let start = times[0];
    let last = times[times.len() - 1];
    let steps = ((last - start) / step).round();
    if steps >= MOST_POINTS as f64 {
        return Err((Error::NUM, "The timeline is too long"));
    }
    let n = steps as usize + 1;
    let missing = n - times.len();
    if missing as f64 > 0.3 * n as f64 {
        return Err((Error::NUM, "More than 30% of the timeline is missing"));
    }
    let mut filled: Vec<Option<f64>> = vec![None; n];
    for (t, v) in times.iter().zip(&values) {
        if let Some(place) = filled.get_mut(((t - start) / step).round() as usize) {
            *place = Some(*v);
        }
    }
    let mut out = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        if let Some(v) = filled[i] {
            out.push(v);
            i += 1;
            continue;
        }
        // The first and the last point are never missing
        let next = (i..n).find(|j| filled[*j].is_some()).unwrap_or(n);
        let before = out.last().copied().unwrap_or(0.0);
        let after = filled.get(next).copied().flatten().unwrap_or(before);
        let gap = (next - i + 1) as f64;
        for j in i..next {
            out.push(if fill {
                before + (after - before) * (j - i + 1) as f64 / gap
            } else {
                0.0
            });
        }
        i = next;
    }
    Ok(Series { values: out, start, step, monthly, given_step, given_start })
}

/// The line of least squares: its value at position 0 and its slope.
fn line(values: &[f64]) -> (f64, f64) {
    let n = values.len() as f64;
    let mean_x = (n - 1.0) / 2.0;
    let mean_y = values.iter().sum::<f64>() / n;
    let (mut xy, mut xx) = (0.0, 0.0);
    for (i, y) in values.iter().enumerate() {
        let x = i as f64 - mean_x;
        xy += x * (y - mean_y);
        xx += x * x;
    }
    let slope = if xx > 0.0 { xy / xx } else { 0.0 };
    (mean_y - slope * mean_x, slope)
}

/// The length of the season, 1 if there is none: the distance at which the series, without its
/// trend, looks most like itself.
fn detect_season(values: &[f64]) -> usize {
    let n = values.len();
    if n < 4 {
        return 1;
    }
    let (base, slope) = line(values);
    let rest: Vec<f64> =
        values.iter().enumerate().map(|(i, y)| y - base - slope * i as f64).collect();
    let total: f64 = rest.iter().map(|r| r * r).sum();
    let size: f64 = values.iter().map(|v| v * v).sum();
    if total <= 1e-18 * size.max(f64::MIN_POSITIVE) {
        return 1;
    }
    let longest = (n / 2).min(LONGEST_SEASON as usize).min(MOST_POINTS * 100 / n);
    let alike = |lag: usize| -> f64 {
        rest[lag..].iter().zip(&rest).map(|(a, b)| a * b).sum::<f64>() / total
    };
    let r: Vec<f64> = (0..=longest + 1).map(|lag| if lag < n { alike(lag) } else { 0.0 }).collect();
    let enough = (1.96 / (n as f64).sqrt()).max(0.3);
    let mut best = 1;
    let mut best_r = enough;
    for lag in 2..=longest {
        if r[lag] > best_r && r[lag] > r[lag - 1] && r[lag] >= r[lag + 1] {
            best = lag;
            best_r = r[lag];
        }
    }
    best
}

/// The state before the first point: level, trend and the season's offsets.
fn first_state(values: &[f64], season: usize) -> (f64, f64, Vec<f64>) {
    if season < 2 {
        let some = &values[..values.len().min(10)];
        let (base, slope) = line(some);
        return (base - slope, slope, vec![0.0]);
    }
    let seasons = values.len() / season;
    let mean = |k: usize| {
        values[k * season..(k + 1) * season].iter().sum::<f64>() / season as f64
    };
    let trend = if seasons > 1 {
        (mean(seasons - 1) - mean(0)) / ((seasons - 1) * season) as f64
    } else {
        0.0
    };
    let middle = (season as f64 - 1.0) / 2.0;
    let offsets = (0..season)
        .map(|i| {
            (0..seasons)
                .map(|k| values[k * season + i] - mean(k) - trend * (i as f64 - middle))
                .sum::<f64>()
                / seasons as f64
        })
        .collect();
    (mean(0) - trend * (middle + 1.0), trend, offsets)
}

fn run(values: &[f64], season: usize, w: Weights, residuals: Option<&mut Vec<f64>>) -> (f64, f64, f64, Vec<f64>) {
    let (mut level, mut trend, mut offsets) = first_state(values, season);
    let mut sum = 0.0;
    let mut kept = residuals;
    let m = offsets.len();
    for (i, y) in values.iter().enumerate() {
        let s = offsets[i % m];
        let error = y - (level + trend + s);
        sum += error * error;
        if let Some(kept) = &mut kept {
            kept.push(error);
        }
        let before = level;
        level = w.alpha * (y - s) + (1.0 - w.alpha) * (level + trend);
        trend = w.beta * (level - before) + (1.0 - w.beta) * trend;
        if season > 1 {
            offsets[i % m] = w.gamma * (y - level) + (1.0 - w.gamma) * s;
        }
    }
    offsets.rotate_left(values.len() % m);
    (sum, level, trend, offsets)
}

/// The weights with the least squared error of the one-step forecasts: a coarse grid, then ever
/// smaller steps around its best point.
fn fit(values: &[f64], season: usize) -> Fit {
    const LOW: f64 = 0.0001;
    const HIGH: f64 = 0.9999;
    let error = |w: Weights| {
        let e = run(values, season, w, None).0;
        if e.is_finite() { e } else { f64::INFINITY }
    };
    let grid = [0.001, 0.1, 0.3, 0.5, 0.7, 0.9];
    let gammas: &[f64] = if season > 1 { &grid } else { &grid[..1] };
    let mut best = Weights { alpha: grid[0], beta: grid[0], gamma: grid[0] };
    let mut least = error(best);
    for &alpha in &grid {
        for &beta in &grid {
            for &gamma in gammas {
                let w = Weights { alpha, beta, gamma };
                let e = error(w);
                if e < least {
                    (best, least) = (w, e);
                }
            }
        }
    }
    let mut step = 0.1;
    while step > 0.0005 {
        let mut better = false;
        for axis in 0..if season > 1 { 3 } else { 2 } {
            for sign in [-1.0, 1.0] {
                let mut w = best;
                let value = match axis {
                    0 => &mut w.alpha,
                    1 => &mut w.beta,
                    _ => &mut w.gamma,
                };
                *value = (*value + sign * step).clamp(LOW, HIGH);
                let e = error(w);
                if e < least {
                    (best, least) = (w, e);
                    better = true;
                }
            }
        }
        if !better {
            step /= 2.0;
        }
    }
    let mut residuals = Vec::with_capacity(values.len());
    let (_, level, trend, offsets) = run(values, season, best, Some(&mut residuals));
    Fit { weights: best, season, level, trend, offsets, residuals }
}

impl Fit {
    /// The forecast a number of steps after the last point; between two steps, on the line
    /// between them.
    fn forecast(&self, steps: f64) -> f64 {
        let at = |h: f64| {
            let m = self.offsets.len() as f64;
            let offset = self.offsets[(h - 1.0).rem_euclid(m) as usize];
            self.level + self.trend * h + offset
        };
        let low = steps.floor();
        let part = steps - low;
        if part < 1e-9 {
            at(low)
        } else {
            at(low) * (1.0 - part) + at(low + 1.0) * part
        }
    }

    /// Half the width of the interval that holds the true value with this confidence.
    fn margin(&self, steps: f64, confidence: f64) -> Option<f64> {
        let used = if self.season > 1 { 3.0 } else { 2.0 };
        let n = self.residuals.len() as f64;
        let squares: f64 = self.residuals.iter().map(|r| r * r).sum();
        let variance = squares / (n - used).max(1.0);
        let Weights { alpha, beta, gamma } = self.weights;
        let ahead = steps.ceil().max(1.0) as usize;
        let mut spread = 1.0;
        for j in 1..ahead {
            let mut c = alpha * (1.0 + j as f64 * beta);
            if self.season > 1 && j % self.season == 0 {
                c += gamma * (1.0 - alpha);
            }
            spread += c * c;
        }
        let z = Normal::new(0.0, 1.0).ok()?.inverse_cdf(0.5 + confidence / 2.0);
        Some(z * (variance * spread).sqrt())
    }
}

impl<'a> Model<'a> {
    /// The numbers of a list, blanks as none.
    fn ets_list(&mut self, arg: &Node, cell: CellReferenceIndex) -> Result<Vec<Option<f64>>, CalcResult> {
        self.table_of(arg, cell)?
            .into_iter()
            .flatten()
            .map(|v| match v {
                ArrayNode::Number(n) => Ok(Some(n)),
                ArrayNode::Empty => Ok(None),
                ArrayNode::Error(e) => Err(CalcResult::new_error(e, cell, String::new())),
                ArrayNode::Boolean(_) | ArrayNode::String(_) => {
                    Err(fail(Error::VALUE, cell, "The values and the timeline must be numbers"))
                }
            })
            .collect()
    }

    /// The series of two lists. `completion` is where the argument about missing points is; the
    /// one about points at the same time follows it.
    fn ets_series(
        &mut self,
        values: &Node,
        timeline: &Node,
        args: &[Node],
        completion: usize,
        cell: CellReferenceIndex,
    ) -> Result<Series, CalcResult> {
        let values = self.ets_list(values, cell)?;
        let timeline = self.ets_list(timeline, cell)?;
        if values.len() != timeline.len() {
            return Err(fail(Error::NA, cell, "The values and the timeline differ in size"));
        }
        let fill = match self.whole(args, completion, 1, cell)? {
            0 => false,
            1 => true,
            _ => return Err(fail(Error::NUM, cell, "The data completion is 0 or 1")),
        };
        let aggregation = self.whole(args, completion + 1, 1, cell)?;
        // A time without a value is a missing point
        let points = timeline.into_iter().zip(values).filter_map(|(t, v)| Some((t?, v?))).collect();
        build_series(points, fill, aggregation).map_err(|(error, why)| fail(error, cell, why))
    }

    fn ets_fit(
        &mut self,
        series: &Series,
        args: &[Node],
        season_at: usize,
        cell: CellReferenceIndex,
    ) -> Result<Fit, CalcResult> {
        let season = match given(args, season_at) {
            Some(arg) => self.get_number(arg, cell)?,
            None => 1.0,
        };
        let n = series.values.len();
        // Every try of the search reads the whole series
        if !self.evaluation.spend(n as u64 * 50) {
            return Err(fail(Error::CALC, cell, "The calculation was stopped"));
        }
        let season = if season == 1.0 {
            detect_season(&series.values)
        } else if season == 0.0 {
            1
        } else if season > 1.0 && season <= LONGEST_SEASON as f64 && season.fract() == 0.0 {
            season as usize
        } else {
            return Err(fail(Error::NUM, cell, "The season is a whole number from 0 to 8760"));
        };
        if season > n {
            return Err(fail(Error::NUM, cell, "The season is longer than the series"));
        }
        Ok(fit(&series.values, season))
    }

    /// Calls `f` with the number of steps from the last point to every target.
    fn ets_targets(
        &mut self,
        target: &Node,
        series: &Series,
        cell: CellReferenceIndex,
        f: &dyn Fn(f64) -> Result<f64, Error>,
    ) -> CalcResult {
        self.apply_number_unary(target, cell, |date| {
            let at = if series.monthly {
                let (count, day, last) = months(date).ok_or(Error::NUM)?;
                let (_, first_day, at_end) = months(series.given_start).unwrap_or((0.0, day, last));
                let whole = day == first_day || (last && (at_end || first_day > day));
                count + if whole { 0.0 } else { (f64::from(day) - f64::from(first_day)) / 31.0 }
            } else {
                date
            };
            let steps = (at - series.start) / series.step - (series.values.len() - 1) as f64;
            if !steps.is_finite() || steps < -1e-9 {
                return Err(Error::NUM);
            }
            let nearest = steps.round();
            f(if (steps - nearest).abs() < 1e-6 { nearest } else { steps })
        })
    }

    /// `FORECAST.ETS(target, values, timeline, [seasonality], [data_completion], [aggregation])`
    pub(crate) fn fn_forecast_ets(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if !(3..=6).contains(&args.len()) {
            return CalcResult::new_args_number_error(cell);
        }
        let series = match self.ets_series(&args[1], &args[2], args, 4, cell) {
            Ok(s) => s,
            Err(e) => return e,
        };
        let fit = match self.ets_fit(&series, args, 3, cell) {
            Ok(f) => f,
            Err(e) => return e,
        };
        self.ets_targets(&args[0], &series, cell, &|steps| {
            Some(fit.forecast(steps)).filter(|v| v.is_finite()).ok_or(Error::NUM)
        })
    }

    /// `FORECAST.ETS.CONFINT(target, values, timeline, [confidence], [seasonality], …)`
    pub(crate) fn fn_forecast_ets_confint(
        &mut self,
        args: &[Node],
        cell: CellReferenceIndex,
    ) -> CalcResult {
        if !(3..=7).contains(&args.len()) {
            return CalcResult::new_args_number_error(cell);
        }
        let confidence = match given(args, 3) {
            Some(arg) => match self.get_number(arg, cell) {
                Ok(c) => c,
                Err(e) => return e,
            },
            None => 0.95,
        };
        if !(confidence > 0.0 && confidence < 1.0) {
            return fail(Error::NUM, cell, "The confidence must be between 0 and 1");
        }
        let series = match self.ets_series(&args[1], &args[2], args, 5, cell) {
            Ok(s) => s,
            Err(e) => return e,
        };
        let fit = match self.ets_fit(&series, args, 4, cell) {
            Ok(f) => f,
            Err(e) => return e,
        };
        self.ets_targets(&args[0], &series, cell, &|steps| {
            if steps > MOST_STEPS {
                return Err(Error::NUM);
            }
            fit.margin(steps, confidence).filter(|v| v.is_finite()).ok_or(Error::NUM)
        })
    }

    /// `FORECAST.ETS.SEASONALITY(values, timeline, [data_completion], [aggregation])`
    pub(crate) fn fn_forecast_ets_seasonality(
        &mut self,
        args: &[Node],
        cell: CellReferenceIndex,
    ) -> CalcResult {
        if !(2..=4).contains(&args.len()) {
            return CalcResult::new_args_number_error(cell);
        }
        match self.ets_series(&args[0], &args[1], args, 2, cell) {
            Ok(series) => CalcResult::Number(detect_season(&series.values) as f64),
            Err(e) => e,
        }
    }

    /// `FORECAST.ETS.STAT(values, timeline, statistic, [seasonality], [data_completion], …)`
    pub(crate) fn fn_forecast_ets_stat(
        &mut self,
        args: &[Node],
        cell: CellReferenceIndex,
    ) -> CalcResult {
        if !(3..=6).contains(&args.len()) {
            return CalcResult::new_args_number_error(cell);
        }
        let statistic = match self.whole(args, 2, 0, cell) {
            Ok(n) => n,
            Err(e) => return e,
        };
        if !(1..=8).contains(&statistic) {
            return fail(Error::NUM, cell, "The statistic is a number from 1 to 8");
        }
        let series = match self.ets_series(&args[0], &args[1], args, 4, cell) {
            Ok(s) => s,
            Err(e) => return e,
        };
        let fit = match self.ets_fit(&series, args, 3, cell) {
            Ok(f) => f,
            Err(e) => return e,
        };
        let y = &series.values;
        let n = y.len() as f64;
        let mean_error = fit.residuals.iter().map(|r| r.abs()).sum::<f64>() / n;
        CalcResult::Number(match statistic {
            1 => fit.weights.alpha,
            2 => fit.weights.beta,
            3 => {
                if fit.season > 1 {
                    fit.weights.gamma
                } else {
                    0.0
                }
            }
            4 => {
                // Against the forecast that repeats the last point, or the last season
                let lag = fit.season;
                let naive = y.iter().skip(lag).zip(y).map(|(a, b)| (a - b).abs()).sum::<f64>()
                    / (y.len() - lag).max(1) as f64;
                if naive > 0.0 {
                    mean_error / naive
                } else {
                    0.0
                }
            }
            5 => {
                y.iter()
                    .zip(&fit.residuals)
                    .map(|(y, r)| {
                        let size = (y.abs() + (y - r).abs()) / 2.0;
                        if size > 0.0 { r.abs() / size } else { 0.0 }
                    })
                    .sum::<f64>()
                    / n
            }
            6 => mean_error,
            7 => (fit.residuals.iter().map(|r| r * r).sum::<f64>() / n).sqrt(),
            _ => series.given_step,
        })
    }
}
