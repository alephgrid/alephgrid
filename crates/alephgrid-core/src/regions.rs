//! Regions: one grid (docs/TARGET_ARCHITECTURE.md §6.3, backlog E8.1).
//!
//! A sheet can host **regions**: a relation shown at an anchor cell, next to free cells. The
//! relation is a workbook table (editable, through the table machinery), or read-only: a result
//! handle, or a lake source pinned to a snapshot. The engines stay separate (DuckDB holds
//! relations, IronCalc holds free cells); a region is an address and a view, not a copy.

use anyhow::{bail, Result};
use duckdb::params;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::workbook::{Reader, Workbook};

/// What a region shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RegionRelation {
    /// A table of this workbook (editable where the viewer may edit).
    Table { name: String },
    /// A result handle (read-only).
    Handle { handle: String },
    /// A lake source pinned to a snapshot (read-only; refreshed explicitly).
    Lake { connection: String, source: String, snapshot: String },
}

/// A region as stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct Region {
    pub id: String,
    pub sheet: u32,
    /// Top-left cell, zero-based.
    pub row: u32,
    pub column: u32,
    pub relation: RegionRelation,
    /// Sort, filters and hidden columns, as a table view spec.
    #[serde(default)]
    pub view: Value,
    /// Presentation overlay (formats, widths).
    #[serde(default)]
    pub overlay: Value,
    #[ts(type = "number")]
    pub created_at: u64,
}

fn rows(conn: &duckdb::Connection, sheet: Option<u32>) -> Result<Vec<Region>> {
    let mut s = conn.prepare("SELECT id, sheet, anchor_row, anchor_col, relation, view, overlay, created_at FROM _rf_regions WHERE (? IS NULL OR sheet = ?) ORDER BY sheet, anchor_row, anchor_col")?;
    let r = s.query_map(params![sheet.map(|v| v as i64), sheet.map(|v| v as i64)], |r| {
        let rel: String = r.get(4)?;
        let view: String = r.get(5)?;
        let overlay: String = r.get(6)?;
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, rel, view, overlay, r.get::<_, i64>(7)?))
    })?;
    let mut out = Vec::new();
    for x in r {
        let (id, sheet, row, column, rel, view, overlay, at) = x?;
        out.push(Region {
            id,
            sheet: sheet as u32,
            row: row as u32,
            column: column as u32,
            relation: serde_json::from_str(&rel)?,
            view: serde_json::from_str(&view).unwrap_or(Value::Null),
            overlay: serde_json::from_str(&overlay).unwrap_or(Value::Null),
            created_at: at as u64,
        });
    }
    Ok(out)
}

impl Reader {
    pub fn regions(&self, sheet: Option<u32>) -> Result<Vec<Region>> {
        rows(&self.conn, sheet)
    }
}

impl Workbook {
    pub fn regions(&self, sheet: Option<u32>) -> Result<Vec<Region>> {
        rows(&self.conn, sheet)
    }

    /// Place a region; refuses an unknown table and an anchor inside another region's anchor cell.
    pub fn add_region(&mut self, sheet: u32, row: u32, column: u32, relation: RegionRelation, view: Value) -> Result<Region> {
        if let RegionRelation::Table { name } = &relation {
            if !crate::storage::user_tables(&self.conn)?.iter().any(|t| t == name) {
                bail!("there is no table named {name:?} in this workbook");
            }
        }
        if rows(&self.conn, Some(sheet))?.iter().any(|r| r.row == row && r.column == column) {
            bail!("another region starts at that cell");
        }
        let id: String = self.conn.query_row("SELECT substr(replace(CAST(gen_random_uuid() AS VARCHAR), '-', ''), 1, 16)", [], |r| r.get(0))?;
        let rel = serde_json::to_string(&relation)?;
        let v = view.to_string();
        let id2 = id.clone();
        self.mutating("add_region", None, move |wb| {
            wb.conn.execute(
                "INSERT INTO _rf_regions VALUES (?, ?, ?, ?, ?, ?, '{}', ?)",
                params![id2, sheet as i64, row as i64, column as i64, rel, v, crate::storage::now_ms() as i64],
            )?;
            Ok(())
        })?;
        Ok(rows(&self.conn, Some(sheet))?.into_iter().find(|r| r.id == id).expect("just added"))
    }

    pub fn remove_region(&mut self, id: &str) -> Result<bool> {
        let id = id.to_string();
        self.mutating("remove_region", None, move |wb| Ok(wb.conn.execute("DELETE FROM _rf_regions WHERE id = ?", params![id])? > 0))
    }

    /// Move a region's anchor or change its view or overlay.
    pub fn update_region(&mut self, id: &str, row: Option<u32>, column: Option<u32>, view: Option<Value>, overlay: Option<Value>) -> Result<bool> {
        let id = id.to_string();
        self.mutating("update_region", None, move |wb| {
            let n = wb.conn.execute(
                "UPDATE _rf_regions SET anchor_row = coalesce(?, anchor_row), anchor_col = coalesce(?, anchor_col), view = coalesce(?, view), overlay = coalesce(?, overlay) WHERE id = ?",
                params![row.map(|v| v as i64), column.map(|v| v as i64), view.map(|v| v.to_string()), overlay.map(|v| v.to_string()), id],
            )?;
            Ok(n > 0)
        })
    }
}
