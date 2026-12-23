//! Labels on sheet ranges (docs/GOVERNED_SCALE_PLAN.md C1, carried to sheets).
//!
//! Values move from tables into sheets: a person pastes cells copied from a labelled column, or
//! copies a labelled range to another sheet. A sheet range can carry a label and a mask like a
//! table column (`_rf_sheet_labels`, made by the first label, no storage format change):
//!
//! * pasting cells copied from labelled table columns labels the pasted area with the highest
//!   label of those columns (the client sends it with the paste);
//! * copying a labelled sheet range to another place labels the place it lands;
//! * people label ranges by hand (and clear them).
//!
//! An agent reading a sheet (`read_sheet`) sees each cell of a range above its label through
//! the range's mask; and because a formula anywhere can pass such a value on, no formula cell's
//! value is shown to it while any range in the workbook is masked for it (formulas still are).
//! Labels follow a renamed sheet; the hash mask uses the workbook's masking key.

use anyhow::{anyhow, bail, Result};
use duckdb::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::labels::{Label, Mask};
use crate::storage;
use crate::workbook::{Reader, Workbook};

/// Labelled ranges one workbook may keep.
pub const MAX_RANGES: usize = 1_000;

const DDL: &str = "CREATE TABLE IF NOT EXISTS _rf_sheet_labels (
    sheet VARCHAR NOT NULL, r0 INTEGER NOT NULL, c0 INTEGER NOT NULL, r1 INTEGER NOT NULL, c1 INTEGER NOT NULL,
    label VARCHAR NOT NULL, mask VARCHAR NOT NULL, source VARCHAR NOT NULL, author VARCHAR NOT NULL, updated_at BIGINT NOT NULL)";

/// A labelled range of a sheet (rows and columns 0-based, inclusive).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SheetLabel {
    pub sheet: String,
    /// The range in A1 notation.
    pub range: String,
    pub r0: u32,
    pub c0: u32,
    pub r1: u32,
    pub c1: u32,
    pub label: Label,
    pub mask: Mask,
    /// Where it came from: `set by a person`, `pasted from orders.ssn`, `copied from Sheet1!A1:B9`.
    pub source: String,
    pub author: String,
    #[ts(type = "number")]
    pub updated_at: u64,
}

impl SheetLabel {
    fn contains(&self, row: u32, column: u32) -> bool {
        (self.r0..=self.r1).contains(&row) && (self.c0..=self.c1).contains(&column)
    }

    fn meets(&self, r0: u32, c0: u32, r1: u32, c1: u32) -> bool {
        self.r0 <= r1 && r0 <= self.r1 && self.c0 <= c1 && c0 <= self.c1
    }
}

fn a1(r0: u32, c0: u32, r1: u32, c1: u32) -> String {
    let n = crate::sheets::column_name;
    format!("{}{}:{}{}", n(c0), r0 + 1, n(c1), r1 + 1)
}

fn exists(conn: &Connection) -> Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM duckdb_tables() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = '_rf_sheet_labels'",
        [],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

fn rows(conn: &Connection) -> Result<Vec<SheetLabel>> {
    if !exists(conn)? {
        return Ok(Vec::new());
    }
    let mut s = conn.prepare("SELECT sheet, r0, c0, r1, c1, label, mask, source, author, updated_at FROM _rf_sheet_labels ORDER BY lower(sheet), r0, c0")?;
    let r = s.query_map([], |r| {
        let (r0, c0, r1, c1): (i64, i64, i64, i64) = (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
        let (label, mask): (String, String) = (r.get(5)?, r.get(6)?);
        let (r0, c0, r1, c1) = (r0.max(0) as u32, c0.max(0) as u32, r1.max(0) as u32, c1.max(0) as u32);
        Ok(SheetLabel {
            sheet: r.get(0)?,
            range: a1(r0, c0, r1, c1),
            r0,
            c0,
            r1,
            c1,
            label: Label::parse(&label).unwrap_or(Label::Restricted),
            mask: Mask::parse(&mask).unwrap_or(Mask::Null),
            source: r.get(7)?,
            author: r.get(8)?,
            updated_at: r.get::<_, i64>(9)?.max(0) as u64,
        })
    })?;
    Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
}

/// The highest label among `labels` (`internal` when none).
pub fn highest(labels: &[(Label, Mask)]) -> Option<(Label, Mask)> {
    labels.iter().copied().filter(|(l, _)| *l > Label::Internal).max_by_key(|(l, _)| *l)
}

impl Workbook {
    pub fn sheet_labels(&self) -> Result<Vec<SheetLabel>> {
        rows(&self.conn)
    }

    /// Label `sheet` (by name) from (r0, c0) to (r1, c1) with `label` and `mask`. `salt` makes
    /// the masking key the first time (see `labels.rs`). Labelling `internal` with the NULL mask
    /// clears the range. Inside the caller's transaction when there is one.
    #[allow(clippy::too_many_arguments)]
    pub fn label_sheet_range(&mut self, sheet: &str, area: (u32, u32, u32, u32), label: Label, mask: Mask, source: &str, author: &str, salt: &str) -> Result<()> {
        let (r0, c0, r1, c1) = (area.0.min(area.2), area.1.min(area.3), area.0.max(area.2), area.1.max(area.3));
        let name = self.sheets().list().into_iter().find(|i| i.name.eq_ignore_ascii_case(sheet)).map(|i| i.name).ok_or_else(|| anyhow!("there is no sheet named {sheet:?}"))?;
        if source.chars().count() > 200 {
            bail!("say where a label came from in at most 200 characters");
        }
        let (source, author, salt) = (source.to_string(), author.to_string(), salt.to_string());
        let run = move |wb: &mut Workbook| -> Result<()> {
            wb.conn.execute_batch(DDL)?;
            if storage::meta_get(&wb.conn, crate::labels::SALT_KEY)?.is_none() && salt.len() >= 32 {
                storage::meta_set(&wb.conn, crate::labels::SALT_KEY, &salt)?;
            }
            // The new range replaces what it covers whole.
            wb.conn.execute(
                "DELETE FROM _rf_sheet_labels WHERE sheet = ? AND r0 >= ? AND c0 >= ? AND r1 <= ? AND c1 <= ?",
                params![name, r0 as i64, c0 as i64, r1 as i64, c1 as i64],
            )?;
            if !(label == Label::Internal && mask == Mask::Null) {
                let n: i64 = wb.conn.query_row("SELECT count(*) FROM _rf_sheet_labels", [], |r| r.get(0))?;
                if n as usize >= MAX_RANGES {
                    bail!("a workbook keeps at most {MAX_RANGES} labelled sheet ranges");
                }
                wb.conn.execute(
                    "INSERT INTO _rf_sheet_labels (sheet, r0, c0, r1, c1, label, mask, source, author, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    params![name, r0 as i64, c0 as i64, r1 as i64, c1 as i64, label.as_str(), mask.as_str(), source, author, storage::now_ms() as i64],
                )?;
            }
            Ok(())
        };
        if self.in_txn() {
            run(self)
        } else {
            self.mutating("label_sheet_range", None, |wb| run(wb))
        }
    }

    /// The highest label of the ranges of sheet `from` (by name) that meet an area, if any is
    /// above `internal` (to carry it with a copy).
    pub fn sheet_label_of(&self, from: &str, area: (u32, u32, u32, u32)) -> Result<Option<(Label, Mask)>> {
        let hit: Vec<(Label, Mask)> = rows(&self.conn)?.into_iter().filter(|l| l.sheet.eq_ignore_ascii_case(from) && l.meets(area.0, area.1, area.2, area.3)).map(|l| (l.label, l.mask)).collect();
        Ok(highest(&hit))
    }

    /// Labels follow a renamed sheet (inside the rename's transaction or on their own).
    pub fn sheet_labels_follow(&mut self, from: &str, to: &str) -> Result<()> {
        if exists(&self.conn)? {
            self.conn.execute("UPDATE _rf_sheet_labels SET sheet = ? WHERE lower(sheet) = lower(?)", params![to, from])?;
        }
        Ok(())
    }
}

impl Reader {
    pub fn sheet_labels(&self) -> Result<Vec<SheetLabel>> {
        rows(&self.conn)
    }

    /// The ranges of `sheet` an agent reading up to `max` sees masked.
    pub fn sheet_masks(&self, max: Label, sheet: &str) -> Result<Vec<SheetLabel>> {
        Ok(rows(&self.conn)?.into_iter().filter(|l| l.label > max && l.sheet.eq_ignore_ascii_case(sheet)).collect())
    }

    /// Whether any sheet range of the workbook is masked for an agent reading up to `max`.
    pub fn sheet_ranges_masked(&self, max: Label) -> Result<bool> {
        Ok(rows(&self.conn)?.iter().any(|l| l.label > max))
    }

    /// A cell's shown text as an agent sees it under `mask` (the hash is keyed with the
    /// workbook's masking key, read inside the query).
    pub fn mask_cell(&self, mask: Mask, text: &str) -> Result<Value> {
        Ok(match mask {
            Mask::Null => Value::Null,
            Mask::Last4 => {
                let n = text.chars().count();
                Value::String(if n <= 4 { "****".into() } else { format!("****{}", text.chars().skip(n - 4).collect::<String>()) })
            }
            Mask::Hash => {
                let h: Option<String> = self.conn.query_row(
                    &format!("SELECT left(sha256((SELECT value FROM main._rf_meta WHERE key = '{}') || ':' || ?), 16)", crate::labels::SALT_KEY),
                    params![text],
                    |r| r.get(0),
                )?;
                h.map(Value::String).unwrap_or(Value::Null)
            }
        })
    }

    /// Mask the cells of a block read from `sheet` at (row0, col0) for an agent reading up to
    /// `max`; returns whether anything was masked.
    pub fn mask_sheet_block(&self, max: Label, sheet: &str, row0: u32, col0: u32, rows: &mut [Vec<Value>]) -> Result<bool> {
        let masks = self.sheet_masks(max, sheet)?;
        if masks.is_empty() {
            return Ok(false);
        }
        let mut any = false;
        for (i, row) in rows.iter_mut().enumerate() {
            for (j, v) in row.iter_mut().enumerate() {
                let (r, c) = (row0 + i as u32, col0 + j as u32);
                if let Some(m) = masks.iter().filter(|l| l.contains(r, c)).max_by_key(|l| l.label) {
                    if !v.is_null() {
                        let text = v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
                        *v = self.mask_cell(m.mask, &text)?;
                    }
                    any = true;
                }
            }
        }
        Ok(any)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_answer_by_cell_and_the_highest_label_wins() {
        let l = SheetLabel { sheet: "S".into(), range: a1(1, 1, 3, 2), r0: 1, c0: 1, r1: 3, c1: 2, label: Label::Confidential, mask: Mask::Hash, source: String::new(), author: String::new(), updated_at: 0 };
        assert_eq!(l.range, "B2:C4");
        assert!(l.contains(1, 1) && l.contains(3, 2) && !l.contains(0, 1) && !l.contains(1, 3));
        assert!(l.meets(0, 0, 1, 1) && !l.meets(4, 0, 9, 9));
        assert_eq!(highest(&[(Label::Internal, Mask::Null), (Label::Restricted, Mask::Null), (Label::Confidential, Mask::Hash)]), Some((Label::Restricted, Mask::Null)));
        assert_eq!(highest(&[(Label::Public, Mask::Null)]), None);
    }
}
