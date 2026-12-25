//! For models that are not linear: an augmented Lagrangian for the constraints, with steps by
//! estimated slopes (BFGS) kept inside the bounds, then steps along one variable at a time,
//! which also get over corners. It finds a best point near where it starts; nothing proves that
//! there is no better one elsewhere.

/// What the model gives at a point: the cost to make least, and how far each constraint is off.
/// An inequality is met at 0 and below; an equality at 0.
#[derive(Debug, Clone)]
pub(super) struct Seen {
    pub cost: f64,
    pub off: Vec<f64>,
}

pub(super) struct Bounds<'a> {
    pub lower: &'a [f64],
    pub upper: &'a [f64],
    pub equal: &'a [bool],
}

impl Bounds<'_> {
    fn hold(&self, i: usize, x: f64) -> f64 {
        x.max(self.lower[i]).min(self.upper[i])
    }
    fn hold_all(&self, x: &[f64]) -> Vec<f64> {
        x.iter().enumerate().map(|(i, v)| self.hold(i, *v)).collect()
    }
    /// The largest miss of a constraint.
    pub(super) fn miss(&self, off: &[f64]) -> f64 {
        off.iter().zip(self.equal).map(|(g, eq)| if *eq { g.abs() } else { g.max(0.0) }).fold(0.0, f64::max)
    }
}

/// Constraints this near count as met.
pub(super) const NEAR: f64 = 1e-6;

/// The best point found from `start`. `f` is `None` where the formulas give no number;
/// `go_on` is false once time is up.
pub(super) fn minimize(start: &[f64], b: &Bounds, f: &mut dyn FnMut(&[f64]) -> Option<Seen>, go_on: &dyn Fn() -> bool) -> Option<(Vec<f64>, Seen)> {
    let mut x = b.hold_all(start);
    let first = f(&x)?;
    let size = first.cost.abs().max(1.0);
    let mut weights = vec![0.0; b.equal.len()];
    let mut force = 10.0;
    let mut best = (x.clone(), first.clone());
    let better = |a: &Seen, than: &Seen| {
        let (ma, mb) = (b.miss(&a.off), b.miss(&than.off));
        if ma <= NEAR && mb <= NEAR { a.cost < than.cost } else { ma < mb }
    };
    let mut last_miss = f64::INFINITY;
    for _ in 0..if b.equal.is_empty() { 1 } else { 25 } {
        let merit = |s: &Seen| -> f64 {
            s.cost / size
                + s.off.iter().zip(b.equal).zip(&weights).map(|((g, eq), w)| if *eq { w * g + force / 2.0 * g * g } else { ((w + force * g).max(0.0).powi(2) - w * w) / (2.0 * force) }).sum::<f64>()
        };
        let mut keep = |x: &[f64], s: &Seen| if better(s, &best.1) { best = (x.to_vec(), s.clone()); };
        slopes(&mut x, b, &merit, f, &mut keep, go_on);
        one_by_one(&mut x, b, &merit, f, &mut keep, go_on);
        let Some(s) = f(&x) else { break };
        let miss = b.miss(&s.off);
        for ((g, eq), w) in s.off.iter().zip(b.equal).zip(&mut weights) {
            *w = if *eq { *w + force * g } else { (*w + force * g).max(0.0) };
        }
        if miss <= NEAR / 10.0 && last_miss <= NEAR * 10.0 || !go_on() {
            break;
        }
        if miss > last_miss / 4.0 {
            force = (force * 5.0).min(1e8);
        }
        last_miss = miss;
    }
    Some(best)
}

type Model<'a> = dyn FnMut(&[f64]) -> Option<Seen> + 'a;
type Keep<'a> = dyn FnMut(&[f64], &Seen) + 'a;

fn slopes(x: &mut Vec<f64>, b: &Bounds, merit: &dyn Fn(&Seen) -> f64, f: &mut Model, keep: &mut Keep, go_on: &dyn Fn() -> bool) {
    let n = x.len();
    let Some(mut here) = f(x).map(|s| merit(&s)) else { return };
    let slope = |x: &[f64], here: f64, f: &mut Model| -> Option<Vec<f64>> {
        let mut out = Vec::with_capacity(n);
        let mut y = x.to_vec();
        for i in 0..n {
            let h = 1e-5 * x[i].abs().max(1.0);
            let mut at = |v: f64, f: &mut Model| { y[i] = b.hold(i, v); let s = f(&y).map(|s| (y[i], merit(&s))); y[i] = x[i]; s };
            let up = at(x[i] + h, f);
            let down = at(x[i] - h, f);
            out.push(match (up, down) {
                (Some((xu, fu)), Some((xd, fd))) if xu > xd => (fu - fd) / (xu - xd),
                (Some((xu, fu)), None) if xu > x[i] => (fu - here) / (xu - x[i]),
                (None, Some((xd, fd))) if xd < x[i] => (here - fd) / (x[i] - xd),
                (Some(_), Some(_)) => 0.0,
                _ => return None,
            });
        }
        out.iter().all(|g| g.is_finite()).then_some(out)
    };
    let one = |n: usize| -> Vec<Vec<f64>> { (0..n).map(|i| (0..n).map(|j| if i == j { 1.0 } else { 0.0 }).collect()).collect() };
    let mut h = one(n);
    let Some(mut g) = slope(x, here, f) else { return };
    for round in 0..200 {
        if !go_on() {
            return;
        }
        // Variables at a bound that want to go past it stay.
        let stuck: Vec<bool> = (0..n).map(|i| (x[i] <= b.lower[i] && g[i] > 0.0) || (x[i] >= b.upper[i] && g[i] < 0.0)).collect();
        let mut d: Vec<f64> = (0..n).map(|i| if stuck[i] { 0.0 } else { -(0..n).filter(|j| !stuck[*j]).map(|j| h[i][j] * g[j]).sum::<f64>() }).collect();
        let down: f64 = d.iter().zip(&g).map(|(a, b)| a * b).sum();
        if down >= 0.0 {
            h = one(n);
            d = (0..n).map(|i| if stuck[i] { 0.0 } else { -g[i] }).collect();
        }
        let steep: f64 = d.iter().zip(&g).map(|(a, b)| a * b).sum();
        if steep > -1e-16 {
            return;
        }
        // The first step has no measure of its own.
        let mut t = if round == 0 { (1.0 / d.iter().fold(0.0f64, |m, v| m.max(v.abs()))).min(1.0) * x.iter().fold(1.0f64, |m, v| m.max(v.abs())) } else { 1.0 };
        let mut next = None;
        for _ in 0..40 {
            let y: Vec<f64> = (0..n).map(|i| b.hold(i, x[i] + t * d[i])).collect();
            if let Some(s) = f(&y) {
                keep(&y, &s);
                let v = merit(&s);
                if v <= here + 1e-4 * t * steep {
                    next = Some((y, v));
                    break;
                }
            }
            t /= 2.0;
        }
        let Some((y, v)) = next else { return };
        let Some(gy) = slope(&y, v, f) else { *x = y; return };
        let s: Vec<f64> = y.iter().zip(x.iter()).map(|(a, b)| a - b).collect();
        let q: Vec<f64> = gy.iter().zip(&g).map(|(a, b)| a - b).collect();
        let sq: f64 = s.iter().zip(&q).map(|(a, b)| a * b).sum();
        if sq > 1e-14 {
            let hq: Vec<f64> = h.iter().map(|r| r.iter().zip(&q).map(|(a, b)| a * b).sum()).collect();
            let qhq: f64 = q.iter().zip(&hq).map(|(a, b)| a * b).sum();
            for i in 0..n {
                for j in 0..n {
                    h[i][j] += (1.0 + qhq / sq) * s[i] * s[j] / sq - (hq[i] * s[j] + s[i] * hq[j]) / sq;
                }
            }
        }
        let gained = here - v;
        (*x, here, g) = (y, v, gy);
        if gained.abs() <= 1e-14 * here.abs().max(1.0) {
            return;
        }
    }
}

fn one_by_one(x: &mut [f64], b: &Bounds, merit: &dyn Fn(&Seen) -> f64, f: &mut Model, keep: &mut Keep, go_on: &dyn Fn() -> bool) {
    let Some(mut here) = f(x).map(|s| merit(&s)) else { return };
    let mut step: Vec<f64> = x.iter().map(|v| (v.abs() * 0.1).max(0.1)).collect();
    for _ in 0..120 {
        let mut moved = false;
        for i in 0..x.len() {
            if !go_on() {
                return;
            }
            let was = x[i];
            let mut found = false;
            for to in [was + step[i], was - step[i]] {
                x[i] = b.hold(i, to);
                if x[i] == was {
                    continue;
                }
                if let Some(s) = f(x) {
                    let v = merit(&s);
                    if v < here - 1e-13 * here.abs().max(1.0) {
                        keep(x, &s);
                        here = v;
                        found = true;
                        break;
                    }
                }
            }
            if found { moved = true; step[i] *= 1.6; } else { x[i] = was; step[i] *= 0.4; }
        }
        if !moved && step.iter().zip(x.iter()).all(|(s, v)| *s < 1e-8 * v.abs().max(1.0)) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(start: &[f64], lower: &[f64], upper: &[f64], equal: &[bool], f: impl Fn(&[f64]) -> (f64, Vec<f64>)) -> (Vec<f64>, Seen) {
        minimize(start, &Bounds { lower, upper, equal }, &mut |x| { let (cost, off) = f(x); cost.is_finite().then_some(Seen { cost, off }) }, &|| true).unwrap()
    }

    const FAR: f64 = f64::INFINITY;

    #[test]
    fn it_finds_the_bottom_of_a_curved_valley() {
        let (x, _) = run(&[-1.2, 1.0], &[-FAR; 2], &[FAR; 2], &[], |x| (100.0 * (x[1] - x[0] * x[0]).powi(2) + (1.0 - x[0]).powi(2), vec![]));
        assert!((x[0] - 1.0).abs() < 1e-3 && (x[1] - 1.0).abs() < 1e-3, "{x:?}");
    }

    #[test]
    fn it_keeps_constraints_and_bounds() {
        // The largest box from 12 units of paper without a lid: 2 by 2 by 1.
        let (x, s) = run(&[1.0, 1.0, 1.0], &[0.0; 3], &[FAR; 3], &[true], |x| (-x[0] * x[1] * x[2], vec![(x[0] * x[1] + 2.0 * x[0] * x[2] + 2.0 * x[1] * x[2] - 12.0) / 12.0]));
        assert!((s.cost + 4.0).abs() < 1e-4, "{x:?} {s:?}");
        // The nearest point to (3, 3) with x + y <= 4 and x <= 1.
        let (x, _) = run(&[0.0, 0.0], &[-FAR; 2], &[1.0, FAR], &[false], |x| ((x[0] - 3.0).powi(2) + (x[1] - 3.0).powi(2), vec![x[0] + x[1] - 4.0]));
        assert!((x[0] - 1.0).abs() < 1e-4 && (x[1] - 3.0).abs() < 1e-3, "{x:?}");
    }

    #[test]
    fn corners_do_not_stop_it() {
        let (x, _) = run(&[9.0, -4.0], &[-FAR; 2], &[FAR; 2], &[], |x| ((x[0] - 2.0).abs() + (x[1] - 5.0).abs(), vec![]));
        assert!((x[0] - 2.0).abs() < 1e-5 && (x[1] - 5.0).abs() < 1e-5, "{x:?}");
    }
}
