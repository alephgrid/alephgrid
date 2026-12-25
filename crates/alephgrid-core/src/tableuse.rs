//! What reads a Table: the formulas that keep it from being deleted, and what stops working when
//! it goes. The question before a deletion is written from this, so that it says what will happen.

use std::fmt;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::analysis::AnalysisSpec;
use crate::formula;
use crate::reads::Db;
use crate::storage;
use crate::table_formula::CellRef;
use crate::workbook::Reader;

/// A formula that reads a Table.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Use {
    /// A column of the Table itself.
    Own(String),
    /// A column of another Table.
    Column { table: String, column: String },
    /// A cell of a sheet, as `Sheet1!A10`.
    Cell(String),
}

impl fmt::Display for Use {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Use::Own(column) => write!(f, "{column:?}"),
            Use::Column { table, column } => write!(f, "{table}.{column:?}"),
            Use::Cell(place) => write!(f, "sheet cell {place}"),
        }
    }
}

/// Everything that reads a Table, by its place or its name.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct TableUse {
    /// Formulas elsewhere: cells (`Sheet1!A10`) and columns of other tables (`invoices[total]`).
    /// While there are any, the table cannot be deleted.
    pub formulas: Vec<String>,
    /// First cells of the pivot tables, charts and slicers that read it.
    pub pivots: Vec<String>,
    pub charts: Vec<String>,
    pub slicers: Vec<String>,
    /// Names of the saved queries that read it.
    pub queries: Vec<String>,
    /// Names of the saved analyses that read it.
    pub analyses: Vec<String>,
    /// Tables made from it by a query, which can no longer be refreshed without it.
    pub results: Vec<String>,
}

impl Db<'_> {
    /// Every spreadsheet formula in the workbook as (table, column, formula).
    pub(crate) fn all_sheet_formulas(&self) -> Result<Vec<(String, String, String)>> {
        let mut out = Vec::new();
        for t in storage::user_tables(self.conn)? {
            let sheet = self.sheet_formulas(&t)?;
            for (name, f) in self.formulas(&t)? {
                if sheet.contains(&name) {
                    out.push((t.clone(), name, f));
                }
            }
        }
        Ok(out)
    }

    /// Table cells on the sheets now, with their formulas, in sheet order.
    pub(crate) fn table_cells_in_use(&self) -> Result<Vec<(CellRef, String)>> {
        let cells = storage::table_cells(self.conn)?;
        if cells.is_empty() {
            return Ok(Vec::new());
        }
        let placed = self.shared.sheets.lock().unwrap_or_else(|e| e.into_inner()).slot_cells();
        Ok(placed.into_iter().filter_map(|p| cells.iter().find(|c| c.slot == p.slot).map(|c| (p.cell, c.formula.clone()))).collect())
    }

    /// Spreadsheet formulas, in any table, that read `table` as a whole: its column `column`
    /// (`Table[column]`), or with `column` set to None, the table at all. A VLOOKUP reads by
    /// column number, so deleting a column before its returned column counts as reading it.
    pub(crate) fn cross_users(&self, table: &str, column: Option<&str>) -> Result<Vec<Use>> {
        use crate::table_formula::Reference;
        let position = match column {
            Some(c) => self.layout(table)?.0.iter().position(|n| formula::same_name(n, c)).map(|p| p + 1),
            None => None,
        };
        let uses = |f: &str| {
            let Ok(refs) = crate::table_formula::references(f) else { return false };
            refs.iter().any(|r| match (r, column) {
                (Reference::Column { table: rt, .. } | Reference::Table { table: rt, .. } | Reference::Columns { table: rt, .. }, None) => rt.eq_ignore_ascii_case(table),
                (Reference::Columns { table: rt, first, last, .. }, Some(c)) => rt.eq_ignore_ascii_case(table) && (formula::same_name(first, c) || formula::same_name(last, c)),
                (Reference::Column { table: rt, column: rc, .. }, Some(c)) => rt.eq_ignore_ascii_case(table) && formula::same_name(rc, c),
                (Reference::Table { table: rt, positions, .. }, Some(_)) => {
                    rt.eq_ignore_ascii_case(table) && position.is_some_and(|p| positions.iter().any(|q| *q >= p))
                }
                _ => false,
            })
        };
        let mut out = Vec::new();
        for (t, name, f) in self.all_sheet_formulas()? {
            if uses(&f) && !(t == table && Some(name.as_str()) == column) {
                out.push(if t == table { Use::Own(name) } else { Use::Column { table: t, column: name } });
            }
        }
        // Sheet cells that name tables. Those that only point into one by address do not hold
        // it: they read whatever is there, as any address does.
        for (place, f) in self.table_cells_in_use()? {
            if uses(&f) {
                out.push(Use::Cell(place.text((false, false))));
            }
        }
        Ok(out)
    }
}

impl Reader {
    /// What reads `table`.
    pub fn table_uses(&self, table: &str) -> Result<TableUse> {
        let db = self.db();
        if !db.table_exists(table)? {
            bail!("unknown table {table:?}");
        }
        let mut found = TableUse::default();
        for u in db.cross_users(table, None)? {
            match u {
                Use::Own(_) => {}
                Use::Column { table, column } => found.formulas.push(format!("{table}[{column}]")),
                Use::Cell(place) => found.formulas.push(place),
            }
        }
        let same = |t: &str| t.eq_ignore_ascii_case(table);
        // What stands on a hidden sheet reads the table too.
        let _all = crate::sheets::HiddenToo::new();
        let sheets = self.sheets().list();
        for s in sheets {
            let at = |row: u32, column: u32| CellRef { sheet: s.name.clone(), row: row + 1, column: column + 1 }.text((false, false));
            found.pivots.extend(self.sheet_pivots(s.index)?.iter().filter(|p| matches!(&p.spec.source, crate::PivotSource::Table { table } if same(table))).map(|p| at(p.row, p.column)));
            found.charts.extend(self.sheet_charts(s.index)?.iter().filter(|c| c.source.as_ref().is_some_and(|x| same(&x.table))).map(|c| at(c.row, c.column)));
            found.slicers.extend(self.slicers(s.index)?.iter().filter(|x| same(&x.table)).map(|x| at(x.place.row, x.place.column)));
        }
        for q in crate::queries::saved_queries(&db)? {
            // A query that no longer parses reads nothing.
            if db.check(&q.sql).is_ok_and(|c| c.sources.iter().any(|t| same(t))) {
                found.queries.push(q.name);
            }
        }
        for a in crate::analysis::analyses(self.connection())? {
            let reads = match &a.spec {
                AnalysisSpec::Summary { table, .. } | AnalysisSpec::Profile { table, .. } | AnalysisSpec::Report { table, .. } => same(table),
                AnalysisSpec::Join { left, right, .. } => same(left) || same(right),
            };
            if reads {
                found.analyses.push(a.name);
            }
        }
        found.results = crate::queries::materialized(&db)?.into_iter().filter(|m| !same(&m.table) && m.sources.iter().any(|s| same(&s.table))).map(|m| m.table).collect();
        Ok(found)
    }
}
