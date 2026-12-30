#![allow(clippy::unwrap_used)]

use crate::{
    formatter::format::format_number,
    locale::{get_locale, Locale},
};

fn get_default_locale() -> &'static Locale {
    get_locale("en").unwrap()
}

#[test]
fn simple_test() {
    let locale = get_default_locale();
    let format = "h:mm AM/PM";
    let value = 16.001_423_611_111_11; // =1/86400 => 12:02 AM
    let formatted = format_number(value, format, locale);
    assert_eq!(formatted.text, "12:02 AM");
}

#[test]
fn padded_vs_unpadded() {
    let locale = get_default_locale();
    let padded_format = "hh:mm:ss AM/PM";
    let unpadded_format = "h:m:s AM/PM";
    let value = 0.25351851851851853; // => 6:05:04 AM (21904/(24*60*60)) where 21904 = 6 * 3600 + 5*60 + 4
    let formatted = format_number(value, padded_format, locale);
    assert_eq!(formatted.text, "06:05:04 AM");

    let formatted = format_number(value, unpadded_format, locale);
    assert_eq!(formatted.text, "6:5:4 AM");
}

#[test]
fn elapsed_hour() {
    let locale = get_default_locale();
    let format = "[hh]:mm:ss";
    // 1.5 days = 36 hours
    let value = 1.5;
    let formatted = format_number(value, format, locale);
    assert_eq!(formatted.text, "36:00:00");
}

#[test]
fn elapsed_minute() {
    let locale = get_default_locale();
    let format = "[mm]:ss";
    // 2 days = 2880 minutes
    let value = 2.0;
    let formatted = format_number(value, format, locale);
    assert_eq!(formatted.text, "2880:00");
}

#[test]
fn elapsed_second() {
    let locale = get_default_locale();
    let format = "[ss]";
    // 0.5 days = 43200 seconds
    let value = 0.5;
    let formatted = format_number(value, format, locale);
    assert_eq!(formatted.text, "43200");
}

#[test]
fn elapsed_hour_padded() {
    let locale = get_default_locale();
    let format = "[hh]:mm:ss";
    // 0.1 days = 2.4 hours
    let value = 0.1;
    let formatted = format_number(value, format, locale);
    assert_eq!(formatted.text, "02:24:00");
}

/// Alephgrid patch: a time a formula works out is seldom exact.
#[test]
fn times_that_are_not_exact() {
    let locale = get_default_locale();
    let shown = |value: f64, format: &str| format_number(value, format, locale).text;
    // Every minute of a day, as TIME works it out.
    for minute in 0..24 * 60 {
        let value = (f64::from(minute) * 60.0) / 86_400.0;
        let want = format!("{}:{:02}", minute / 60, minute % 60);
        assert_eq!(shown(value, "h:mm"), want);
        assert_eq!(shown(value, "[h]:mm"), want);
        assert_eq!(shown(value, "h:mm:ss"), format!("{want}:00"));
        assert_eq!(shown(value, "[mm]"), format!("{minute:02}"));
        // With a date, less of the fraction is left.
        assert_eq!(shown(46_000.0 + value, "h:mm"), want);
    }
    for second in 0..86_400 {
        let value = f64::from(second) / 86_400.0;
        let want = format!("{:02}:{:02}:{:02}", second / 3600, second / 60 % 60, second % 60);
        assert_eq!(shown(value, "hh:mm:ss"), want);
    }
    // Minutes are not rounded up by their seconds; seconds carry.
    assert_eq!(shown((13.0 * 60.0 + 59.4) / 86_400.0, "h:mm"), "0:13");
    assert_eq!(shown((13.0 * 60.0 + 59.7) / 86_400.0, "h:mm:ss"), "0:14:00");
    assert_eq!(shown(46_000.999_999_999_9, "yyyy-mm-dd h:mm"), shown(46_001.0, "yyyy-mm-dd h:mm"));
}

/// Alephgrid #299: the sign belongs to the duration, including when the hour is zero.
#[test]
fn negative_elapsed_times() {
    let locale = get_default_locale();
    let shown = |value: f64, format: &str| format_number(value, format, locale).text;
    for (minutes, expected) in [
        (10, "-0:10"),
        (30, "-0:30"),
        (60, "-1:00"),
        (75, "-1:15"),
        (150, "-2:30"),
        (1584, "-26:24"),
    ] {
        assert_eq!(shown(-f64::from(minutes) / 1440.0, "[h]:mm"), expected);
    }
    let value = -65.0 / 86_400.0;
    assert_eq!(shown(value, "[hh]:mm:ss"), "-00:01:05");
    assert_eq!(shown(value, "[m]:ss"), "-1:05");
    assert_eq!(shown(value, "[mm]:ss"), "-01:05");
    assert_eq!(shown(-5.0 / 86_400.0, "[ss]"), "-05");
    assert_eq!(shown(-86_399.7 / 86_400.0, "[h]:mm:ss"), "-24:00:00");
    assert_eq!(shown(-0.0, "[h]:mm"), "0:00");
    // A separate negative section controls its own sign.
    assert_eq!(shown(-2.5 / 24.0, "[h]:mm;[h]:mm"), "2:30");
}
