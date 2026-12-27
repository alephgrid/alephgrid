//! Times of day typed into a cell: `14:30` becomes a number that is shown as a time, as a typed
//! date does. The engine reads dates by itself; times are read here.

use ironcalc::base::formatter::dates::from_excel_date;
use ironcalc::base::formatter::format;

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

/// `new` moved by the centuries that lie between `read`, which the shown text of a date gives, and
/// `old`, which the cell holds: `4/1/35` may stand for 2035 and is read as 1935.
pub(crate) fn same_century(new: f64, read: f64, old: f64) -> f64 {
    let parts = |n: f64| {
        let text = from_excel_date(n.floor() as i64).ok()?.format("%Y-%m-%d").to_string();
        let mut parts = text.split('-').map(|p| p.parse::<i64>().ok());
        Some((parts.next()??, parts.next()?? as u32, parts.next()?? as u32))
    };
    let (Some((a, ..)), Some((b, ..)), Some((y, m, d))) = (parts(read), parts(old), parts(new)) else { return new };
    match (b - a) / 100 * 100 {
        0 => new,
        moved => super::series::serial_from_civil(y + moved, m, d) as f64 + new.fract(),
    }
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
