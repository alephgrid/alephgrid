//! The simplex method for linear models, in two phases on a dense table, with Bland's rule,
//! which always ends.

const EPS: f64 = 1e-9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Le,
    Eq,
    Ge,
}

/// `coefficients · x (<=, =, >=) right`
#[derive(Debug, Clone)]
pub(super) struct Row {
    pub coefficients: Vec<f64>,
    pub kind: Kind,
    pub right: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Answer {
    Best(Vec<f64>),
    Infeasible,
    Unbounded,
    /// Stopped before the end.
    Unfinished,
}

/// How a variable is written with ones that are at least 0.
#[derive(Clone, Copy)]
enum Shape {
    /// `low + y`
    Above(f64),
    /// `high - y`
    Below(f64),
    /// `y - z`, with `z` the next column
    Free,
}

/// The `x` between `lower` and `upper` that makes `cost · x` least under `rows`.
pub(super) fn minimize(cost: &[f64], rows: &[Row], lower: &[f64], upper: &[f64], mut go_on: impl FnMut() -> bool) -> Answer {
    let n = cost.len();
    if (0..n).any(|i| lower[i] > upper[i] + EPS) {
        return Answer::Infeasible;
    }
    let shapes: Vec<Shape> = (0..n).map(|i| if lower[i].is_finite() { Shape::Above(lower[i]) } else if upper[i].is_finite() { Shape::Below(upper[i]) } else { Shape::Free }).collect();
    let mut first = Vec::with_capacity(n);
    let mut width = 0;
    for s in &shapes {
        first.push(width);
        width += if matches!(s, Shape::Free) { 2 } else { 1 };
    }
    // A row over the y, with the constant parts on the right.
    let over = |coefficients: &[f64], right: f64| {
        let mut line = vec![0.0; width];
        let mut right = right;
        for (i, &a) in coefficients.iter().enumerate() {
            match shapes[i] {
                Shape::Above(low) => { line[first[i]] = a; right -= a * low; }
                Shape::Below(high) => { line[first[i]] = -a; right -= a * high; }
                Shape::Free => { line[first[i]] = a; line[first[i] + 1] = -a; }
            }
        }
        (line, right)
    };
    let mut lines: Vec<(Vec<f64>, Kind, f64)> = Vec::with_capacity(rows.len() + n);
    for r in rows {
        let (line, right) = over(&r.coefficients, r.right);
        // Rows of one size keep the pivots of one size.
        let size = line.iter().fold(0.0f64, |m, a| m.max(a.abs()));
        if size <= EPS {
            let holds = match r.kind { Kind::Le => right >= -1e-7, Kind::Ge => right <= 1e-7, Kind::Eq => right.abs() <= 1e-7 };
            if !holds { return Answer::Infeasible; }
            continue;
        }
        lines.push((line.iter().map(|a| a / size).collect(), r.kind, right / size));
    }
    for i in 0..n {
        if lower[i].is_finite() && upper[i].is_finite() {
            let mut line = vec![0.0; width];
            line[first[i]] = 1.0;
            lines.push((line, Kind::Le, upper[i] - lower[i]));
        }
    }
    for (line, kind, right) in &mut lines {
        if *right < 0.0 {
            line.iter_mut().for_each(|a| *a = -*a);
            *right = -*right;
            *kind = match kind { Kind::Le => Kind::Ge, Kind::Ge => Kind::Le, Kind::Eq => Kind::Eq };
        }
    }
    let m = lines.len();
    let slacks = lines.iter().filter(|l| l.1 != Kind::Eq).count();
    let helpers = lines.iter().filter(|l| l.1 != Kind::Le).count();
    let total = width + slacks + helpers;
    let mut table = vec![vec![0.0; total + 1]; m];
    let mut basis = vec![0; m];
    let (mut slack, mut helper) = (width, width + slacks);
    for (i, (line, kind, right)) in lines.iter().enumerate() {
        table[i][..width].copy_from_slice(line);
        table[i][total] = *right;
        if *kind != Kind::Eq {
            table[i][slack] = if *kind == Kind::Le { 1.0 } else { -1.0 };
            basis[i] = slack;
            slack += 1;
        }
        if *kind != Kind::Le {
            table[i][helper] = 1.0;
            basis[i] = helper;
            helper += 1;
        }
    }
    let real = width + slacks;
    if helpers > 0 {
        let mut costs = vec![0.0; total];
        costs[real..].fill(1.0);
        match pivot(&mut table, &mut basis, &costs, total, &mut go_on) {
            Some(true) => {}
            // The sum of the helpers is never below 0.
            Some(false) => return Answer::Infeasible,
            None => return Answer::Unfinished,
        }
        let left: f64 = (0..m).filter(|i| basis[*i] >= real).map(|i| table[i][total]).sum();
        if left > 1e-7 {
            return Answer::Infeasible;
        }
        // Helpers that stay at 0 leave for any other column; a row without one says nothing.
        for i in 0..m {
            if basis[i] >= real {
                if let Some(c) = (0..real).find(|c| table[i][*c].abs() > 1e-7) {
                    turn(&mut table, &mut basis, i, c);
                }
            }
        }
    }
    let mut costs = vec![0.0; total];
    for (i, &c) in cost.iter().enumerate() {
        match shapes[i] {
            Shape::Above(_) => costs[first[i]] = c,
            Shape::Below(_) => costs[first[i]] = -c,
            Shape::Free => { costs[first[i]] = c; costs[first[i] + 1] = -c; }
        }
    }
    match pivot(&mut table, &mut basis, &costs, real, &mut go_on) {
        Some(true) => {}
        Some(false) => return Answer::Unbounded,
        None => return Answer::Unfinished,
    }
    let mut y = vec![0.0; total];
    for (i, b) in basis.iter().enumerate() {
        y[*b] = table[i][total];
    }
    Answer::Best((0..n).map(|i| match shapes[i] {
        Shape::Above(low) => low + y[first[i]],
        Shape::Below(high) => high - y[first[i]],
        Shape::Free => y[first[i]] - y[first[i] + 1],
    }).collect())
}

/// Turn the table until no column makes the cost less. `Some(false)`: it falls without end;
/// `None`: stopped.
fn pivot(table: &mut [Vec<f64>], basis: &mut [usize], costs: &[f64], columns: usize, go_on: &mut impl FnMut() -> bool) -> Option<bool> {
    let end = costs.len();
    let mut turns = 0usize;
    // What one more of each column adds to the cost, kept up to date as a row of the table.
    let mut price: Vec<f64> = costs.to_vec();
    for (i, b) in basis.iter().enumerate() {
        let c = costs[*b];
        if c != 0.0 {
            (0..end).for_each(|k| price[k] -= c * table[i][k]);
        }
    }
    loop {
        turns += 1;
        if turns.is_multiple_of(16) && !go_on() || turns > 50_000 {
            return None;
        }
        // The steepest column at first; the first one later on, which cannot go in circles.
        let falling = (0..columns).filter(|c| price[*c] < -EPS);
        let enter = if turns < 2_000 { falling.min_by(|a, b| price[*a].total_cmp(&price[*b])) } else { falling.min() };
        let Some(enter) = enter else { return Some(true) };
        let mut leave: Option<(usize, f64)> = None;
        for (i, row) in table.iter().enumerate() {
            if row[enter] > EPS {
                let ratio = row[end] / row[enter];
                if leave.is_none_or(|(l, r)| ratio < r - EPS || (ratio < r + EPS && basis[i] < basis[l])) {
                    leave = Some((i, ratio));
                }
            }
        }
        let Some((leave, _)) = leave else { return Some(false) };
        turn(table, basis, leave, enter);
        let by = price[enter];
        (0..end).for_each(|k| price[k] -= by * table[leave][k]);
    }
}

fn turn(table: &mut [Vec<f64>], basis: &mut [usize], row: usize, column: usize) {
    let by = table[row][column];
    table[row].iter_mut().for_each(|a| *a /= by);
    let line = table[row].clone();
    for (i, other) in table.iter_mut().enumerate() {
        let k = other[column];
        if i != row && k != 0.0 {
            other.iter_mut().zip(&line).for_each(|(a, b)| *a -= k * b);
        }
    }
    basis[row] = column;
}

#[cfg(test)]
mod tests {
    use super::*;

    const FREE: f64 = f64::INFINITY;

    fn row(coefficients: &[f64], kind: Kind, right: f64) -> Row {
        Row { coefficients: coefficients.to_vec(), kind, right }
    }

    fn best(cost: &[f64], rows: &[Row], lower: &[f64], upper: &[f64]) -> Vec<f64> {
        match minimize(cost, rows, lower, upper, || true) { Answer::Best(x) => x, other => panic!("{other:?}") }
    }

    #[test]
    fn it_solves_known_models() {
        // Most of 3x + 5y with x <= 4, 2y <= 12, 3x + 2y <= 18: x = 2, y = 6.
        let rows = [row(&[1.0, 0.0], Kind::Le, 4.0), row(&[0.0, 2.0], Kind::Le, 12.0), row(&[3.0, 2.0], Kind::Le, 18.0)];
        let x = best(&[-3.0, -5.0], &rows, &[0.0, 0.0], &[FREE, FREE]);
        assert!((x[0] - 2.0).abs() < 1e-9 && (x[1] - 6.0).abs() < 1e-9, "{x:?}");
        // Bounds in place of rows, a sum that must hold, and variables below zero.
        let x = best(&[2.0, 1.0, 0.0], &[row(&[1.0, 1.0, 1.0], Kind::Eq, 10.0)], &[-3.0, -FREE, 0.0], &[FREE, 5.0, 8.0]);
        assert!((x[0] + 3.0).abs() < 1e-7 && (x[1] - 5.0).abs() < 1e-7 && (x[2] - 8.0).abs() < 1e-7, "{x:?}");
    }

    #[test]
    fn it_says_when_there_is_no_answer() {
        let rows = [row(&[1.0], Kind::Ge, 5.0), row(&[1.0], Kind::Le, 4.0)];
        assert_eq!(minimize(&[1.0], &rows, &[0.0], &[FREE], || true), Answer::Infeasible);
        assert_eq!(minimize(&[-1.0], &[], &[0.0], &[FREE], || true), Answer::Unbounded);
        assert_eq!(minimize(&[1.0], &[], &[2.0], &[1.0], || true), Answer::Infeasible);
    }

    #[test]
    fn it_ends_on_a_model_that_goes_in_circles() {
        // Beale's example.
        let rows = [
            row(&[0.25, -60.0, -0.04, 9.0], Kind::Le, 0.0),
            row(&[0.5, -90.0, -0.02, 3.0], Kind::Le, 0.0),
            row(&[0.0, 0.0, 1.0, 0.0], Kind::Le, 1.0),
        ];
        let x = best(&[-0.75, 150.0, -0.02, 6.0], &rows, &[0.0; 4], &[FREE; 4]);
        let cost = -0.75 * x[0] + 150.0 * x[1] - 0.02 * x[2] + 6.0 * x[3];
        assert!((cost + 0.05).abs() < 1e-9, "{cost}");
    }
}
