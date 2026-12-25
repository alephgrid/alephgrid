//! The time zone in which `TODAY()` and `NOW()` are worked out.
//!
//! The engine keeps a zone with the sheets. The server says once, at its start, which one it is:
//! the computer's own when it serves the person at it, else UTC or what the operator chose. A
//! file keeps no zone of its own that counts: it says the day of whoever opens it.

use std::sync::OnceLock;

use anyhow::{bail, Result};

static ZONE: OnceLock<String> = OnceLock::new();

/// Whether the engine knows this name of a time zone, such as `Asia/Kolkata`.
pub fn is_zone(name: &str) -> bool {
    ironcalc::base::get_all_timezones().iter().any(|z| z == name)
}

/// The zone for every workbook this process opens from now on. It can be set once.
pub fn set_zone(name: &str) -> Result<()> {
    if !is_zone(name) {
        bail!("{name:?} is not a time zone; write it as in Asia/Kolkata, or UTC");
    }
    if ZONE.get_or_init(|| name.to_string()) != name {
        bail!("the time zone is set already");
    }
    Ok(())
}

pub(crate) fn zone() -> &'static str {
    ZONE.get().map_or("UTC", String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheets::SheetInput;
    use crate::Workbook;

    /// The cells of a workbook with `=TODAY()`, a formula that reads it, and `=NOW()`.
    fn cells(wb: &Workbook) -> Vec<f64> {
        let block = wb.sheets().fetch(0, 0, 1, 3).unwrap();
        block.rows[0].iter().map(|c| c.as_ref().unwrap().0.parse().unwrap()).collect()
    }

    /// The serial number of a moment in a zone that is `hours` from UTC.
    fn serial(hours: f64) -> f64 {
        let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
        25_569.0 + (unix + hours * 3600.0) / 86_400.0
    }

    /// A day begins 26 hours earlier in Kiritimati than at the other end of the world, so the two
    /// never have the same date, whenever this runs.
    #[test]
    fn today_is_the_day_of_the_zone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wb.duckdb");
        let mut wb = Workbook::open(&path).unwrap();
        wb.with_sheets(|s| {
            s.create("Days")?;
            let put = |column, input: &str| SheetInput { row: 0, column, value: input.into(), base: None };
            s.set(0, &[put(0, "=TEXT(TODAY(),\"0\")"), put(1, "=TEXT(A1+1,\"0\")"), put(2, "=TEXT(NOW(),\"0.00000\")")])
        })
        .unwrap();
        for (zone, hours) in [("Pacific/Kiritimati", 14.0), ("Etc/GMT+12", -12.0), ("Asia/Kolkata", 5.5), ("UTC", 0.0), ("Pacific/Kiritimati", 14.0)] {
            let before = serial(hours);
            wb.sheets().follow_clock(zone).unwrap();
            let (got, after) = (cells(&wb), serial(hours));
            assert!(got[0] == before.floor() || got[0] == after.floor(), "{zone}: {got:?}, {before}");
            assert_eq!(got[1], got[0] + 1.0, "{zone}: what reads the day follows it");
            assert!((got[2] - before).abs() < 0.01, "{zone}: {got:?}, {before}");
        }
        let revision = wb.revision().unwrap();

        // A workbook that was saved in another zone says the day of the one it is opened in.
        wb.with_sheets(|s| s.set(0, &[SheetInput { row: 5, column: 0, value: "x".into(), base: None }])).unwrap();
        drop(wb);
        let wb = Workbook::open(&path).unwrap();
        let (got, now) = (cells(&wb), serial(0.0));
        assert!((now - got[0] - now.fract()).abs() < 1.1 && (got[2] - now).abs() < 0.01, "{got:?}, {now}");
        assert_eq!(wb.revision().unwrap(), revision + 1, "opening is not a change");
    }

    #[test]
    fn only_names_of_zones_are_zones() {
        for zone in ["UTC", "Asia/Kolkata", "America/New_York"] {
            assert!(is_zone(zone), "{zone}");
        }
        for zone in ["", "Nowhere/City", "../etc/localtime", "UTC'; DROP TABLE x"] {
            assert!(!is_zone(zone) && set_zone(zone).is_err(), "{zone}");
        }
    }
}
