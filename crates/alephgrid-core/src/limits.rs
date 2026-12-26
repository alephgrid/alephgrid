//! Size limits applied before work is done or memory is allocated. Every number a client
//! sends (row counts, column counts, cell lists) is clamped or checked against these, or
//! against the server's own protocol limits (in `alephgrid-server`'s `ws.rs` and `mcp.rs`).

use serde_json::Value;

/// A request exceeded a size limit; the message names the limit.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct TooLarge(pub String);

/// An operation needed more room for temporary files than the engine may use.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct TempSpace(pub String);

/// `e` in plain words when the engine ran into its limit on temporary files; any other error as it
/// is. `what` starts the sentence ("this export").
pub fn temp_space(e: anyhow::Error, what: &str) -> anyhow::Error {
    let text = format!("{e:#}");
    // "Out of Memory Error: failed to offload data block … (31.9 GiB/32.0 GiB used). This limit was
    // set by the 'max_temp_directory_size' setting."
    if !(text.contains("Out of Memory Error") && text.contains("'max_temp_directory_size'")) {
        return e;
    }
    let limit = text.split_once(" used)").and_then(|(before, _)| before.rsplit_once('/')).map(|(_, limit)| limit.trim());
    // Only a size is repeated, never another part of the message.
    let limit = limit.filter(|l| l.split_once(' ').is_some_and(|(n, unit)| n.parse::<f64>().is_ok() && ["bytes", "KiB", "MiB", "GiB", "TiB"].contains(&unit)));
    let limit = limit.map(|l| format!(" ({})", l.replace(".0 ", " "))).unwrap_or_default();
    TempSpace(format!("{what} needs more temporary disk space than the server may use{limit}. Start Alephgrid with a larger --temp-budget, or use fewer rows.")).into()
}

/// Most rows in one fetch.
pub const MAX_FETCH_ROWS: u64 = 5_000;
/// Most cells (rows × columns) in one fetch; wide views get fewer rows.
pub const MAX_FETCH_CELLS: u64 = 250_000;
/// Replies stop adding rows beyond this size (estimated JSON bytes); at least one row is sent.
pub const MAX_REPLY_BYTES: usize = 8 << 20;
/// Most rows a query preview returns.
pub const MAX_QUERY_ROWS: usize = 10_000;
/// Most rows inserted by one request.
pub const MAX_INSERT_ROWS: u64 = 1_000_000;
/// Most cells in one table edit or paste (sheets use the same bound).
pub const MAX_EDIT_CELLS: usize = crate::sheets::MAX_BULK_CELLS;
/// Rows a demo table may have.
pub const MAX_DEMO_ROWS: u64 = 1_000_000_000;
/// Most rows of grouped lookup results (one per distinct key of a looked-up table) kept in
/// the in-memory scratch database, across all of a workbook's lookups. Least recently used
/// lookups are dropped first; a lookup larger than this is evaluated uncached.
pub const LOOKUP_CACHE_ROWS: u64 = 5_000_000;

/// Rows a fetch of `columns` columns may return: at most `requested`, [`MAX_FETCH_ROWS`]
/// and the cell budget.
pub fn fetch_rows(requested: u64, columns: usize) -> u64 {
    requested.min(MAX_FETCH_ROWS).min(MAX_FETCH_CELLS / columns.max(1) as u64).max(requested.min(1))
}

/// Bytes `v` takes in JSON, without allocating the text (strings counted as UTF-8 plus quotes;
/// escapes are not counted, so this is a lower bound for strings with control characters).
pub fn json_size(v: &Value) -> usize {
    match v {
        Value::Null => 4,
        Value::Bool(b) => if *b { 4 } else { 5 },
        Value::Number(n) => n.to_string().len(),
        Value::String(s) => s.len() + 2,
        Value::Array(a) => a.iter().map(json_size).sum::<usize>() + a.len() + 1,
        Value::Object(o) => o.iter().map(|(k, v)| k.len() + 3 + json_size(v)).sum::<usize>() + o.len() + 1,
    }
}

/// Values a header filter lists at most (U.16), and values a list filter may hold.
pub const MAX_COLUMN_VALUES: usize = 1_000;
pub const MAX_FILTER_VALUES: usize = 10_000;

/// Cells one sheet evaluation may read before it stops (SEC.07). Formulas over whole
/// columns read only the used area; this bounds a formula over a huge declared range,
/// or a sheet whose used area was stretched by a value in a far corner.
pub const SHEET_EVALUATION_CELLS: u64 = 20_000_000;

/// Bytes the parts of an imported .xlsx may expand to (SEC.08)…
pub const XLSX_MAX_EXPANDED_BYTES: u64 = 256 << 20;
/// …and at most this many times the file's size (zip bombs), but never less than
/// [`XLSX_MIN_ALLOWANCE`].
pub const XLSX_MAX_RATIO: u64 = 100;
pub const XLSX_MIN_ALLOWANCE: u64 = 16 << 20;
/// Cells an .xlsx import may bring into sheets.
pub const XLSX_MAX_CELLS: usize = 2_000_000;
/// XML elements and attributes the parts of an imported .xlsx may hold in all. The reader builds
/// a tree of each part, many times larger than its text when the elements are tiny. A cell with
/// a formula, a style and a value takes about six.
pub const XLSX_MAX_NODES: usize = 10 * XLSX_MAX_CELLS;

/// The undo log (`steps.rs`) of people: at most this many steps, this many copied table rows and
/// this many sheet cells in all. The steps used longest ago expire first; the newest always stays
/// (SEC.12).
pub const UNDO_STEPS: u64 = 200;
pub const UNDO_ROWS: u64 = 5_000_000;
pub const UNDO_CELLS: u64 = 500_000;
/// What agents' steps may keep, counted apart from people's: an agent never makes a person's
/// step expire. Their oldest steps stay in the log as a line that can no longer be undone.
pub const UNDO_AGENT_STEPS: u64 = 1_000;
pub const UNDO_AGENT_ROWS: u64 = 5_000_000;
pub const UNDO_AGENT_CELLS: u64 = 1_000_000;
/// An agent's change waits for a person when keeping it would take the undo of an agent's step
/// younger than this.
pub const UNDO_AGENT_KEEP_MS: u64 = 24 * 60 * 60 * 1000;
/// The stored size of one step's sheet changes; a larger change cannot be undone.
pub const UNDO_STEP_BYTES: usize = 64 << 20;
/// Values of a deleted column kept to bring it back; a longer column cannot be brought back.
pub const UNDO_COLUMN_ROWS: u64 = 20_000_000;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_limit_on_temporary_files_is_said_in_plain_words() {
        let raw = "writing /srv/data/.exports/x/export: Out of Memory Error: failed to offload data block of size 256.0 KiB (31.9 GiB/32.0 GiB used).\nThis limit was set by the 'max_temp_directory_size' setting.";
        let e = super::temp_space(anyhow::anyhow!(raw), "this export");
        assert!(e.downcast_ref::<super::TempSpace>().is_some());
        assert_eq!(e.to_string(), "this export needs more temporary disk space than the server may use (32 GiB). Start Alephgrid with a larger --temp-budget, or use fewer rows.");
        // A second pass and other errors change nothing.
        assert!(super::temp_space(e, "this").to_string().starts_with("this export needs"));
        assert_eq!(super::temp_space(anyhow::anyhow!("Out of Memory Error: could not allocate block"), "this").to_string(), "Out of Memory Error: could not allocate block");
        // What stands where the size should is not repeated.
        let odd = super::temp_space(anyhow::anyhow!("Out of Memory Error: /srv/secret used) 'max_temp_directory_size'"), "this").to_string();
        assert!(!odd.contains("secret"), "{odd}");
    }

    #[test]
    fn fetch_rows_is_clamped_by_rows_and_cells() {
        assert_eq!(fetch_rows(u64::MAX, 1), MAX_FETCH_ROWS);
        assert_eq!(fetch_rows(100, 10), 100);
        assert_eq!(fetch_rows(5_000, 500), 500);
        assert_eq!(fetch_rows(5_000, 1_000_000), 1, "one row even for absurdly wide views");
        assert_eq!(fetch_rows(0, 10), 0);
        assert_eq!(fetch_rows(10, 0), 10);
    }

    #[test]
    fn json_size_matches_serialization_for_plain_values() {
        for v in [json!(null), json!(true), json!(false), json!(12345), json!(-1.5), json!("héllo"), json!([1, "a", null]), json!({"k": [1, 2]})] {
            assert_eq!(json_size(&v), serde_json::to_string(&v).unwrap().len(), "{v}");
        }
    }
}

