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
impl crate::catalog::Shared {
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
/// but projections. Only these are known to keep the rows in their order.
fn is_plain_scan(plan: &str) -> bool {
    read_plain_scan(plan).is_some()
}

/// Read the plan of a plain scan from its first to its last letter; `None` at the first thing that
/// is anything else. Each formula column adds steps inside the last one, hundreds in a wide Table.
/// A JSON reader stops at a fixed depth and would refuse such a plan, so this goes down the steps and
/// up again in two loops.
fn read_plain_scan(plan: &str) -> Option<()> {
    let mut text = PlanText(plan);
    let mut steps = 0;
    text.take("[")?;
    loop {
        for token in ["{", "\"name\"", ":"] {
            text.take(token)?;
        }
        let name = text.word()?;
        for token in [",", "\"children\"", ":", "["] {
            text.take(token)?;
        }
        steps += 1;
        match name.trim() {
            "PROJECTION" => {}
            "SEQ_SCAN" => break,
            _ => return None,
        }
    }
    for _ in 0..steps {
        // A second child has a comma here in place of the bracket.
        for token in ["]", ",", "\"extra_info\"", ":"] {
            text.take(token)?;
        }
        text.pass_object()?;
        text.take("}")?;
    }
    text.take("]")?;
    text.0.trim().is_empty().then_some(())
}

/// What is left to read of a plan.
struct PlanText<'a>(&'a str);

impl<'a> PlanText<'a> {
    /// Go past `token`, which must come next.
    fn take(&mut self, token: &str) -> Option<()> {
        self.0 = self.0.trim_start().strip_prefix(token)?;
        Some(())
    }

    /// The next text in quotes. None of the names that count has an escaped letter.
    fn word(&mut self) -> Option<&'a str> {
        self.take("\"")?;
        let (word, rest) = self.0.split_once('"')?;
        self.0 = rest;
        (!word.contains('\\')).then_some(word)
    }

    /// Go past an object, whatever is in it. Brackets in quotes do not count.
    fn pass_object(&mut self) -> Option<()> {
        self.take("{")?;
        let (mut open, mut quoted, mut escaped) = (1, false, false);
        for (i, c) in self.0.char_indices() {
            match c {
                _ if escaped => escaped = false,
                '\\' if quoted => escaped = true,
                '"' => quoted = !quoted,
                _ if quoted => {}
                '{' | '[' => open += 1,
                '}' | ']' => open -= 1,
                _ => {}
            }
            if open == 0 {
                self.0 = &self.0[i + 1..];
                return Some(());
            }
        }
        None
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
        // As many steps as a Table with hundreds of formula columns has.
        let deep = (0..2_000).fold(scan(), |below, _| step("PROJECTION", &[below]));
        assert!(is_plain_scan(&plan(deep)));
        let join = (0..2_000).fold(step("HASH_JOIN", &[scan(), scan()]), |below, _| step("PROJECTION", &[below]));
        assert!(!is_plain_scan(&plan(join)));
        // What a step says about itself is passed over, brackets and quotes too.
        let info = r#"{"Projections": ["a\"]}", "{[", "\\"], "Table": "ä"}"#;
        assert!(is_plain_scan(&format!(r#"[{{"name": "SEQ_SCAN", "children": [], "extra_info": {info}}}]"#)));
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
            String::new(),
            plan(scan()).trim_end_matches(']').into(),
            format!("{} 1", plan(scan())),
        ] {
            assert!(!is_plain_scan(&other), "{other}");
        }
    }
}
