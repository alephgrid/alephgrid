//! Where the cells an agent changed are now.
//!
//! A step keeps the places it changed as they were then. People go on working: they sort and
//! filter Tables, insert and delete rows and columns, and rename sheets. Reading the places
//! again gives today's addresses: a Table's cells by record and column, ordinary cells by what
//! moved on their sheet since.

use std::collections::BTreeMap;

use anyhow::Result;
use ironcalc::base::{LineChange, StepLines};

use crate::area::MAX_PLACES;
use crate::changeset::EffectPlace;
use crate::sheets::column_name;
use crate::storage::ID;
use crate::workbook::Reader;

/// Most ranges one place becomes when a sort has spread its records.
const MAX_RANGES: usize = 50;

/// Cells `(r0, c0)` to `(r1, c1)`, zero-based; without rows, whole columns, and the reverse.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rect {
    rows: Option<(i64, i64)>,
    columns: Option<(i64, i64)>,
}

fn parse(range: &str) -> Option<Rect> {
    let end = |s: &str| -> Option<(Option<i64>, Option<i64>)> {
        let n = s.find(|c: char| c.is_ascii_digit()).unwrap_or(s.len());
        let (letters, digits) = s.split_at(n);
        let column = (!letters.is_empty()).then(|| letters.bytes().fold(0i64, |v, b| v * 26 + (b.to_ascii_uppercase() as i64 - 64)) - 1);
        let row = if digits.is_empty() { None } else { Some(digits.parse::<i64>().ok()? - 1) };
        Some((row, column))
    };
    let (a, b) = range.split_once(':').unwrap_or((range, range));
    let ((r0, c0), (r1, c1)) = (end(a)?, end(b)?);
    Some(Rect { rows: r0.zip(r1), columns: c0.zip(c1) })
}

fn text(r: &Rect) -> Option<String> {
    let name = |c: i64| column_name(c as u32);
    Some(match (r.rows, r.columns) {
        (Some((a, b)), Some((c, d))) if (a, c) == (b, d) => format!("{}{}", name(c), a + 1),
        (Some((a, b)), Some((c, d))) => format!("{}{}:{}{}", name(c), a + 1, name(d), b + 1),
        (None, Some((c, d))) => format!("{}:{}", name(c), name(d)),
        (Some((a, b)), None) => format!("{}:{}", a + 1, b + 1),
        (None, None) => return None,
    })
}

/// The lines `at` of an axis after `change`, or `None` when all of them are gone.
fn shifted((mut a, mut b): (i64, i64), l: &StepLines) -> Option<(i64, i64)> {
    let (at, n) = (l.at as i64 - 1, l.count as i64);
    match l.change {
        LineChange::Inserted => {
            a += if a >= at { n } else { 0 };
            b += if b >= at { n } else { 0 };
        }
        LineChange::Deleted => {
            // The first line that is left, and the last.
            a = if a >= at + n { a - n } else { a.min(at) };
            b = if b >= at + n { b - n } else { b.min(at - 1) };
        }
        LineChange::Moved(delta) => {
            let d = delta as i64;
            let one = |x: i64| {
                if x >= at && x < at + n {
                    x + d
                } else if d > 0 && x >= at + n && x < at + n + d {
                    x - n
                } else if d < 0 && x >= at + d && x < at {
                    x + n
                } else {
                    x
                }
            };
            // Lines that part ways are told as the lines around them all.
            let (p, q) = (one(a), one(b));
            (a, b) = (p.min(q), p.max(q));
        }
    }
    (a <= b).then_some((a, b))
}

/// Rows in runs, as ranges over `columns` (zero-based sheet columns, in runs too).
fn ranges(mut rows: Vec<i64>, mut columns: Vec<i64>) -> String {
    let runs = |v: &mut Vec<i64>| -> Vec<(i64, i64)> {
        v.sort_unstable();
        v.dedup();
        v.chunk_by(|a, b| a + 1 == *b).map(|r| (r[0], r[r.len() - 1])).collect()
    };
    let (rows, columns) = (runs(&mut rows), runs(&mut columns));
    let all = rows.iter().flat_map(|r| columns.iter().map(move |c| Rect { rows: Some(*r), columns: Some(*c) }));
    all.take(MAX_RANGES).filter_map(|r| text(&r)).collect::<Vec<_>>().join(",")
}

impl Reader {
    /// `places` of a change of revision `step` (`None`: one that waits), where they are now.
    /// What is gone is left out: a deleted sheet, a deleted Table, and cells that were deleted
    /// or that a filter hides.
    pub fn places_now(&self, step: Option<u64>, places: &[EffectPlace]) -> Result<Vec<EffectPlace>> {
        // Every sheet, also the hidden ones that hold results: they have ids and places too.
        let (ids, names): (Vec<u32>, Vec<String>) = self.sheets().every_sheet().into_iter().unzip();
        let mut moves: Option<Option<Vec<StepLines>>> = None;
        let mut out = Vec::new();
        for p in places {
            let id = p.sheet_id.or_else(|| names.iter().position(|n| *n == p.sheet).map(|i| ids[i]));
            let mut now = EffectPlace { sheet: p.sheet.clone(), range: p.range.clone(), sheet_id: None, table: None, columns: vec![], records: vec![] };
            if let Some(table) = &p.table {
                let Some(home) = self.sheet_table(table)? else { continue };
                if let Some(s) = names.get(home.sheet as usize) {
                    now.sheet = s.clone();
                }
                let shown = home.shown_columns();
                let columns: Vec<i64> = p.columns.iter().filter_map(|c| shown.iter().position(|s| s == c)).map(|i| home.column as i64 + i as i64).collect();
                if columns.is_empty() {
                    // A column this change deleted: where it stood, on its own sheet.
                    if p.records.is_empty() && step.is_some() {
                        out.push(now);
                    }
                    continue;
                }
                if !p.records.is_empty() {
                    let rows: Vec<i64> = self.view_places(table, &p.records)?.into_iter().flatten().collect();
                    if rows.is_empty() {
                        continue;
                    }
                    now.range = Some(ranges(rows, columns));
                } else if p.range.as_deref().and_then(parse).is_some_and(|r| r.rows.is_none()) {
                    now.range = Some(columns.iter().map(|c| format!("{0}:{0}", column_name(*c as u32))).collect::<Vec<_>>().join(","));
                } else if !home.view.sort.is_empty() || !home.view.filters.is_empty() {
                    // Too many records to name, in an order they were not written in.
                    continue;
                }
                out.push(now);
                continue;
            }
            let Some(id) = id.filter(|i| ids.contains(i)) else {
                // A sheet that is gone has no place, except in a change that would delete it.
                if step.is_none() {
                    out.push(now);
                }
                continue;
            };
            if let Some(i) = ids.iter().position(|x| *x == id) {
                now.sheet = names[i].clone();
            }
            if let (Some(step), Some(mut r)) = (step, p.range.as_deref().and_then(parse)) {
                if moves.is_none() {
                    moves = Some(self.lines_since(step)?);
                }
                // A later step moved lines and no longer says which: no mark, not a wrong one.
                let mut gone = matches!(moves, Some(None));
                for l in moves.iter().flatten().flatten().filter(|l| l.sheet == id) {
                    let axis = if l.rows { &mut r.rows } else { &mut r.columns };
                    if let Some(a) = *axis {
                        *axis = shifted(a, l);
                        gone |= axis.is_none();
                    }
                }
                if gone {
                    continue;
                }
                now.range = text(&r);
            }
            out.push(now);
        }
        Ok(out)
    }

    /// The sheet row where each of these records of a Table shows now, under its shared sort and
    /// filters; `None` for one that is gone or hidden. Of more than [`MAX_PLACES`] only the first.
    pub(crate) fn view_places(&self, table: &str, records: &[i64]) -> Result<Vec<Option<i64>>> {
        let records = &records[..records.len().min(MAX_PLACES)];
        let db = self.db();
        let view = db.shared.table_view(table).id;
        let sorted = db.with_view(view, |m| {
            let Some(p) = &m.perm else { return Ok(None) };
            let list = records.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
            let mut stmt = db.conn.prepare(&format!("SELECT {ID}, _rf_pos FROM {} WHERE {ID} IN ({list})", p.qualified()))?;
            let at = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?.collect::<std::result::Result<BTreeMap<_, _>, _>>()?;
            Ok(Some(records.iter().map(|id| at.get(id).copied()).collect::<Vec<_>>()))
        })?;
        let at = match sorted {
            Some(at) => at,
            None => self.record_places(table, records)?.into_iter().map(|n| n.map(|n| n as i64)).collect(),
        };
        // The header is above them.
        Ok(at.into_iter().map(|n| n.map(|n| n + 1)).collect())
    }

    /// Whole rows and columns that later steps, still in effect, moved. `None`: one of them
    /// expired, so nobody knows.
    fn lines_since(&self, step: u64) -> Result<Option<Vec<StepLines>>> {
        let lost: i64 = self.conn.query_row(
            "SELECT count(*) FROM _rf_steps WHERE step > ? AND done AND blocked = ? AND json_extract(sheets, '$.lines') = 'true'",
            duckdb::params![step as i64, crate::steps::EXPIRED],
            |r| r.get(0),
        )?;
        if lost > 0 {
            return Ok(None);
        }
        let mut stmt = self.conn.prepare("SELECT step, cells FROM _rf_steps WHERE step > ? AND done AND cells IS NOT NULL AND sheets IS NOT NULL AND json_extract(sheets, '$.lines') = 'true' ORDER BY step")?;
        let rows = stmt.query_map([step as i64], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))?.collect::<std::result::Result<BTreeMap<_, _>, _>>()?;
        let mut out = Vec::new();
        for bytes in rows.values() {
            for d in crate::steps::unpack(bytes)? {
                out.extend(d.lines());
            }
        }
        Ok(Some(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moved(range: &str, rows: bool, at: i32, count: i32, change: LineChange) -> Option<String> {
        let mut r = parse(range).unwrap();
        let l = StepLines { sheet: 1, rows, at, count, change };
        let axis = if rows { &mut r.rows } else { &mut r.columns };
        *axis = Some(shifted(axis.unwrap(), &l)?);
        text(&r)
    }

    #[test]
    fn ranges_follow_inserted_deleted_and_moved_lines() {
        use LineChange::*;
        assert_eq!(moved("B4:C6", true, 2, 3, Inserted).as_deref(), Some("B7:C9"));
        assert_eq!(moved("B4:C6", true, 7, 3, Inserted).as_deref(), Some("B4:C6"));
        assert_eq!(moved("B4:C6", true, 5, 1, Inserted).as_deref(), Some("B4:C7"));
        assert_eq!(moved("B4:C6", true, 1, 2, Deleted).as_deref(), Some("B2:C4"));
        assert_eq!(moved("B4:C6", true, 5, 9, Deleted).as_deref(), Some("B4:C4"));
        assert_eq!(moved("B4:C6", true, 4, 3, Deleted), None);
        assert_eq!(moved("B4", false, 1, 1, Inserted).as_deref(), Some("C4"));
        assert_eq!(moved("B4", true, 4, 1, Moved(2)).as_deref(), Some("B6"));
        assert_eq!(moved("B5", true, 4, 1, Moved(2)).as_deref(), Some("B4"));
    }

    #[test]
    fn records_a_sort_spread_become_several_ranges() {
        assert_eq!(ranges(vec![3, 1, 2, 9], vec![1, 2, 4]), "B2:C4,E2:E4,B10:C10,E10");
    }
}
