//! Small calendar functions that other spreadsheets have: how long a month or a year is, the
//! time between two dates in weeks, months or years, and Easter.

use chrono::{Datelike, NaiveDate};

use super::ExtraFunction;
use crate::{
    calc_result::CalcResult,
    expressions::{
        parser::{ArrayNode, Node},
        token::Error,
        types::CellReferenceIndex,
    },
    formatter::dates::{date_to_serial_number, from_excel_date},
    functions::date_and_time::parse_datevalue_text,
    model::Model,
};

fn is_leap(year: i32) -> bool {
    NaiveDate::from_ymd_opt(year, 2, 29).is_some()
}

fn days_in_month(date: NaiveDate) -> u32 {
    match date.month() {
        2 if is_leap(date.year()) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// 28 December is always in the last week of its year.
fn weeks_in_year(year: i32) -> u32 {
    NaiveDate::from_ymd_opt(year, 12, 28).map_or(52, |d| d.iso_week().week())
}

/// Easter Sunday of the Gregorian calendar, as (month, day).
fn easter(year: i32) -> (u32, u32) {
    let (a, b, c) = (year % 19, year / 100, year % 100);
    let g = (8 * b + 13) / 25;
    let h = (19 * a + b - b / 4 - g + 15) % 30;
    let l = (32 + 2 * (b % 4) + 2 * (c / 4) - h - c % 4) % 7;
    let m = (a + 11 * h + 19 * l) / 433;
    let n = h + l - 7 * m;
    let month = (n + 90) / 25;
    (month as u32, ((n + 33 * month + 19) % 32) as u32)
}

/// Whole months from one date to the other; negative when the second is earlier.
fn whole_months(from: NaiveDate, to: NaiveDate) -> i32 {
    let months = (to.year() - from.year()) * 12 + to.month() as i32 - from.month() as i32;
    if from < to && from.day() > to.day() {
        months - 1
    } else if from > to && from.day() < to.day() {
        months + 1
    } else {
        months
    }
}

impl<'a> Model<'a> {
    fn node_date(&self, node: &ArrayNode) -> Result<NaiveDate, Error> {
        let serial = match node {
            ArrayNode::String(s) => match self.cast_number(s) {
                Some(n) => n,
                None => parse_datevalue_text(s.trim()).map_err(|_| Error::VALUE)? as f64,
            },
            other => self.node_number(other)?,
        };
        from_excel_date(serial.floor() as i64).map_err(|_| Error::NUM)
    }

    /// `DAYSINMONTH`, `DAYSINYEAR`, `WEEKSINYEAR` and `ISLEAPYEAR`
    pub(super) fn fn_about_a_date(
        &mut self,
        kind: ExtraFunction,
        args: &[Node],
        cell: CellReferenceIndex,
    ) -> CalcResult {
        if args.len() != 1 {
            return CalcResult::new_args_number_error(cell);
        }
        self.for_each_place(args, cell, &|model, v| {
            let date = model.node_date(&v[0])?;
            Ok(ArrayNode::Number(match kind {
                ExtraFunction::Daysinmonth => days_in_month(date) as f64,
                ExtraFunction::Daysinyear => 365.0 + f64::from(u8::from(is_leap(date.year()))),
                ExtraFunction::Weeksinyear => weeks_in_year(date.year()) as f64,
                _ => f64::from(u8::from(is_leap(date.year()))),
            }))
        })
    }

    /// `EASTERSUNDAY(year)`: 0 to 29 are 2000 to 2029, 30 to 99 are 1930 to 1999.
    pub(super) fn fn_eastersunday(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() != 1 {
            return CalcResult::new_args_number_error(cell);
        }
        self.for_each_place(args, cell, &|model, v| {
            let year = match model.node_number(&v[0])?.trunc() {
                y if (0.0..30.0).contains(&y) => y as i32 + 2000,
                y if (30.0..100.0).contains(&y) => y as i32 + 1900,
                y if (1900.0..10_000.0).contains(&y) => y as i32,
                _ => return Err(Error::NUM),
            };
            let (month, day) = easter(year);
            let serial = date_to_serial_number(day, month, year).map_err(|_| Error::NUM)?;
            Ok(ArrayNode::Number(serial as f64))
        })
    }

    /// `WEEKS`, `MONTHS` and `YEARS(start, end, type)`: type 0 counts whole ones between the
    /// dates, type 1 how many calendar weeks (from Monday), months or years lie between them.
    pub(super) fn fn_between_dates(
        &mut self,
        kind: ExtraFunction,
        args: &[Node],
        cell: CellReferenceIndex,
    ) -> CalcResult {
        if args.len() != 3 {
            return CalcResult::new_args_number_error(cell);
        }
        self.for_each_place(args, cell, &|model, v| {
            let (from, to) = (model.node_date(&v[0])?, model.node_date(&v[1])?);
            let calendar = match model.node_number(&v[2])?.trunc() {
                0.0 => false,
                1.0 => true,
                _ => return Err(Error::NUM),
            };
            // Day 1 is a Monday
            let week = |d: NaiveDate| (d.num_days_from_ce() - 1).div_euclid(7);
            let count = match (kind, calendar) {
                (ExtraFunction::Weeks, false) => (to - from).num_days() as i32 / 7,
                (ExtraFunction::Weeks, true) => week(to) - week(from),
                (ExtraFunction::Months, false) => whole_months(from, to),
                (ExtraFunction::Months, true) => {
                    (to.year() - from.year()) * 12 + to.month() as i32 - from.month() as i32
                }
                (_, false) => whole_months(from, to) / 12,
                (_, true) => to.year() - from.year(),
            };
            Ok(ArrayNode::Number(count as f64))
        })
    }
}
