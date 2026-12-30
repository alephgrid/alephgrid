//! Alephgrid patch: what the editor of a cell opens with when its format shows a time and no day.
//! The shown time stands there when the cell reads the same number from it. Else it is the whole
//! value: with its date, and with its seconds.

use crate::formula_rule::typed_time;

use super::{
    format::iso_date_text,
    parser::{ParsePart, Parser, TextToken},
};

/// Whether a number format counts hours past 24, as `[h]:mm` does.
fn counts_hours(format: &str) -> bool {
    has(format, |t| matches!(t, TextToken::ElapsedHour | TextToken::ElapsedHourPadded))
}

fn has(format: &str, is: fn(&TextToken) -> bool) -> bool {
    let mut parser = Parser::new(format);
    parser.parse();
    parser.parts.iter().any(|part| matches!(part, ParsePart::Date(date) if date.tokens.iter().any(is)))
}

/// Whether minutes and seconds, if there are any, have two digits. No other time is read.
pub(crate) fn two_digits_after_colons(text: &str) -> bool {
    text.split(':').skip(1).all(|p| p.bytes().take_while(u8::is_ascii_digit).count() == 2)
}

/// Whether `shown`, entered in a cell of a format without a day, gives the number `n`. Where hours
/// are counted it is enough that it has the form of such a time: the host keeps the number when the
/// text is entered unchanged.
pub(crate) fn time_reads_back(shown: &str, n: f64, format: &str) -> bool {
    if counts_hours(format) {
        let parts: Vec<&str> = shown.strip_prefix('-').unwrap_or(shown).split(':').collect();
        let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
        return (2..=3).contains(&parts.len())
            && parts.iter().all(|p| digits(p))
            && parts[1..].iter().all(|p| p.len() == 2);
    }
    shown.contains(':')
        && two_digits_after_colons(shown)
        && typed_time(shown).is_some_and(|time| (time - n).abs() < 1e-9)
}

/// All of `n`, to the second, as such a cell reads it: `09:15:42`, `2027-01-04 09:15:42`, or
/// `26:24:15` where hours are counted. `None` when it is no date or time.
pub(crate) fn time_in_full(n: f64, format: &str) -> Option<String> {
    if !(0.0..1e9).contains(&n) {
        return None;
    }
    let seconds = (n * 86_400.0).round() as i64;
    if seconds >= 86_400 && !counts_hours(format) {
        let text = iso_date_text(n)?;
        // The cell shows a time, so its editor has one to change at midnight too
        return Some(if text.contains(' ') { text } else { format!("{text} 00:00") });
    }
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    Some(if s == 0 {
        format!("{h:02}:{m:02}")
    } else {
        format!("{h:02}:{m:02}:{s:02}")
    })
}
