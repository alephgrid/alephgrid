//! Exports of whole Tables, without a sort where none is needed.
//!
//! An export gives the rows in the Table's order, which is the order of `_rf_ord`. Most Tables lie
//! in that order in the file already, and sorting them again takes time and temporary disk. So an
//! export first asks whether the rows lie in order, and sorts when the answer is not a clear yes.
//!
//! Two things must hold, and each is looked at in the snapshot that is then written:
//!
//! * The engine reads the rows as they are stored and keeps them so ([`Db::keeps_stored_order`]).
//!   Its plan says this: one scan, with nothing above it but projections. A join gives the rows in
//!   any order, so a Table with a lookup or with stored results is sorted.
//! * `_rf_ord` rises from each stored row to the next ([`Db::stored_in_order`]). Every row is read
//!   for this. A row that was inserted between others lies at the end of the file and is found here.
//!
//! The answer is not kept. The next change could make it wrong, and a wrong order has no mark.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Result;
use serde_json::Value;

use crate::catalog::Shared;
use crate::model::ExportFormat;
use crate::reads::Db;
use crate::sql::ident;
use crate::storage::ORD;

/// Tables with fewer rows than this are sorted without a question: the sort costs less than the
/// answer. It is one row group of the file.
const EXPORT_MIN_ROWS: u64 = 122_880;

/// How exports choose their way, for one workbook.
pub(crate) struct ExportWay {
    min_rows: AtomicU64,
    #[cfg(test)]
    last_select: std::sync::Mutex<Option<String>>,
}

impl ExportWay {
    pub(crate) fn new() -> ExportWay {
        ExportWay {
            min_rows: AtomicU64::new(EXPORT_MIN_ROWS),
            #[cfg(test)]
            last_select: Default::default(),
        }
    }
}

#[cfg(test)]
impl Shared {
    /// Look at the order of Tables of at least `rows` rows (tests use small tables).
    pub fn set_export_min_rows(&self, rows: u64) {
        self.exports.min_rows.store(rows, Ordering::Relaxed);
    }

    /// The statement whose rows the last export of a view or a Table wrote.
    pub fn last_export_select(&self) -> Option<String> {
        self.exports.last_select.lock().unwrap().clone()
    }
}

impl Db<'_> {
    /// Write the rows of `plain`, a select over all rows of `table` without an order, in the
    /// Table's order. `key` is the order key as `plain` names it. Called inside the snapshot that
    /// `plain` was made in.
    pub(crate) fn export_in_table_order(&self, table: &str, plain: String, key: &str, path: &Path, format: ExportFormat) -> Result<()> {
        // An error ends the export. To sort after it would start the longest way just when
        // somebody cancelled.
        let select = if self.comes_in_table_order(table, &plain)? { plain } else { format!("{plain} ORDER BY {key}") };
        self.write_export(&select, path, format)
    }

    /// Write the rows of `select` as they come.
    pub(crate) fn write_export(&self, select: &str, path: &Path, format: ExportFormat) -> Result<()> {
        crate::faults::check("export_copy")?;
        #[cfg(test)]
        {
            *self.shared.exports.last_select.lock().unwrap() = Some(select.to_string());
        }
        self.copy_to(select, path, format)
    }

    /// Whether `plain` is sure to give the rows of `table` in the Table's order. The cheap
    /// questions come first; only the last one reads the rows.
    fn comes_in_table_order(&self, table: &str, plain: &str) -> Result<bool> {
        Ok(self.count_rows(table)? >= self.shared.exports.min_rows.load(Ordering::Relaxed)
            && self.keeps_stored_order(plain)?
            && !self.hides_row_numbers(table)?
            && self.stored_in_order(table)?)
    }

    /// Whether the engine gives the rows of `select` in the order they are stored in. A plan that
    /// this does not know counts as no: that costs time and never the order.
    fn keeps_stored_order(&self, select: &str) -> Result<bool> {
        // With this setting off the engine may write rows in any order.
        if !self.conn.query_row("SELECT current_setting('preserve_insertion_order')::BOOLEAN", [], |r| r.get::<_, bool>(0))? {
            return Ok(false);
        }
        let plans: Vec<(String, String)> = self
            .conn
            .prepare(&format!("EXPLAIN (FORMAT json) {select}"))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        Ok(plans.iter().any(|(kind, plan)| kind == "physical_plan" && is_plain_scan(plan)))
    }

    /// Whether a column of `table` is named `rowid`, in any case of letters. It hides the engine's
    /// own row number, which [`Db::stored_in_order`] needs.
    fn hides_row_numbers(&self, table: &str) -> Result<bool> {
        Ok(self.describe(&format!("SELECT * FROM main.{}", ident(table)))?.iter().any(|c| c.name.eq_ignore_ascii_case("rowid")))
    }

    /// Whether `_rf_ord` rises from each stored row of `table` to the next.
    ///
    /// Counted are the rows that do not have both a higher order key and a higher row number than
    /// the row before them. The first row has none before it and always counts, so one is the best
    /// answer, and none for an empty Table. Because the row number is part of the question, it does
    /// not matter in which order the engine reads the rows here: both numbers can rise along all
    /// rows only if the keys rise with the row numbers. A missing key and two equal keys count too.
    /// The count stops at two, so a Table that is out of order early is not read to its end.
    fn stored_in_order(&self, table: &str) -> Result<bool> {
        crate::faults::check("export_proof")?;
        let breaks: i64 = self.conn.query_row(
            &format!(
                "SELECT count(*) FROM (
                     SELECT 1 FROM (
                         SELECT t.{ORD} AS o, t.rowid AS r, lag(t.{ORD}) OVER () AS o_before, lag(t.rowid) OVER () AS r_before
                         FROM main.{} AS t)
                     WHERE NOT coalesce(o > o_before AND r > r_before, false)
                     LIMIT 2)",
                ident(table)
            ),
            [],
            |r| r.get(0),
        )?;
        Ok(breaks <= 1)
    }
}

/// Whether a plan, as the engine writes it in JSON, is one scan of a Table with nothing above it
/// but projections. Only these are known to keep the rows in their order. The JSON reader stops at
/// 128 levels, two for each step, and a sheet formula can take four steps. So a Table with more than
/// about 15 formula columns counts as no and is sorted.
fn is_plain_scan(plan: &str) -> bool {
    let Ok(Value::Array(mut steps)) = serde_json::from_str(plan) else { return false };
    loop {
        let [step] = steps.as_mut_slice() else { return false };
        let Some(Value::Array(below)) = step.get_mut("children").map(Value::take) else { return false };
        match step["name"].as_str().map(str::trim) {
            Some("PROJECTION") => steps = below,
            Some("SEQ_SCAN") => return below.is_empty(),
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_plain_scan;

    fn step(name: &str, below: &[String]) -> String {
        format!(r#"{{"name": "{name}", "children": [{}], "extra_info": {{}}}}"#, below.join(", "))
    }

    #[test]
    fn only_projections_over_one_scan_are_a_plain_scan() {
        let scan = || step("SEQ_SCAN", &[]);
        let plan = |top: String| format!("[{top}]");
        assert!(is_plain_scan(&plan(scan())));
        assert!(is_plain_scan(&plan(step("PROJECTION", &[step("PROJECTION ", &[scan()])]))));
        for other in [
            plan(step("PROJECTION", &[step("HASH_JOIN", &[scan(), scan()])])),
            plan(step("PROJECTION", &[scan(), scan()])),
            plan(step("PROJECTION", &[step("WINDOW", &[scan()])])),
            plan(step("PROJECTION", &[])),
            plan(step("SEQ_SCAN", &[scan()])),
            plan(step("A_NEW_STEP", &[scan()])),
            format!("[{}, {}]", scan(), scan()),
            "[]".into(),
            scan(),
            r#"[{"name": "SEQ_SCAN"}]"#.into(),
            r#"[{"children": []}]"#.into(),
            "no JSON".into(),
        ] {
            assert!(!is_plain_scan(&other), "{other}");
        }
    }
}
