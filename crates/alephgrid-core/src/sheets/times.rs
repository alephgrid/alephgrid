//! Times of day typed into a cell: `14:30` becomes a number that is shown as a time, as a typed
//! date does. The engine reads dates by itself; times are read here.

use std::borrow::Cow;

use super::series::{civil_from_serial, serial_from_civil};

use ironcalc::base::formatter::dates::{date_to_serial_number, from_excel_date};
use ironcalc::base::formatter::format;
use ironcalc::base::formatter::lexer::is_likely_date_number_format;
use ironcalc::base::formatter::parser::{ParsePart, Parser, TextToken};
use ironcalc::base::{cell::CellValue, UserModel};

/// The number a typed time makes, and the format it is shown in: `14:30`, `2:30 pm`,
/// `14:30:15`, and each of them after a date. Everything else is not a time. `day_first`: the
/// cell's date format has the day before the month, and so has the text.
pub(crate) fn typed_time(text: &str, day_first: bool) -> Option<(f64, String)> {
    let text = text.trim();
    let colon = text.find(':')?;
    // The hour begins after the last space before the first colon; a date may stand before it.
    let from = text[..colon].rfind(' ').map_or(0, |i| i + 1);
    let (date, time) = (text[..from].trim(), &text[from..]);
    let day = match date {
        "" => None,
        d => Some(d),
    };
    let lower = time.to_ascii_lowercase();
    let (clock, half) = match lower.strip_suffix("am").or(lower.strip_suffix("pm")) {
        Some(rest) => (rest.trim_end(), Some(lower.ends_with("pm"))),
        None => (lower.as_str(), None),
    };
    let parts: Vec<&str> = clock.split(':').collect();
    if !(2..=3).contains(&parts.len()) || parts.iter().any(|p| p.is_empty() || p.len() > 2 || !p.bytes().all(|b| b.is_ascii_digit())) || parts[1..].iter().any(|p| p.len() != 2) {
        return None;
    }
    let n = |i: usize| parts.get(i).map_or(0, |p| p.parse::<u32>().unwrap_or(99));
    let (mut h, m, s) = (n(0), n(1), n(2));
    if let Some(pm) = half {
        if !(1..=12).contains(&h) {
            return None;
        }
        h = h % 12 + if pm { 12 } else { 0 };
    }
    if h > 23 || m > 59 || s > 59 {
        return None;
    }
    let mut shown = match (half.is_some(), parts.len()) {
        (false, 2) => "hh:mm",
        (false, _) => "hh:mm:ss",
        (true, 2) => "h:mm AM/PM",
        (true, _) => "h:mm:ss AM/PM",
    }.to_string();
    let mut value = f64::from(h * 3600 + m * 60 + s) / 86_400.0;
    if let Some(day) = day {
        let locale = ironcalc::base::locale::get_locale("en").ok()?;
        let serial = if day_first { format::number_typed_day_first(day, locale) } else { format::number_typed(day, locale) }?;
        let points = day_first && day.matches('.').count() == 2;
        // A date, and not an amount before a time.
        if serial.fract() != 0.0 || serial < 1.0 || !(points || day.contains(['-', '/'])) || day.starts_with('-') {
            return None;
        }
        value += serial;
        shown = format!("yyyy-mm-dd {shown}");
    }
    // The engine cuts a time into hours and minutes, so 0:13, a hair under 13 minutes as a
    // number, would show as 0:12. The next number up that it reads right is taken instead.
    for _ in 0..16 {
        let hours = value.fract() * 24.0;
        let minutes = (hours - hours.floor()) * 60.0;
        let seconds = ((minutes - minutes.floor()) * 60.0).round();
        if (hours.floor(), minutes.floor(), seconds) == (f64::from(h), f64::from(m), f64::from(s)) {
            break;
        }
        value = value.next_up();
    }
    Some((value, shown))
}

/// The number that `text` makes in a cell that counts hours past 24, as `[h]:mm` does; `None` when
/// [`typed_time`] reads it, or nothing does. In every cell with a date format, the text that its
/// editor shows is the number it holds: parts of a second and, where hours are counted, seconds that
/// are not shown stay, and so does the sign. The editor of a formula shows the formula, which is no
/// time however often it is entered.
pub(crate) fn counted_time(m: &UserModel, index: u32, row: u32, column: u32, text: &str) -> Option<f64> {
    if text.starts_with('=') || !text.contains(':') {
        return None;
    }
    let (row, column) = (row as i32 + 1, column as i32 + 1);
    let code = m.get_cell_style(index, row, column).ok()?.num_fmt;
    if !is_likely_date_number_format(&code) {
        return None;
    }
    if let Ok(CellValue::Number(n)) = m.get_model().get_cell_value_by_index(index, row, column) {
        if m.get_cell_content(index, row, column).is_ok_and(|shown| shown == text) {
            return Some(n);
        }
    }
    counted_in(text, &code)
}

/// Whether a number format counts hours past 24.
fn counts_hours(code: &str) -> bool {
    let mut parser = Parser::new(code);
    parser.parse();
    matches!(parser.parts.first(), Some(ParsePart::Date(format)) if format.tokens.iter().any(|t| matches!(t, TextToken::ElapsedHour | TextToken::ElapsedHourPadded)))
}

/// [`counted_time`] for a cell of the number format `code`, whatever it holds.
pub(crate) fn counted_in(text: &str, code: &str) -> Option<f64> {
    if !text.contains(':') || !counts_hours(code) {
        return None;
    }
    let parts: Vec<&str> = text.trim().split(':').collect();
    let digits = |p: &str, most: usize| (1..=most).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit());
    if !(2..=3).contains(&parts.len()) || !digits(parts[0], 7) || parts[1..].iter().any(|p| p.len() != 2 || !digits(p, 2)) {
        return None;
    }
    let n = |i: usize| parts.get(i).map_or(Some(0), |p| p.parse::<u32>().ok());
    let (h, m, s) = (n(0)?, n(1)?, n(2)?);
    (h > 23 && m < 60 && s < 60).then(|| (f64::from(h) * 3600.0 + f64::from(m * 60 + s)) / 86_400.0)
}

/// The date, or date and time, that `text` makes in a cell of the number format `code`; `None` when
/// it makes none there.
pub(crate) fn date_in(text: &str, code: &str) -> Option<f64> {
    let day_first = format::is_day_first_date_format(code);
    if let Some((value, _)) = typed_time(text, day_first) {
        return Some(value);
    }
    if !['/', '-', '.'].iter().any(|s| text.split(*s).count() == 3) {
        return None;
    }
    let locale = ironcalc::base::locale::get_locale("en").ok()?;
    let value = if day_first { format::number_typed_day_first(text, locale) } else { format::number_typed(text, locale) }?;
    // Three parts, but a number: `-1E-5`.
    (value.fract() == 0.0 && value >= 1.0).then_some(value)
}

/// The words the database has for the day before all others and the one after them.
fn endless(text: &str) -> bool {
    ["infinity", "-infinity"].iter().any(|w| text.trim().eq_ignore_ascii_case(w))
}

/// Whether text begins with a year of four digits or more, as `2027-01-04` does, or is one of the
/// words in [`endless`]. The database reads such text.
pub(crate) fn year_first(text: &str) -> bool {
    let text = text.trim();
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    digits >= 4 && text[digits..].starts_with(['-', '/']) || endless(text)
}

/// `2027 01 04 14:30` or `2027\01\04`, which the database reads too, with hyphens in the day.
/// `None` for other text.
fn hyphens(text: &str) -> Option<String> {
    let digits = |t: &str| t.bytes().take_while(u8::is_ascii_digit).count();
    let year = digits(text);
    let between = text[year..].chars().next().filter(|c| year >= 4 && matches!(c, ' ' | '\\'))?;
    let (month, rest) = text[year + 1..].split_once(between)?;
    let day = digits(rest);
    ((1..=2).contains(&month.len()) && digits(month) == month.len() && (1..=2).contains(&day)).then(|| format!("{}-{month}-{rest}", &text[..year]))
}

/// The date in a filter on a Table's column, as text for the database: read as a date that is
/// typed there ([`table_date`]), and `None` when it is none. Text that begins with the year is
/// left to the database where the column holds days: it leaves out a time.
pub(crate) fn filter_date(text: &str, day_first: bool, time: bool) -> Option<String> {
    let hyphens = hyphens(text.trim());
    if !time && (hyphens.is_some() || year_first(text)) {
        return Some(text.to_string());
    }
    table_date(hyphens.as_deref().unwrap_or(text), day_first, time)
}

/// `14:30` of `14:30 GMT`: a time with a name of UTC that the database may not know. It knows
/// `UTC` and `Z`.
fn without_utc(time: &str) -> Option<&str> {
    let lower = time.to_ascii_lowercase();
    let name = ["etc/utc", "gmt", "ut"].into_iter().find(|name| lower.ends_with(name))?;
    let clock = time[..time.len() - name.len()].trim_end();
    (clock.contains(':') && clock.bytes().all(|b| b.is_ascii_digit() || matches!(b, b':' | b'.'))).then_some(clock)
}

/// Whether `time`, which stands after a day, is its first moment: `00:00`, `00:00:00.000Z`.
/// In another time zone it could be another day.
fn midnight(time: &str) -> bool {
    let clock = ["Z", "z", "UTC", "utc", "+00:00", "-00:00", "+00"].iter().find_map(|zone| time.strip_suffix(zone)).unwrap_or(time).trim_end();
    clock.contains(':') && clock.bytes().all(|b| matches!(b, b'0' | b':' | b'.'))
}

/// A `day` and a `time` that ends in an offset from UTC, `14:30:00.25+05:30`, as the UTC time they
/// are, with the fraction as it was written. The offset is `+hh`, `+hhmm`, `+hh:mm` or
/// `+hh:mm:ss`; `None` when it, the time or the day cannot be read.
fn in_utc(day: &str, time: &str) -> Option<String> {
    let number = |t: &str, most: usize| if (1..=most).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit()) { t.parse::<i64>().ok() } else { None };
    let (clock, zone) = time.split_at(time.rfind(['+', '-'])?);
    let parts: Vec<&str> = match &zone[1..] {
        z if z.len() == 4 && z.is_ascii() => vec![&z[..2], &z[2..]],
        z => z.split(':').collect(),
    };
    if parts.len() > 3 || parts.iter().any(|p| p.len() != 2) {
        return None;
    }
    let part = |i: usize| parts.get(i).map_or(Some(0), |p| number(p, 2));
    let (h, m, s) = (part(0)?, part(1)?, part(2)?);
    if h > 15 || m > 59 || s > 59 {
        return None;
    }
    let offset = (h * 3600 + m * 60 + s) * if zone.starts_with('-') { -1 } else { 1 };

    let (whole, fraction) = clock.trim_end().split_once('.').unwrap_or((clock.trim_end(), ""));
    let parts: Vec<&str> = whole.split(':').collect();
    if !(2..=3).contains(&parts.len()) || parts.len() == 2 && !fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (h, m, s) = (number(parts[0], 2)?, number(parts[1], 2)?, parts.get(2).map_or(Some(0), |p| number(p, 2))?);
    if h > 23 || m > 59 || s > 59 {
        return None;
    }

    let mut parts = day.split(['-', '/']);
    let (year, month, date) = (number(parts.next()?, 6)?, number(parts.next()?, 2)? as u32, number(parts.next()?, 2)? as u32);
    let serial = serial_from_civil(year, month, date);
    if parts.next().is_some() || civil_from_serial(serial) != (year, month, date) {
        return None;
    }
    let seconds = h * 3600 + m * 60 + s - offset;
    let (year, month, date) = civil_from_serial(serial + seconds.div_euclid(86_400));
    if year < 1 {
        return None;
    }
    let s = seconds.rem_euclid(86_400);
    let point = if fraction.is_empty() { "" } else { "." };
    Some(format!("{year:04}-{month:02}-{date:02} {:02}:{:02}:{:02}{point}{fraction}", s / 3600, s / 60 % 60, s % 60))
}

/// A date typed into a Table's column, as the database reads it: `2027-04-01`, or
/// `2027-04-01 14:30:00` where the column holds times too (`time`). It is read as in a cell of a
/// sheet. `None` when it is no date there, or has a time that the column cannot hold. A time with
/// an offset from UTC is its UTC time.
pub(crate) fn table_date(text: &str, day_first: bool, time: bool) -> Option<String> {
    if endless(text) {
        return Some(text.to_string());
    }
    let text = text.trim();
    let mut read = Cow::Borrowed(text);
    let year = year_first(text);
    if year {
        let (day, after) = text.split_once(|c: char| c.is_whitespace() || matches!(c, 'T' | 't')).unwrap_or((text, ""));
        let (mut text, mut after) = (Cow::Borrowed(text), after.trim());
        if let Some(clock) = without_utc(after) {
            (text, after) = (Cow::Owned(format!("{day} {clock}")), clock);
        }
        let lower = after.to_ascii_lowercase();
        // The database reads a zone and `(BC)`. It would leave out other words, such as `pm`.
        let rest = lower.replacen("(bc)", "", 1);
        let rest = rest.strip_suffix("utc").or(rest.strip_suffix('z')).unwrap_or(&rest);
        if after.is_empty() || lower == "(bc)" || time && !rest.contains(char::is_alphabetic) {
            // The database would leave out the offset. One of zero changes nothing.
            return match after.rfind(['+', '-']) {
                Some(i) if after[i..].contains(|c| matches!(c, '1'..='9')) => in_utc(day, after),
                _ => Some(text.to_string()),
            };
        }
        // The database would leave out what stands after a day: `2027-01-04 14:30`.
        if !time && midnight(after) {
            return Some(day.to_string());
        }
        read = Cow::Owned(format!("{day} {after}"));
    }
    let value = date_in(&read, if day_first && !year { "d/m/yyyy" } else { "general" }).filter(|n| *n >= 1.0)?;
    let seconds = (value * 86_400.0).round() as i64;
    let day = from_excel_date(seconds.div_euclid(86_400)).ok()?.format("%Y-%m-%d").to_string();
    // `0027` is that year, and not 2027.
    if year && day.get(..4) != text.get(..4) {
        return None;
    }
    match seconds.rem_euclid(86_400) {
        0 => Some(day),
        s if time => Some(format!("{day} {:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)),
        _ => None,
    }
}

/// The parts of a date or time that a cell shows, as its format has them.
#[derive(Default, PartialEq)]
struct Shown {
    /// With two digits only: true.
    year: Option<(u32, bool)>,
    month: Option<u32>,
    day: Option<u32>,
    hour: Option<u32>,
    minute: Option<u32>,
    second: Option<u32>,
    pm: Option<bool>,
    /// `[h]`, `[m]` or `[s]`: how many, and the seconds of one.
    elapsed: Option<(u32, u32)>,
}

impl Shown {
    /// The parts in `text`, which has the shape of the date format `code`; `None` when it has not.
    /// With `any_case`, `jan` is `Jan`.
    fn read(text: &str, code: &str, any_case: bool) -> Option<Shown> {
        let fold = |t: &str| if any_case { t.to_lowercase() } else { t.to_string() };
        let mut parser = Parser::new(code);
        parser.parse();
        let Some(ParsePart::Date(format)) = parser.parts.first() else { return None };
        let names = &ironcalc::base::locale::get_locale("en").ok()?.dates;
        let mut out = Shown::default();
        let text = fold(text);
        let mut rest = text.as_str();
        let name = |rest: &mut &str, names: &[String]| name(rest, &names.iter().map(|n| fold(n)).collect::<Vec<_>>());
        for token in &format.tokens {
            let mut number = |least: usize, most: usize| -> Option<u32> {
                let digits = rest.bytes().take(most).take_while(u8::is_ascii_digit).count();
                let (n, after) = rest.split_at(digits);
                rest = after;
                if digits < least { None } else { n.parse().ok() }
            };
            match token {
                TextToken::Day => out.day = Some(number(1, 2)?),
                TextToken::DayPadded => out.day = Some(number(2, 2)?),
                TextToken::Month => out.month = Some(number(1, 2)?),
                TextToken::MonthPadded => out.month = Some(number(2, 2)?),
                TextToken::YearShort => out.year = Some((number(2, 2)?, true)),
                TextToken::Year => out.year = Some((number(4, 4)?, false)),
                TextToken::Hour => out.hour = Some(number(1, 2)?),
                TextToken::HourPadded => out.hour = Some(number(2, 2)?),
                TextToken::Minute => out.minute = Some(number(1, 2)?),
                TextToken::MinutePadded => out.minute = Some(number(2, 2)?),
                TextToken::Second => out.second = Some(number(1, 2)?),
                TextToken::SecondPadded => out.second = Some(number(2, 2)?),
                TextToken::ElapsedHour | TextToken::ElapsedHourPadded => out.elapsed = Some((number(1, 9)?, 3600)),
                TextToken::ElapsedMinute | TextToken::ElapsedMinutePadded => out.elapsed = Some((number(1, 9)?, 60)),
                TextToken::ElapsedSecond | TextToken::ElapsedSecondPadded => out.elapsed = Some((number(1, 9)?, 1)),
                TextToken::MonthName => out.month = Some(name(&mut rest, &names.months)?),
                TextToken::MonthNameShort => out.month = Some(name(&mut rest, &names.months_short)?),
                // These do not tell which day or month it is; the result is compared as a whole.
                TextToken::MonthLetter => { name(&mut rest, &names.months_letter)?; }
                TextToken::DayName => { name(&mut rest, &names.day_names)?; }
                TextToken::DayNameShort => { name(&mut rest, &names.day_names_short)?; }
                TextToken::AMPM => {
                    let half = rest.get(..2)?;
                    out.pm = Some(half.eq_ignore_ascii_case("pm"));
                    rest = &rest[2..];
                }
                TextToken::Literal(c) => rest = rest.strip_prefix(fold(&c.to_string()).as_str())?,
                TextToken::Text(t) => rest = rest.strip_prefix(fold(t).as_str())?,
                TextToken::Ghost(_) | TextToken::Spacer(_) => rest = rest.strip_prefix(' ')?,
                TextToken::Digit(_) | TextToken::Period => {}
                _ => return None,
            }
        }
        rest.is_empty().then_some(out)
    }
}

/// Takes the name that `rest` begins with, and gives its place in the list, from 1.
fn name(rest: &mut &str, names: &[String]) -> Option<u32> {
    let (i, found) = names.iter().enumerate().filter(|(_, n)| rest.starts_with(n.as_str())).max_by_key(|(_, n)| n.len())?;
    *rest = &rest[found.len()..];
    u32::try_from(i + 1).ok()
}

/// The date or time that a cell of the format `code` shows as exactly `after`, when it holds `old`
/// and shows `before`, and how it shows it; `None` when there is none. With `any_case` the two may
/// differ in case. What the format does not show stays as it is in `old`: the day, month or year,
/// the time, the seconds. A year of two digits is the nearest one to the old year.
pub(crate) fn replaced(old: f64, before: &str, after: &str, code: &str, any_case: bool) -> Option<(f64, String)> {
    if old < 0.0 {
        return None;
    }
    let locale = ironcalc::base::locale::get_locale("en").ok()?;
    let (was, new) = (Shown::read(before, code, any_case)?, Shown::read(after, code, any_case)?);
    // To a millisecond, as times are shown.
    let whole = |days: f64| (days * 86_400_000.0).round() / 1000.0;
    let value = if new.elapsed != was.elapsed || new.elapsed.is_some() && (new.minute, new.second) != (was.minute, was.second) {
        let (count, unit) = new.elapsed?;
        let left = whole(old) % f64::from(unit);
        let (minute, second) = ((left / 60.0).floor(), left % 60.0);
        if new.minute.is_some_and(|m| m > 59) || new.second.is_some_and(|s| s > 59) {
            return None;
        }
        (f64::from(count) * f64::from(unit) + new.minute.map_or(minute, f64::from) * 60.0 + new.second.map_or(second, f64::from)) / 86_400.0
    } else {
        let day = if (new.year, new.month, new.day) == (was.year, was.month, was.day) {
            old.floor()
        } else {
            let text = from_excel_date(old.floor() as i64).ok()?.format("%Y-%m-%d").to_string();
            let mut held = text.split('-').map(|p| p.parse::<u32>().ok());
            let (year, month, day) = (held.next()??, held.next()??, held.next()??);
            let year = match new.year {
                // `99` to `00` is 2000 from 1999, and 2100 from 2099. Of two as near, the later.
                Some((y, true)) => {
                    let same = year / 100 * 100 + y;
                    [same + 100, same, same.saturating_sub(100)].into_iter().min_by_key(|c| c.abs_diff(year))?
                }
                Some((y, false)) => y,
                None => year,
            };
            f64::from(date_to_serial_number(new.day.unwrap_or(day), new.month.unwrap_or(month), i32::try_from(year).ok()?).ok()?)
        };
        let time = if (new.hour, new.minute, new.second, new.pm) == (was.hour, was.minute, was.second, was.pm) {
            old.fract()
        } else {
            let held = whole(old.fract());
            let (hour, minute, second) = ((held / 3600.0).floor(), (held % 3600.0 / 60.0).floor(), held % 60.0);
            let hour = match (new.hour, new.pm) {
                (Some(h), Some(pm)) if (1..=12).contains(&h) => f64::from(h % 12 + if pm { 12 } else { 0 }),
                (Some(_), Some(_)) => return None,
                (Some(h), None) => f64::from(h),
                (None, Some(pm)) => hour % 12.0 + if pm { 12.0 } else { 0.0 },
                (None, None) => hour,
            };
            let (minute, second) = (new.minute.map_or(minute, f64::from), new.second.map_or(second, f64::from));
            if hour > 23.0 || minute > 59.0 || second >= 60.0 {
                return None;
            }
            (hour * 3600.0 + minute * 60.0 + second) / 86_400.0
        };
        day + time
    };
    let shown = format::format_number(value, code, locale).text;
    let same = shown == after || any_case && shown.to_lowercase() == after.to_lowercase();
    same.then_some((value, shown))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheets::Sheets;
    use crate::SheetInput;

    #[test]
    fn times_are_told_from_other_texts() {
        let at = |t: &str| typed_time(t, false).map(|(v, f)| ((v * 86_400.0).round() as i64, f));
        assert_eq!(at("14:30"), Some((52_200, "hh:mm".into())));
        assert_eq!(at(" 9:05:07 "), Some((32_707, "hh:mm:ss".into())));
        assert_eq!(at("2:30 PM"), Some((52_200, "h:mm AM/PM".into())));
        assert_eq!(at("12:00am"), Some((0, "h:mm AM/PM".into())));
        assert_eq!(at("2026-12-24 14:30").map(|x| x.1), Some("yyyy-mm-dd hh:mm".into()));
        for text in ["24:00", "14:60", "13:00 pm", "1:2", "3:1 mix", "a 14:30", "7 14:30", "'14:30", "14:30h", "A1:B2", "=A1:B2", "12:30:15:10", "http://x", ":30", "14:"] {
            assert_eq!(at(text), None, "{text}");
        }
    }

    #[test]
    fn a_time_with_an_offset_is_its_utc_time() {
        let at = |t: &str| table_date(t, false, true);
        for (text, want) in [
            ("2027-01-04T14:30:00.250+05:30", "2027-01-04 09:00:00.250"),
            ("2027/1/4 14:30+0530", "2027-01-04 09:00:00"),
            ("2027-01-04 14:30:00 -05", "2027-01-04 19:30:00"),
            ("2027-12-31T23:00:00-05:00", "2028-01-01 04:00:00"),
            ("2028-03-01T00:15:00+00:30", "2028-02-29 23:45:00"),
            ("1900-01-01 00:00:00+05:53:28", "1899-12-31 18:06:32"),
            // An offset of zero stays as it was written.
            ("2027-01-04T14:30:00+00:00", "2027-01-04T14:30:00+00:00"),
            ("2027-01-04T14:30:00Z", "2027-01-04T14:30:00Z"),
            // Any space may stand before the time.
            ("2027-01-04\t14:30:00+05:30", "2027-01-04 09:00:00"),
            ("2027-01-04\n14:30:00+05:30", "2027-01-04 09:00:00"),
            ("2027-01-04 \t 14:30:00+05:30", "2027-01-04 09:00:00"),
            // Other names of UTC.
            ("2027-01-04 14:30:00 GMT", "2027-01-04 14:30:00"),
            ("2027-01-04T14:30:00.25gmt", "2027-01-04 14:30:00.25"),
            ("2027-01-04 14:30 ut", "2027-01-04 14:30"),
            ("2027-01-04 14:30:00 Etc/UTC", "2027-01-04 14:30:00"),
        ] {
            assert_eq!(at(text).as_deref(), Some(want), "{text}");
        }
        for text in [
            "2027-01-04T14:30:00+5", "2027-01-04T14:30:00+99:00", "2027-01-04T14:30:00+05:60", "2027-01-04T14:30:00+05:30Z", "2027-01-04T14:30:00+05:30 UTC",
            "2027-01-04 +05:30", "2027-01-04 14:30.5+05:30", "2027-01-04 25:00+05:30", "2027-02-30T14:30:00+05:30", "0001-01-01T00:00:00+05:30",
            "0044-03-15 (BC) 14:30:00+05:30", "2027-01-04T14:30:00+05:30 (BC)",
            "2027-01-04T14:30:00+05:30 GMT", "2027-01-04 14:30:00 Etc/GMT+5", "2027-01-04 14:30:00 Asia/Kolkata",
        ] {
            assert_eq!(at(text), None, "{text}");
        }
    }

    #[test]
    fn a_typed_time_is_a_number_shown_as_a_time() {
        let mut s = Sheets::from_bytes(None).unwrap();
        s.create("Sheet1").unwrap();
        let put = |s: &mut Sheets, row: u32, value: &str| s.set(0, &[SheetInput { row, column: 0, value: value.into(), base: None }]).unwrap();
        let shown = |s: &Sheets, row: i32| s.model().unwrap().get_formatted_cell_value(0, row + 1, 1).unwrap();
        let typed = |s: &Sheets, row: i32| s.model().unwrap().get_cell_content(0, row + 1, 1).unwrap();
        put(&mut s, 0, "14:30");
        put(&mut s, 1, "=A1*24=14.5");
        assert_eq!((shown(&s, 0).as_str(), shown(&s, 1).as_str(), typed(&s, 0).as_str()), ("14:30", "TRUE", "14:30"));
        // One change, and one undo.
        assert!(s.undo().unwrap());
        assert!(s.undo().unwrap());
        assert_eq!(shown(&s, 0), "");
        put(&mut s, 2, "'14:30");
        assert_eq!(typed(&s, 2), "'14:30");
        // Pasted, a time is one too, unless it is marked as text.
        let cell = |row| SheetInput { row, column: 0, value: "7:45".into(), base: None };
        s.set_values(0, &[(cell(3), false), (cell(4), true)]).unwrap();
        put(&mut s, 5, "=ISNUMBER(A4)&ISNUMBER(A5)");
        assert_eq!(shown(&s, 5), "TRUEFALSE");
        // Every minute of a day comes back as it was typed.
        let day: Vec<SheetInput> = (0..1_440).map(|i| SheetInput { row: i, column: 0, value: format!("{:02}:{:02}", i / 60, i % 60), base: None }).collect();
        s.set(0, &day).unwrap();
        let wrong: Vec<_> = day.iter().filter(|i| shown(&s, i.row as i32) != i.value || typed(&s, i.row as i32) != i.value).map(|i| (i.value.clone(), shown(&s, i.row as i32))).collect();
        assert!(wrong.is_empty(), "{wrong:?}");
        // And it is the same time as a formula makes, to far less than a second.
        let same: Vec<SheetInput> = day.iter().map(|i| SheetInput { column: 1, value: format!("=ABS(A{}-TIME({},{},0))<1E-12", i.row + 1, i.row / 60, i.row % 60), ..i.clone() }).collect();
        s.set(0, &same).unwrap();
        let other = (0..1_440).filter(|r| s.model().unwrap().get_formatted_cell_value(0, r + 1, 2).unwrap() != "TRUE").count();
        assert_eq!(other, 0);
    }

    /// A workbook with one sheet, and the number formats of cells in column A, from A1 down.
    fn formatted(formats: &[&str]) -> Sheets {
        let mut s = Sheets::from_bytes(None).unwrap();
        s.create("Sheet1").unwrap();
        for (row, f) in formats.iter().enumerate() {
            format_cell(&mut s, row as u32, 0, f);
        }
        s
    }

    fn format_cell(s: &mut Sheets, row: u32, column: u32, format: &str) {
        let cell = crate::sheets::CellArea { row, column, rows: 1, columns: 1 };
        s.set_style(0, cell, &crate::sheets::StylePatch { num_fmt: Some(format.into()), ..Default::default() }).unwrap();
    }

    fn put(s: &mut Sheets, row: u32, column: u32, value: &str) {
        s.set(0, &[SheetInput { row, column, value: value.into(), base: None }]).unwrap();
    }

    fn shown(s: &Sheets, row: u32, column: u32) -> String {
        s.model().unwrap().get_formatted_cell_value(0, row as i32 + 1, column as i32 + 1).unwrap()
    }

    fn typed(s: &Sheets, row: u32, column: u32) -> String {
        s.model().unwrap().get_cell_content(0, row as i32 + 1, column as i32 + 1).unwrap()
    }

    /// The number a cell holds; none for text.
    fn number(s: &Sheets, row: u32, column: u32) -> Option<f64> {
        match s.model().unwrap().get_model().get_cell_value_by_index(0, row as i32 + 1, column as i32 + 1).unwrap() {
            ironcalc::base::cell::CellValue::Number(n) => Some(n),
            _ => None,
        }
    }

    /// 4 January 2027 and 1 April 2027.
    const JANUARY: f64 = 46391.0;
    const APRIL: f64 = 46478.0;

    #[test]
    fn a_date_typed_into_a_day_first_cell_is_read_day_first() {
        for (format, text, number_is, shown_is) in [
            ("d/m/yy", "4/1/27", Some(JANUARY), "4/1/27"),
            ("d/m/yy", "13/1/27", Some(JANUARY + 9.0), "13/1/27"),
            ("d/m/yy", "4-1-2027", Some(JANUARY), "4/1/27"),
            ("d/m/yy", "2027-01-04", Some(JANUARY), "4/1/27"),
            ("d/m/yy", "1/13/27", None, "1/13/27"),
            ("d.m.yyyy", "04.01.2027", Some(JANUARY), "4.1.2027"),
            ("[$-809]dd/mm/yyyy", "4/1/27", Some(JANUARY), "04/01/2027"),
            ("dd/mm/yyyy hh:mm", "4/1/27 14:30", Some(JANUARY + 14.5 / 24.0), "04/01/2027 14:30"),
            ("dd.mm.yyyy hh:mm", "4.1.2027 14:30", Some(JANUARY + 14.5 / 24.0), "04.01.2027 14:30"),
            ("m/d/yy", "4/1/27", Some(APRIL), "4/1/27"),
            ("m/d/yy", "13/1/27", None, "13/1/27"),
            ("yyyy-mm-dd", "4/1/27", Some(APRIL), "2027-04-01"),
            ("general", "4/1/27", Some(APRIL), "4/1/27"),
            ("general", "04.01.2027", Some(APRIL), "04.01.2027"),
            ("general", "2027-01-04", Some(JANUARY), "2027-01-04"),
        ] {
            let mut s = formatted(&[format]);
            put(&mut s, 0, 0, text);
            let same = match (number(&s, 0, 0), number_is) { (Some(a), Some(b)) => (a - b).abs() < 1e-9, (a, b) => a == b };
            assert!(same, "{text} in {format}: {:?}", number(&s, 0, 0));
            assert_eq!(shown(&s, 0, 0), shown_is, "{text} in {format}");
        }
        let mut s = formatted(&["d/m/yy", "d/m/yy"]);
        put(&mut s, 0, 0, "4/1/27");
        put(&mut s, 1, 0, "=A1+7");
        assert_eq!((number(&s, 1, 0), shown(&s, 1, 0).as_str()), (Some(JANUARY + 7.0), "11/1/27"));
        // Formulas keep the order of the engine.
        put(&mut s, 0, 1, "=DATEVALUE(\"4/1/27\")");
        assert_eq!(number(&s, 0, 1), Some(APRIL));
    }

    #[test]
    fn an_unchanged_entry_keeps_the_date() {
        let formats = ["d/m/yy", "dd/mm/yyyy", "d.m.yyyy", "dd-mmm-yy", "d mmm yyyy", "dddd, d mmmm yyyy", "d mmm", "dd/mm/yyyy hh:mm", "d/m/yy h:mm AM/PM", "yyyy-mm-dd", "m/d/yy"];
        let mut s = formatted(&formats);
        // 4 January 2027 at midnight and at 14:30:15, and 4 January 1925, whose short year reads as 2025.
        for value in ["46391", "46391.604340277778", "9136"] {
            for (row, format) in formats.iter().enumerate().take(9) {
                let row = row as u32;
                put(&mut s, row, 0, value);
                let (before, text) = (number(&s, row, 0).unwrap(), typed(&s, row, 0));
                put(&mut s, row, 0, &text);
                let after = number(&s, row, 0);
                assert!(after.is_some_and(|n| (n - before).abs() < 1e-9), "{format}: {text} made {after:?} of {before}");
            }
        }
        for row in 0..formats.len() as u32 {
            put(&mut s, row, 0, "46391");
        }
        let texts: Vec<String> = (0..formats.len() as u32).map(|r| typed(&s, r, 0)).collect();
        assert_eq!(texts, ["4/1/27", "04/01/2027", "4.1.2027", "04-Jan-27", "2027-01-04", "2027-01-04", "2027-01-04", "04/01/2027 00:00", "4/1/27 12:00 AM", "2027-01-04", "1/4/27"]);
    }

    #[test]
    fn a_date_moved_between_cells_of_either_order_stays_the_same() {
        use crate::sheets::{CellArea, FillDirection, PasteMode};
        let one = |row, column| CellArea { row, column, rows: 1, columns: 1 };
        for (from, to) in [("d/m/yy", "m/d/yy"), ("m/d/yy", "d/m/yy"), ("d/m/yy", "general"), ("dd/mm/yyyy hh:mm", "m/d/yy")] {
            for mode in [PasteMode::All, PasteMode::Formulas, PasteMode::Values] {
                let mut s = formatted(&[from, to]);
                put(&mut s, 0, 0, "46391.5");
                s.paste(0, one(0, 0), 0, (1, 0), mode, false).unwrap();
                assert_eq!(number(&s, 1, 0), Some(JANUARY + 0.5), "{from} to {to}, {mode:?}");
            }
            let mut s = formatted(&[from, to]);
            put(&mut s, 0, 0, "46391.5");
            s.fill(0, CellArea { rows: 2, ..one(0, 0) }, FillDirection::Down).unwrap();
            assert_eq!(number(&s, 1, 0), Some(JANUARY + 0.5), "{from} filled over {to}");
            s.undo().unwrap();
            s.move_cells(0, one(0, 0), 0, (1, 0)).unwrap();
            assert_eq!(number(&s, 1, 0), Some(JANUARY + 0.5), "{from} moved over {to}");
            // Sorted: both rows change places.
            let mut s = formatted(&[from, to]);
            put(&mut s, 0, 0, "46391");
            put(&mut s, 1, 0, "46300");
            s.sort_range(0, CellArea { rows: 2, ..one(0, 0) }, &[crate::sheets::SortBy { column: 0, ..Default::default() }], false).unwrap();
            assert_eq!((number(&s, 0, 0), number(&s, 1, 0)), (Some(46300.0), Some(JANUARY)), "{from} sorted with {to}");
        }
    }
}
