//! Calculated columns made by typing. A formula typed beside a Table, on the row of one of its
//! records, that reads that row, is a formula for every record: the addresses of its own row
//! become `[@column]`, and the Table gets a column that is computed when it is read. The same
//! rewriting serves an edit of the formula in any cell of such a column.

use anyhow::{anyhow, bail, Result};
use duckdb::params;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::formula_route::Places;
use crate::model::FormulaLanguage;
use crate::sheettables::{self, PlacedTable, SheetTable};
use crate::sql::ident;
use crate::steps::Part;
use crate::storage::{self, ID};
use crate::table_formula::{column_letters, escape_column, parse, parse_cell, splice, BinaryOp, CellRef, Expr, ExprKind, RangeForm, RangeRef, Span};
use crate::workbook::Workbook;

/// A calculated column that a typed formula made or changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct CalculatedColumn {
    pub table: String,
    pub column: String,
    /// The formula as the column keeps it, with its `=`.
    pub formula: String,
    /// The column is new; otherwise its formula changed.
    pub added: bool,
    /// The records it computes.
    pub rows: u64,
}

/// Functions that take one value per argument: a stretch of the row's own cells
/// (`SUM(B2:E2)`) can stand there as a list.
const LISTS: [&str; 7] = ["SUM", "MIN", "MAX", "AVERAGE", "AND", "OR", "CONCAT"];
/// The longest name made from a formula.
const NAME_CHARS: usize = 40;

/// Turns the addresses of a typed formula into what a column's formula can say.
struct Rewrite<'a> {
    places: &'a Places,
    own: &'a PlacedTable,
    /// Rows of the Table in its shared view.
    records: u64,
    /// Where the formula was typed, from 1.
    at: CellRef,
    names: Vec<(String, CellRef)>,
    edits: Vec<(Span, String)>,
    /// It reads the row it is on.
    reads_row: bool,
    problem: Option<String>,
}

impl Rewrite<'_> {
    fn refuse(&mut self, why: String) {
        self.problem.get_or_insert(why);
    }

    fn own_column(&self, column: u32) -> Option<&str> {
        column.checked_sub(self.own.column).and_then(|i| self.own.shown.get(i as usize)).map(String::as_str)
    }

    fn is_own(&self, sheet: &str, column: u32) -> bool {
        self.own.on(sheet) && self.own_column(column).is_some()
    }

    /// `row_fixed`: the address was written with `$` before its row.
    fn cell(&mut self, cell: &CellRef, fixed: (bool, bool), span: Span) {
        let typed = format!("{}{}{}{}", if fixed.0 { "$" } else { "" }, column_letters(cell.column), if fixed.1 { "$" } else { "" }, cell.row);
        if self.own.on(&cell.sheet) && cell.column == self.at.column {
            return self.refuse(format!("{typed} is in the column this formula computes; a calculated column cannot read itself"));
        }
        if self.is_own(&cell.sheet, cell.column) {
            let name = self.own_column(cell.column).unwrap_or_default().to_string();
            if cell.row == self.at.row && !fixed.1 {
                self.reads_row = true;
                self.edits.push((span, format!("[@{}]", escape_column(&name))));
            } else {
                self.refuse(format!(
                    "{typed} is another row of {}; a calculated column reads its own row ({}{} or [@{name}]) and whole columns ({}[{name}])",
                    self.own.table, column_letters(cell.column), self.at.row, self.own.table
                ));
            }
            return;
        }
        if let Some(t) = self.places.table_at(cell) {
            return self.refuse(format!("{typed} is a cell of the Table {}; look it up by a value instead, e.g. XLOOKUP([@key], {}[key], {}[value])", t.table, t.table, t.table));
        }
        if !fixed.1 {
            return self.refuse(format!(
                "{typed} would be another cell on every row; write {}{}${} to read this one cell from all of them",
                if fixed.0 { "$" } else { "" }, column_letters(cell.column), cell.row
            ));
        }
        self.edits.push((span, cell.text(fixed)));
    }

    fn range(&mut self, r: &RangeRef, span: Span, listed: bool) {
        let columns: Option<Vec<String>> = (r.column..=r.end_column).map(|c| self.own_column(c).filter(|_| self.own.on(&r.sheet)).map(str::to_string)).collect();
        match (r.form, columns) {
            (RangeForm::Deep, _) => self.cell(&CellRef { sheet: r.sheet.clone(), row: r.row, column: r.column }, (r.fixed[0], r.fixed[1]), span),
            (RangeForm::Columns, Some(c)) if c.len() == 1 => self.edits.push((span, format!("{}[{}]", self.own.table, escape_column(&c[0])))),
            (RangeForm::Cells, Some(c)) if c.len() == 1 && r.row == 2 && r.end_row as u64 > self.records && r.fixed[1] && r.fixed[3] => {
                self.edits.push((span, format!("{}[{}]", self.own.table, escape_column(&c[0]))))
            }
            (RangeForm::Cells, Some(c)) if listed && r.row == self.at.row && r.end_row == self.at.row && !r.fixed[1] && !r.fixed[3] => {
                self.reads_row = true;
                self.edits.push((span, c.iter().map(|c| format!("[@{}]", escape_column(c))).collect::<Vec<_>>().join(",")));
            }
            (_, Some(c)) => self.refuse(format!("{} covers some rows of {}; use the whole column, e.g. {}[{}]", r.local_text(), self.own.table, self.own.table, c[0])),
            (_, None) => self.refuse(format!("{} is a range of cells, which a calculated column cannot read; it reads its own row, whole columns of Tables, and single cells such as $M$1", r.local_text())),
        }
    }

    fn walk(&mut self, e: &Expr, listed: bool) {
        match &e.kind {
            ExprKind::Column { .. } => self.reads_row = true,
            ExprKind::Cell { cell, fixed } => self.cell(cell, *fixed, e.span),
            ExprKind::Range(r) => self.range(r, e.span, listed),
            ExprKind::Opaque => self.refuse("array constants such as {1,2} are not available in a calculated column".into()),
            ExprKind::Table { table } => {
                let named = self.names.iter().find(|(n, _)| n.eq_ignore_ascii_case(table)).map(|(_, c)| c.clone());
                if let Some(cell) = named.filter(|_| !self.places.tables.iter().any(|t| t.table.eq_ignore_ascii_case(table))) {
                    self.cell(&cell, (true, true), e.span);
                }
            }
            ExprKind::Call { name, args } if name == crate::table_formula::THIS_ROW => {
                if let [Expr { kind: ExprKind::Text(table), .. }, Expr { kind: ExprKind::Column { name, .. }, .. }] = args.as_slice() {
                    if table.eq_ignore_ascii_case(&self.own.table) {
                        self.reads_row = true;
                        self.edits.push((e.span, format!("[@{}]", escape_column(name))));
                    }
                }
            }
            ExprKind::Call { name, args } => {
                let lists = LISTS.contains(&name.as_str());
                args.iter().for_each(|a| self.walk(a, lists));
            }
            ExprKind::Unary { expr, .. } => self.walk(expr, false),
            ExprKind::Binary { left, right, .. } => {
                self.walk(left, false);
                self.walk(right, false);
            }
            _ => {}
        }
    }
}

/// A name for a column from what it computes: `fare_per_distance`, `round_fare`.
fn name_from(formula: &str) -> Option<String> {
    let word = |e: &Expr| match &e.kind {
        ExprKind::Column { name, .. } => Some(name.clone()),
        _ => None,
    };
    let name = match parse(formula).ok()?.kind {
        ExprKind::Binary { op, left, right } => {
            let between = match op {
                BinaryOp::Div => "per",
                BinaryOp::Mul => "times",
                BinaryOp::Add => "plus",
                BinaryOp::Sub => "minus",
                _ => return None,
            };
            format!("{}_{between}_{}", word(&left)?, word(&right)?)
        }
        ExprKind::Call { name, args } => format!("{}_{}", name.to_lowercase(), word(args.first()?)?),
        _ => return None,
    };
    let plain = !name.contains(|c: char| "[]#'\"".contains(c));
    (plain && name.chars().count() <= NAME_CHARS).then_some(name)
}

impl Workbook {
    /// A formula typed at a cell (zero-based) of a sheet, when it is one for every record:
    /// beside a Table it adds a calculated column, inside a calculated column it changes that
    /// column. `None` when it is an ordinary cell's formula, and nothing was changed: it is
    /// not on the row of a record, the column holds something, or it does not read its row.
    /// A formula that is meant for every record but cannot be computed so is refused with
    /// the reason.
    pub fn set_calculated_column(&mut self, sheet: u32, row: u32, column: u32, input: &str) -> Result<Option<CalculatedColumn>> {
        if !input.trim_start().starts_with('=') || row == 0 {
            return Ok(None);
        }
        let Some((home, inside)) = self.sheet_tables(Some(sheet))?.into_iter().find_map(|t| {
            let end = t.column + t.shown_columns().len() as u32;
            (column >= t.column && column <= end).then_some((t, column < end))
        }) else {
            return Ok(None);
        };
        if home.source.read_only {
            return Ok(None);
        }
        let view = self.shared.table_view(&home.table).id;
        let records = self.db().with_view(view, |m| Ok(m.row_count))?;
        if row as u64 > records {
            return Ok(None);
        }
        if inside {
            return self.change_column_formula(&home, records, row, column, input).map(Some);
        }
        let taken = self.sheet_tables(Some(sheet))?.iter().any(|t| t.column == column) || self.sheets().first_filled_between(sheet, column, column + 1)?.is_some();
        if taken {
            return Ok(None);
        }
        // What does not parse is reported as any cell's formula is.
        let Ok(rewritten) = self.for_every_record(&home, row, column, records, input)? else { return Ok(None) };
        let (formula, reads_row, problem) = rewritten;
        if !reads_row {
            return Ok(None);
        }
        let cell = format!("{}{}", crate::sheets::column_name(column), row as u64 + 1);
        let out_of_reach = |why: String| anyhow!("{why}. {cell} is beside {}, so its formula computes a column for every record; a formula for one cell goes in another column", home.table);
        if let Some(why) = problem {
            return Err(out_of_reach(why));
        }
        let name = self.new_column_name(&home.table, &formula)?;
        self.db().check_sheet_formula(&home.table, &formula, &name).map_err(|e| out_of_reach(format!("{e:#}").trim_start_matches("formula error: ").to_string()))?;
        self.mutating("calculated_column", None, |wb| {
            wb.name_step("calculated column");
            wb.add_formula_column_as(&home.table, &name, &formula, FormulaLanguage::Sheet)
        })?;
        Ok(Some(CalculatedColumn { table: home.table, column: name, formula, added: true, rows: records }))
    }

    /// A column's formula as it is stored. In a dialog there is no row to be on, so addresses
    /// are read as on the first record's: `=B2/C2` is `=[@fare]/[@distance]`.
    pub fn column_formula(&self, table: &str, formula: &str, language: FormulaLanguage) -> Result<String> {
        if language == FormulaLanguage::Sql || parse(formula).is_ok() {
            return Ok(formula.to_string());
        }
        let Some(home) = self.sheet_table(table)? else { return Ok(formula.to_string()) };
        let end = home.column + home.shown_columns().len() as u32;
        Ok(match self.for_every_record(&home, 1, end, u64::MAX, formula)? {
            Ok((_, _, Some(why))) => bail!("{why}"),
            Ok((formula, _, None)) => formula,
            // The check of the formula itself says what is wrong with it.
            Err(_) => formula.to_string(),
        })
    }

    fn change_column_formula(&mut self, home: &SheetTable, records: u64, row: u32, column: u32, input: &str) -> Result<CalculatedColumn> {
        let name = home.shown_columns()[(column - home.column) as usize].to_string();
        if !self.formulas(&home.table)?.iter().any(|(n, _)| *n == name) {
            bail!("cells of a Table hold values; to compute one for every record, type the formula in the first empty column beside {}", home.table);
        }
        if self.formula_language(&home.table, &name)? == FormulaLanguage::Sql {
            bail!("{name} is computed by an SQL formula; change it with Edit formula in the column's menu");
        }
        let (formula, _, problem) = self.for_every_record(home, row, column, records, input)?.map_err(|e| anyhow!("formula error: {e}"))?;
        if let Some(why) = problem {
            bail!("{why}");
        }
        self.mutating("update_formula", None, |wb| {
            wb.name_step("formula change");
            wb.update_formula(&home.table, &name, &formula)
        })?;
        Ok(CalculatedColumn { table: home.table.clone(), column: name, formula, added: false, rows: records })
    }

    /// `input` as a column's formula, whether it reads its own row, and why it cannot be one.
    #[allow(clippy::type_complexity)]
    fn for_every_record(&self, home: &SheetTable, row: u32, column: u32, records: u64, input: &str) -> Result<std::result::Result<(String, bool, Option<String>), crate::table_formula::FormulaError>> {
        let db = self.db();
        let places = Places::load(&db)?;
        let own = places.tables.iter().find(|t| t.table == home.table).ok_or_else(|| anyhow!("unknown table {:?}", home.table))?;
        let input = input.trim();
        let ast = match parse_cell(input, Some(&own.sheet)) {
            Ok(ast) => ast,
            Err(e) => return Ok(Err(e)),
        };
        let names = self.sheets().names().into_iter().filter_map(|n| match parse_cell(&n.refers_to, None).ok()?.kind {
            ExprKind::Cell { cell, .. } => Some((n.name, cell)),
            _ => None,
        });
        let at = CellRef { sheet: own.sheet.clone(), row: row + 1, column: column + 1 };
        let mut rewrite = Rewrite { places: &places, own, records, at, names: names.collect(), edits: Vec::new(), reads_row: false, problem: None };
        rewrite.walk(&ast, false);
        let (reads_row, problem) = (rewrite.reads_row, rewrite.problem.take());
        Ok(Ok((splice(input, rewrite.edits), reads_row, problem)))
    }

    /// A free name for a new column: from its formula, or `column_10` for the tenth.
    fn new_column_name(&self, table: &str, formula: &str) -> Result<String> {
        let taken: Vec<String> = self.columns(table)?.into_iter().map(|c| c.name).collect();
        let free = |name: &String| !taken.iter().any(|t| crate::formula::same_name(t, name)) && !crate::reads::is_internal(&name.to_lowercase());
        if let Some(name) = name_from(formula).filter(free) {
            return Ok(name);
        }
        Ok((taken.len() + 1..).map(|n| format!("column_{n}")).find(free).unwrap_or_default())
    }

    /// Keep what a calculated column shows now as plain values, which can be edited and no
    /// longer follow the columns they came from. An error becomes an empty cell.
    pub fn convert_to_values(&mut self, table: &str, column: &str) -> Result<()> {
        let Some(c) = self.columns(table)?.into_iter().find(|c| c.name == column) else { bail!("unknown column {column:?}") };
        let Some(formula) = c.formula else { bail!("{column:?} holds values already") };
        let language = self.formula_language(table, column)?;
        self.refuse_schema_change(table, "converted")?;
        self.mutating("formula_to_values", None, |wb| {
            let position = wb.conn.query_row("SELECT position FROM _rf_columns WHERE table_name = ? AND name = ?", [table, column], |r| r.get(0))?;
            // What its formula read may be masked; the values stay so.
            let before = crate::labels::rows(&wb.conn)?.into_iter().find(|l| l.table == table && l.column == column).map(|l| (l.label, l.mask));
            let after = crate::labels::of_columns(&wb.db(), table)?.get(column).copied().or(before);
            wb.formula_to_values(table, column, &c.sql_type)?;
            if after != before {
                let author = wb.actor_name().unwrap_or_else(|| "someone".into());
                crate::labels::put(&wb.conn, table, column, after, &author)?;
                wb.note_part(Part::ColumnLabel { table: table.to_string(), column: column.to_string(), before, after });
            }
            let mark = wb.values_mark(table, column)?;
            wb.note_part(Part::Values { table: table.to_string(), column: column.to_string(), sql_type: c.sql_type.clone(), formula, language, position, mark });
            Ok(())
        })
    }

    /// Tells the stored values of a column from any others.
    pub(crate) fn values_mark(&self, table: &str, column: &str) -> Result<String> {
        Ok(self.conn.query_row(&format!("SELECT concat(count(*), '/', sum(hash({ID}, {}))) FROM main.{}", ident(column), ident(table)), [], |r| r.get(0))?)
    }

    pub(crate) fn formula_to_values(&mut self, table: &str, column: &str, sql_type: &str) -> Result<()> {
        let (t, c) = (ident(table), ident(column));
        let order = self.sheet_table(table)?.map(|t| t.columns);
        // A stored column cannot have the name while the formula has it, and the values are
        // read through the formula: they wait in a table of their own.
        let select = self.base_select(table)?;
        self.conn.execute_batch(&format!("CREATE OR REPLACE TEMP TABLE _rf_values AS SELECT {ID}, {c} AS v FROM ({select}) WHERE {c} IS NOT NULL;"))?;
        self.conn.execute("DELETE FROM _rf_columns WHERE table_name = ? AND name = ?", params![table, column])?;
        self.conn.execute_batch(&format!(
            "ALTER TABLE main.{t} ADD COLUMN {c} {sql_type};
             UPDATE main.{t} SET {c} = k.v FROM temp._rf_values k WHERE k.{ID} = main.{t}.{ID};
             DROP TABLE temp._rf_values;"
        ))?;
        self.columns_replaced(table, order)
    }

    /// The other way: the column is computed again, in its old place among the formulas (one
    /// may read those before it). Its stored values are given up.
    pub(crate) fn values_to_formula(&mut self, table: &str, column: &str, formula: &str, language: FormulaLanguage, position: i64) -> Result<()> {
        self.refuse_schema_change(table, "converted")?;
        let order = self.sheet_table(table)?.map(|t| t.columns);
        self.conn.execute_batch(&format!("ALTER TABLE main.{} DROP COLUMN {};", ident(table), ident(column)))?;
        let language = match language { FormulaLanguage::Sql => "sql", FormulaLanguage::Sheet => "sheet" };
        self.conn.execute(
            "INSERT INTO _rf_columns (table_name, name, formula, position, language) VALUES (?, ?, ?, ?, ?)",
            params![table, column, formula, position, language],
        )?;
        self.columns_replaced(table, order)
    }

    /// The table has the same columns, stored otherwise: they stay in their places.
    fn columns_replaced(&mut self, table: &str, order: Option<Vec<String>>) -> Result<()> {
        if let Some(order) = order {
            sheettables::edit_home(&self.conn, table, |stored, _| *stored = order)?;
            self.derived_sheets = true;
        }
        storage::update_table(&self.conn, table, None, None)?;
        self.sync_links()?;
        self.db().describe(&self.base_select(table)?).map_err(|e| anyhow!("formula error: {e}"))?;
        Ok(())
    }
}
