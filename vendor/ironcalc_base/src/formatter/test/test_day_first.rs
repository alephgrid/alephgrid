#![allow(clippy::unwrap_used)]

use crate::{
    cell::CellValue,
    formatter::format::{
        format_number, is_day_first_date_format, iso_date_text, number_typed, number_typed_day_first,
        typed_text_gives,
    },
    locale::get_locale,
    test::util::new_empty_model,
};

// 4 January 2027 and 1 April 2027
const JANUARY: f64 = 46391.0;
const APRIL: f64 = 46478.0;

#[test]
fn formats_with_the_day_before_the_month() {
    for format in [
        "d/m/yy",
        "dd/mm/yyyy",
        "DD/MM/YYYY",
        "dd\\/mm\\/yyyy",
        "d.m.yyyy",
        "dd-mm-yy",
        "dd-mmm-yy",
        "d mmmm yyyy",
        "d mmm",
        "[$-809]dd/mm/yyyy",
        "[$-809]dddd, d mmmm yyyy",
        "[Red]d/m/yy",
        "\"on \"d/m/yy",
        "\"mm \"d/m/yy",
        "dd/mm/yyyy hh:mm",
        "d/m/yy h:mm AM/PM",
        "d/m/yy;@",
    ] {
        assert!(is_day_first_date_format(format), "{format}");
    }
}

#[test]
fn other_formats() {
    for format in [
        "general",
        "General",
        "",
        "@",
        "0.00",
        "#,##0",
        "m/d/yy",
        "mm/dd/yyyy",
        "mmm d, yyyy",
        "dddd, mmmm d, yyyy",
        "\"d \"m/d/yy",
        "[$-409]m/d/yy h:mm AM/PM",
        "yyyy-mm-dd",
        "yyyy/m/d",
        "yyyy-mm-dd hh:mm",
        "yyyy-dd-mm",
        "yy/d/m",
        "d",
        "dd",
        "dddd",
        "ddd mmm",
        "mmm yyyy",
        "mmmm",
        "yyyy",
        "hh:mm",
        "d hh:mm",
        "[h]:mm:ss",
    ] {
        assert!(!is_day_first_date_format(format), "{format}");
    }
}

#[test]
fn typed_dates_with_the_day_first() {
    let en = get_locale("en").unwrap();
    let day_first = |text: &str| number_typed_day_first(text, en);
    for text in [
        "4/1/27", "04/01/2027", "4-1-2027", "04.01.2027", "2027-01-04", "2027/1/4", "2027-1-4",
        "4-Jan-2027", "Jan-4-2027",
    ] {
        assert_eq!(day_first(text), Some(JANUARY), "{text}");
    }
    assert_eq!(day_first("13/1/27"), Some(JANUARY + 9.0));
    for text in ["1/13/27", "31/2/27", "4/1", "4/1/277", "Jan 4, 2027", "4 Jan 2027", "a/b/c"] {
        assert_eq!(day_first(text), None, "{text}");
    }
    // What is no date is read as before.
    for text in ["12", "-1E-5", "1,234.5", "$5", "12%"] {
        assert!(day_first(text).is_some(), "{text}");
        assert_eq!(day_first(text), number_typed(text, en), "{text}");
    }
    assert_eq!(number_typed("4/1/27", en), Some(APRIL));
    assert_eq!(number_typed("04.01.2027", en), Some(APRIL));
    assert_eq!(number_typed("13/1/27", en), None);
}

#[test]
fn dates_as_iso_text() {
    assert_eq!(iso_date_text(JANUARY).unwrap(), "2027-01-04");
    assert_eq!(iso_date_text(JANUARY + 0.5).unwrap(), "2027-01-04 12:00");
    let almost = JANUARY + 0.999_999_99;
    assert_eq!(iso_date_text(almost).unwrap(), "2027-01-05");
    assert_eq!(iso_date_text(-3.0), None);
}

#[test]
fn a_language_in_brackets_shows_nothing() {
    let en = get_locale("en").unwrap();
    let shown = |format: &str| format_number(JANUARY, format, en).text;
    assert_eq!(shown("[$-809]dd/mm/yyyy"), "04/01/2027");
    assert_eq!(shown("[$-en-GB]d mmm yyyy"), "4 Jan 2027");
    assert_eq!(shown("[$€-407]0"), "€46391");
    assert_eq!(shown("[$-809"), "#VALUE!");
    // As many as a file may hold: they are passed over one after the other
    let many = format!("{}dd/mm/yyyy", "[$-1]".repeat(200_000));
    assert_eq!(shown(&many), "04/01/2027");
    assert!(is_day_first_date_format(&many));
}

#[test]
fn text_that_gives_the_same_number() {
    let en = get_locale("en").unwrap();
    for (text, n, day_first, gives) in [
        ("4/1/27", JANUARY, true, true),
        ("4/1/27", JANUARY, false, false),
        ("1/4/27", JANUARY, false, true),
        ("1/4/27", JANUARY + 0.5, false, false),
        ("1/4/27 12:00 PM", JANUARY + 0.5, false, true),
        ("04.01.2027 12:00", JANUARY + 0.5, true, true),
        ("01.04.2027 12:00", JANUARY + 0.5, false, false),
        ("January 4, 2027", JANUARY, false, false),
    ] {
        assert_eq!(typed_text_gives(text, n, day_first, en), gives, "{text}");
    }
}

#[test]
fn moved_rows_and_columns_keep_text() {
    let mut model = new_empty_model();
    model._set("A1", "13/1/27");
    model._set("A2", "'00123");
    model.move_rows_action(0, 1, 1, 1).unwrap();
    model.move_columns_action(0, 1, 1, 1).unwrap();
    for (row, text) in [(2, "13/1/27"), (1, "00123")] {
        let value = model.get_cell_value_by_index(0, row, 2);
        assert_eq!(value, Ok(CellValue::String(text.to_string())));
    }
}
