//! How a dragged fill continues a run of cells (F.04c), for ordinary cells and for the cells
//! of a Table's column.

/// One source cell of a fill.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SeriesCell<'a> {
    /// Its text, when it holds text.
    pub text: Option<&'a str>,
    /// Its number, when it holds a constant number (a date counts as its serial number).
    pub number: Option<f64>,
}

/// How a line of source cells continues.
#[derive(Debug, Clone)]
pub(crate) enum Series {
    /// The line `a + b * k`.
    Trend(f64, f64),
    /// Text that ends in a whole number: prefix, first number, digits.
    Count(String, u64, usize),
    /// Weekday, month and quarter names: list, first, step, how they are written.
    Names(&'static [&'static str], usize, usize, Case),
    /// Dates that share their day of the month: first month, day, step in months.
    Months(i64, u32, i64),
    /// Numbers written in cells of text, as many places after the point as `places`: first, step,
    /// places, whether zeros at the end stay, digits before the point at least.
    Written { first: i128, step: i128, places: usize, zeros: bool, width: usize },
    /// The source cells again, in turn.
    Repeat,
}

impl Series {
    /// The series that `texts` start in cells with the format Text; `None` when they go on as text
    /// does in other cells. One that reads as a value elsewhere repeats, and numbers of one step
    /// continue as they are written.
    pub(crate) fn of_written(texts: &[&str]) -> Option<Series> {
        if let [one] = texts {
            // A date with the day first is one too, and so is a time of more than 24 hours.
            let number = |t: &str| [false, true].iter().any(|day_first| crate::sheetrules::typed_number(t, *day_first).is_some()) || super::times::counted_in(t, "[h]:mm").is_some();
            let value = |t: &str| super::is_truth_value(t) || t.bytes().any(|b| b.is_ascii_digit()) && number(t);
            return (value(one) || one.strip_prefix('+').is_some_and(value)).then_some(Series::Repeat);
        }
        let parts: Vec<(&str, &str)> = texts.iter().map(|t| written_number(t)).collect::<Option<_>>()?;
        let places = parts.iter().map(|(_, after)| after.len()).max()?;
        let numbers: Vec<i128> = parts.iter().map(|(before, after)| format!("{before}{after:0<places$}").parse().ok()).collect::<Option<_>>()?;
        let step = numbers.get(1)? - numbers[0];
        if step == 0 || numbers.windows(2).any(|w| w[1] - w[0] != step) {
            return None;
        }
        let same = |len: fn(&(&str, &str)) -> usize| parts.iter().all(|p| len(p) == len(&parts[0]));
        let padded = places == 0 && same(|p| p.0.len()) && parts.iter().any(|p| p.0.starts_with('0'));
        Some(Series::Written { first: numbers[0], step, places, zeros: same(|p| p.1.len()), width: if padded { parts[0].0.len() } else { 1 } })
    }

    /// The series `cells` start; `dates`: their numbers are dates.
    pub(crate) fn of(cells: &[SeriesCell], dates: bool) -> Series {
        let numbers: Option<Vec<f64>> = cells.iter().map(|c| c.number).collect();
        let names: Option<Vec<(&'static [&'static str], usize, Case)>> = cells.iter().map(|c| c.text.and_then(series_name)).collect();
        match (numbers, names) {
            (Some(ys), _) if dates && ys.len() == 1 => Series::Trend(ys[0], 1.0),
            (Some(ys), _) if dates && month_step(&ys).is_some() => {
                let (y, m, d) = civil_from_serial(ys[0] as i64);
                Series::Months(y * 12 + m as i64 - 1, d, month_step(&ys).unwrap_or(1))
            }
            (_, Some(names)) if !names.is_empty() => {
                let (list, first, case) = names[0];
                let len = list.len();
                let steps: Vec<usize> = names.windows(2).map(|w| (w[1].1 + len - w[0].1) % len).collect();
                let same_list = names.iter().all(|(l, _, _)| std::ptr::eq(*l, list));
                match steps.first().copied() {
                    None => Series::Names(list, first, 1, case),
                    Some(step) if same_list && step != 0 && steps.iter().all(|s| *s == step) => Series::Names(list, first, step, case),
                    _ => Series::Repeat,
                }
            }
            (Some(ys), _) if ys.len() >= 2 => {
                // Least-squares line through (0, y0), (1, y1), …: exact for evenly spaced runs.
                let m = ys.len() as f64;
                let mean_x = (m - 1.0) / 2.0;
                let mean_y = ys.iter().sum::<f64>() / m;
                let (mut sxy, mut sxx) = (0.0, 0.0);
                for (i, y) in ys.iter().enumerate() {
                    let dx = i as f64 - mean_x;
                    sxy += dx * (y - mean_y);
                    sxx += dx * dx;
                }
                let slope = sxy / sxx;
                Series::Trend(mean_y - slope * mean_x, slope)
            }
            _ => match cells {
                [one] => match one.text.and_then(trailing_number) {
                    Some((prefix, number, width)) => Series::Count(prefix, number, width),
                    None => Series::Repeat,
                },
                _ => Series::Repeat,
            },
        }
    }

    /// The cell `k` places after the first source cell (before it when negative), and whether
    /// it is text. `None`: repeat the source cells. Dates come back as serial numbers.
    pub(crate) fn at(&self, k: i64) -> Option<(String, bool)> {
        Some(match self {
            Series::Trend(a, b) => (format_number(a + b * k as f64), false),
            Series::Count(prefix, number, width) => {
                let v = (*number as i64 + k).unsigned_abs();
                (format!("{prefix}{v:0width$}"), true)
            }
            Series::Names(list, first, step, case) => {
                let len = list.len() as i64;
                let at = (*first as i64 + *step as i64 * k).rem_euclid(len) as usize;
                (case.apply(list[at]), true)
            }
            Series::Months(first, day, step) => {
                let month = first + step * k;
                let (y, m) = (month.div_euclid(12), month.rem_euclid(12) as u32 + 1);
                (format!("{}", serial_from_civil(y, m, (*day).min(days_in_month(y, m)))), false)
            }
            Series::Written { first, step, places, zeros, width } => {
                let n = first + step * i128::from(k);
                let digits = format!("{:0least$}", n.unsigned_abs(), least = places + width);
                let (before, after) = digits.split_at(digits.len() - places);
                let after = if *zeros { after } else { after.trim_end_matches('0') };
                (format!("{}{before}{}{after}", if n < 0 { "-" } else { "" }, if after.is_empty() { "" } else { "." }), true)
            }
            Series::Repeat => return None,
        })
    }
}

/// Names that continue as a series when dragged (F.04c).
const SERIES_NAMES: [&[&str]; 5] = [
    &["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
    &["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"],
    &["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"],
    &["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"],
    &["Q1", "Q2", "Q3", "Q4"],
];

/// How a series name was written, so the names after it are written the same way.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Case { Upper, Lower, AsListed }

impl Case {
    fn apply(self, name: &str) -> String {
        match self {
            Case::Upper => name.to_uppercase(),
            Case::Lower => name.to_lowercase(),
            Case::AsListed => name.to_string(),
        }
    }
}

/// `"wed"` → (the short weekday names, 2, lower case).
fn series_name(text: &str) -> Option<(&'static [&'static str], usize, Case)> {
    SERIES_NAMES.iter().find_map(|list| {
        let at = list.iter().position(|n| n.eq_ignore_ascii_case(text))?;
        let letters = || text.chars().filter(|c| c.is_alphabetic());
        let case = if text == list[at] {
            Case::AsListed
        } else if letters().all(|c| c.is_uppercase()) {
            Case::Upper
        } else if letters().all(|c| c.is_lowercase()) {
            Case::Lower
        } else {
            Case::AsListed
        };
        Some((*list, at, case))
    })
}

/// Serial numbers of the dates the sheet engine numbers like other spreadsheets
/// (1900-03-01 to 9999-12-31).
const DATES: std::ops::RangeInclusive<i64> = 61..=2_958_465;

/// The month step of dates that share their day of the month (2024-01-31, 2024-02-29
/// do not; 2023-12-31, 2024-01-31 do) and are evenly spaced in months.
fn month_step(serials: &[f64]) -> Option<i64> {
    if serials.len() < 2 || serials.iter().any(|v| v.fract() != 0.0 || !DATES.contains(&(*v as i64))) {
        return None;
    }
    let dates: Vec<(i64, u32, u32)> = serials.iter().map(|v| civil_from_serial(*v as i64)).collect();
    if dates.iter().any(|d| d.2 != dates[0].2) {
        return None;
    }
    let months: Vec<i64> = dates.iter().map(|(y, m, _)| y * 12 + *m as i64).collect();
    let step = months[1] - months[0];
    (step != 0 && months.windows(2).all(|w| w[1] - w[0] == step)).then_some(step)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Serial 25569 is 1970-01-01; civil dates from and to days since then use the
/// proleptic Gregorian algorithms of H. Hinnant ("chrono-Compatible Low-Level Date
/// Algorithms").
const SERIAL_1970: i64 = 25_569;

pub(crate) fn civil_from_serial(serial: i64) -> (i64, u32, u32) {
    let z = serial - SERIAL_1970 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

pub(crate) fn serial_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = month as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468 + SERIAL_1970
}

/// `"Item 07"` → (`"Item "`, 7, 2): text that ends in a whole number, and its digit width.
fn trailing_number(text: &str) -> Option<(String, u64, usize)> {
    let digits = text.bytes().rev().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || digits == text.len() || digits > 15 {
        return None;
    }
    let (prefix, number) = text.split_at(text.len() - digits);
    Some((prefix.to_string(), number.parse().ok()?, digits))
}

/// `-1.50` → (`-1`, `50`): a number written with digits alone, the parts before and after the point.
/// At most 30 digits, which are counted exactly.
fn written_number(text: &str) -> Option<(&str, &str)> {
    let (before, after) = text.split_once('.').unwrap_or((text, ""));
    let digits = |t: &str| t.bytes().all(|b| b.is_ascii_digit());
    let whole = before.strip_prefix('-').unwrap_or(before);
    (!whole.is_empty() && digits(whole) && digits(after) && !text.ends_with('.') && text.len() <= 30).then_some((before, after))
}

/// A series value as typed input: whole numbers without a decimal point, others to 12
/// decimals so that 0.1 steps do not show binary noise.
fn format_number(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    let s = format!("{v:.12}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}
