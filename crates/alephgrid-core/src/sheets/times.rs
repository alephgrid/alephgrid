//! Times of day typed into a cell: `14:30` becomes a number that is shown as a time, as a typed
//! date does. The engine reads dates by itself; times are read here.

/// The number a typed time makes, and the format it is shown in: `14:30`, `2:30 pm`,
/// `14:30:15`, and each of them after a date. Everything else is not a time.
pub(crate) fn typed_time(text: &str) -> Option<(f64, String)> {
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
    let mut format = match (half.is_some(), parts.len()) {
        (false, 2) => "hh:mm",
        (false, _) => "hh:mm:ss",
        (true, 2) => "h:mm AM/PM",
        (true, _) => "h:mm:ss AM/PM",
    }.to_string();
    let mut value = f64::from(h * 3600 + m * 60 + s) / 86_400.0;
    if let Some(day) = day {
        let locale = ironcalc::base::locale::get_locale("en").ok()?;
        let serial = ironcalc::base::formatter::format::number_typed(day, locale)?;
        // A date, and not an amount before a time.
        if serial.fract() != 0.0 || serial < 1.0 || !day.contains(['-', '/']) || day.starts_with('-') {
            return None;
        }
        value += serial;
        format = format!("yyyy-mm-dd {format}");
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
    Some((value, format))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheets::Sheets;
    use crate::SheetInput;

    #[test]
    fn times_are_told_from_other_texts() {
        let at = |t: &str| typed_time(t).map(|(v, f)| ((v * 86_400.0).round() as i64, f));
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
}
