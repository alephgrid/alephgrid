//! What a file of all sheets will not hold, or will hold in another form, said before it is
//! written (F.13). Only what this workbook has is named. Where the file can be asked, it is: the
//! sheets are written to a scratch file by the code that writes the export.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::words::{counted, either, grouped};
use crate::workbook::Reader;
use crate::xlsx::ExportedTable;

/// What an export would leave out or change.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
pub struct ExportNotes {
    /// The tables that would get a sheet when tables are included, with the rows that fit.
    pub tables: Vec<ExportedTable>,
    pub notes: Vec<ExportNote>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ExportNote {
    pub text: String,
    /// It is not in the file at all; otherwise it is there in another form.
    pub lost: bool,
    /// It is so only when the file includes the tables.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub tables: bool,
}

/// How many rows of each table an export holds, given its columns and rows, in the order given.
pub(crate) fn rows_that_fit(sizes: &[(u64, u64)]) -> Vec<u64> {
    let mut budget = crate::xlsx::TOTAL_CELLS;
    sizes.iter().map(|(width, rows)| {
        let kept = (*rows).min((crate::xlsx::TABLE_CELLS.min(budget) / width).saturating_sub(1));
        budget = budget.saturating_sub((kept + 1) * width);
        kept
    }).collect()
}

impl Reader {
    /// The notes of an `.xlsx` export, or of an `.ods` one.
    pub fn export_notes(&self, ods: bool) -> Result<ExportNotes> {
        let mut out = ExportNotes::default();
        let (mut lost, mut changed) = (Vec::new(), Vec::new());

        // Rows first: nothing else a file leaves out weighs as much.
        let tables = self.db().list_tables()?;
        let fits = rows_that_fit(&tables.iter().map(|t| (t.column_count.max(1) as u64, t.row_count)).collect::<Vec<_>>());
        for (t, written) in tables.iter().zip(fits) {
            out.tables.push(ExportedTable { table: t.name.clone(), sheet: String::new(), rows: t.row_count, written });
        }

        // Listed first: a loop over the call would hold the sheets while it reads them again.
        let sheets = self.sheets().list();
        // What the sheets' own writers say.
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("sheets.xlsx");
        let mut functions = Vec::new();
        if crate::sheetpivots::any_pivots(self.connection())? {
            functions.push("GETPIVOTDATA".to_string());
        }
        changed.extend(if functions.is_empty() { self.sheets().export_xlsx(&path)? } else { self.sheets().export_xlsx_cached(&path, &functions)? });
        let workers: Vec<String> = self.shared().function_results().worker_names();
        let calling = self.sheets().cells_calling(&workers).len() as u64;
        if calling > 0 {
            changed.push(format!("{} {} Python functions, which other programs do not have: they show #NAME? there", counted(calling, "cell"), either(calling, "calls", "call")));
        }
        if ods {
            self.left_out_of_ods(&mut lost)?;
        } else {
            changed.extend(self.sheets().formulas_for_excel()?);
            for n in self.write_xlsx_parts(&path, &[])? {
                let n = n.replace(", which is not in the file: it shows", ": unless the file includes tables, it shows");
                if n.contains("left out") || n.contains("not in the file") { lost.push(n) } else { changed.push(n) }
            }
            for info in &sheets {
                let shapes = self.shapes(info.index)?;
                let icons = shapes.iter().filter(|s| s.kind == crate::ShapeKind::Icon).count() as u64;
                if icons > 0 {
                    lost.push(format!("sheet {}: {}", info.name, counted(icons, "icon")));
                }
                if shapes.iter().any(|s| s.group.is_some()) {
                    changed.push(format!("sheet {}: grouped shapes are written one by one", info.name));
                }
                let joined = joined_threads(&self.comments(info.index)?, &self.cell_notes(info.index)?);
                if joined > 0 {
                    changed.push(format!("sheet {}: {} more than one thread, or a thread and a note, which the file joins to one", info.name, if joined == 1 { "1 cell has".into() } else { format!("{} have", counted(joined, "cell")) }));
                }
            }
        }
        for info in &sheets {
            let slicers = self.slicers(info.index)?.len() as u64;
            if slicers > 0 {
                lost.push(format!("sheet {}: {}", info.name, counted(slicers, "slicer")));
            }
            let pivots = self.sheet_pivots(info.index)?.len() as u64;
            if pivots > 0 {
                changed.push(format!("sheet {}: {} {} written as values; the fields stay in the workbook", info.name, counted(pivots, "pivot table"), either(pivots, "is", "are")));
            }
        }
        lost.push("change history, receipts, column labels, period locks and checks, which stay in the workbook".into());
        out.notes.extend(lost.into_iter().map(|text| ExportNote { text, lost: true, tables: false }));
        out.notes.extend(changed.into_iter().map(|text| ExportNote { text, lost: false, tables: false }));
        self.table_notes(ods, &mut out)?;
        Ok(out)
    }

    /// The notes about tables, which hold when the file includes them.
    fn table_notes(&self, ods: bool, out: &mut ExportNotes) -> Result<()> {
        let db = self.db();
        let mut taken: Vec<String> = {
            let _all = crate::sheets::HiddenToo::new();
            self.sheets().list().into_iter().map(|s| s.name).collect()
        };
        for t in &mut out.tables {
            let (sheet, _, said) = self.table_sheet(&t.table, &mut taken)?;
            t.sheet = sheet;
            let columns = db.columns(&t.table)?;
            for text in said.into_iter().chain(self.date_notes(&t.table)?) {
                out.notes.push(ExportNote { text, lost: false, tables: true });
            }
            let positions = columns.iter().enumerate().map(|(i, c)| (c.name.to_lowercase(), i as u32)).collect();
            let sheet = db.sheet_formulas(&t.table)?;
            let as_values: Vec<String> = db.formulas(&t.table)?.into_iter().filter(|(n, f)| !sheet.contains(n) || crate::xlsx::row_formula(f, &positions, 2).is_none()).map(|(n, _)| n).collect();
            if !as_values.is_empty() {
                let one = as_values.len() == 1;
                let back = match (ods, one) { (true, _) => "", (_, true) => "; importing the file here gives the formula back", _ => "; importing the file here gives the formulas back" };
                out.notes.push(ExportNote { text: format!("table {}: the calculated column{} {} {} written as values{back}", t.table, if one { "" } else { "s" }, as_values.join(", "), if one { "is" } else { "are" }), lost: false, tables: true });
            }
            let look = crate::analysis::presentation(&db, &t.table)?;
            if !look.totals.is_empty() && t.left_out() > 0 {
                out.notes.push(ExportNote { text: format!("table {}: its row of totals, because not every row fits", t.table), lost: true, tables: true });
            }
            let names: Vec<String> = columns.into_iter().map(|c| c.name).collect();
            let rules = if ods { (look.colors.len() + look.rules.len()) as u64 } else { crate::xlsxtables::left_out(&look, &names) as u64 };
            if rules > 0 {
                let why = if ods { "" } else { either(rules, ", which reads more than its own row", ", which read more than their own row") };
                out.notes.push(ExportNote { text: format!("table {}: {}{why}", t.table, counted(rules, "color rule")), lost: true, tables: true });
            }
        }
        if !out.tables.is_empty() {
            let n = out.tables.len() as u64;
            // For the person who finds it in the file, or sends the file on.
            let keeps = if ods { String::new() } else { format!(". A hidden sheet, {}, keeps {} name, formulas and look for that", crate::xlsx::RECORD_SHEET, either(n, "its", "their")) };
            out.notes.push(ExportNote { text: format!("{} {} a sheet{}{keeps}", counted(n, "table"), either(n, "becomes", "become"), match (ods, n) { (true, _) => "", (_, 1) => " of its own; importing the file here makes it a table again", _ => " each; importing the file here makes them tables again" }), lost: false, tables: true });
        }
        Ok(())
    }

    /// What `ods.rs` does not write, of what the sheets have.
    pub(crate) fn left_out_of_ods(&self, lost: &mut Vec<String>) -> Result<()> {
        let sheets = self.sheets().list();
        for info in &sheets {
            let at = info.index;
            let rules: crate::SheetRules = self.thing(at)?;
            let locks: crate::SheetLocks = self.thing(at)?;
            let page: crate::PageSetup = self.thing(at)?;
            let mut has: Vec<String> = [
                (self.sheet_charts(at)?.len(), "chart"),
                (self.comments(at)?.len(), "comment"),
                (self.images(at)?.len(), "picture"),
                (self.shapes(at)?.len(), "shape"),
                (self.sparkline_list(at)?.len(), "sparkline"),
                (rules.validations.len(), "rule for allowed values"),
                (self.scenarios(at)?.len(), "scenario"),
            ].into_iter().filter(|(n, _)| *n > 0).map(|(n, what)| match what {
                "rule for allowed values" if n > 1 => format!("{} rules for allowed values", grouped(n as u64)),
                what => counted(n as u64, what),
            }).collect();
            if locks != crate::SheetLocks::default() { has.push("locks".into()); }
            if page != crate::PageSetup::default() { has.push("page setup".into()); }
            if !has.is_empty() {
                lost.push(format!("sheet {}: {}", info.name, has.join(", ")));
            }
        }
        let names = self.sheets().names().len() as u64;
        if names > 0 {
            lost.push(format!("{}; a formula that reads one may show an error in the file", counted(names, "named range")));
        }
        Ok(())
    }
}

/// Cells whose threads and note become one thread in an `.xlsx` file.
fn joined_threads(comments: &[crate::CellComment], notes: &[crate::CellNote]) -> u64 {
    let mut threads = std::collections::BTreeMap::<(u32, u32), u32>::new();
    for c in comments.iter().filter(|c| c.parent.is_none()) {
        *threads.entry((c.row, c.column)).or_default() += 1;
    }
    threads.iter().filter(|(at, n)| **n > 1 || notes.iter().any(|x| (x.row, x.column) == **at)).count() as u64
}
