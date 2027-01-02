//! File import: preview before import, per-column type overrides and errors that say
//! what to change. Readers are DuckDB's own (CSV/TSV, Parquet, JSON); Arrow files are
//! read through a Parquet copy (`arrowio.rs`); `.xlsx` goes to sheets instead (see `sheets.rs`).
//! Rows get their ids in the order of the file: from the Parquet reader's own row numbers where
//! there is memory to read with every thread ([`numbered_select`]), else from a window.

use std::path::Path;

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::model::Kind;
use crate::sql::{ident, lit};

/// Rows shown in an import preview.
pub const PREVIEW_ROWS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Csv,
    Parquet,
    Json,
    /// Arrow IPC, the file format (Feather) or the stream format (`arrowio.rs`).
    Arrow,
}

impl Format {
    pub fn from_path(path: &Path) -> Format {
        let lower = path.to_string_lossy().to_ascii_lowercase();
        let stripped = lower.trim_end_matches(".gz").trim_end_matches(".zst");
        if stripped.ends_with(".parquet") {
            Format::Parquet
        } else if stripped.ends_with(".json") || stripped.ends_with(".jsonl") || stripped.ends_with(".ndjson") {
            Format::Json
        } else if [".arrow", ".arrows", ".feather", ".ipc"].iter().any(|e| lower.ends_with(e)) {
            Format::Arrow
        } else {
            Format::Csv
        }
    }

    fn label(self) -> &'static str {
        match self {
            Format::Csv => "CSV",
            Format::Parquet => "Parquet",
            Format::Json => "JSON",
            Format::Arrow => "Arrow",
        }
    }
}

/// What a person said about how to read a file, where the reader would otherwise work it out.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImportOptions {
    /// CSV: the one character between fields.
    pub delimiter: Option<String>,
    /// CSV: whether the first row holds the column names.
    pub header: Option<bool>,
    /// CSV: one of [`ENCODINGS`].
    pub encoding: Option<String>,
    /// CSV: the mark before the decimals, `.` or `,`.
    pub decimal: Option<String>,
    /// XLSX: the names of the sheets to bring in (all when absent).
    pub sheets: Option<Vec<String>>,
}

/// Text encodings a CSV file can be read as: the ones DuckDB decodes without an extension.
pub const ENCODINGS: &[&str] = &["utf-8", "utf-16", "latin-1"];

impl ImportOptions {
    /// Whether something was said that only a CSV file has.
    fn for_csv(&self) -> bool {
        self.delimiter.is_some() || self.header.is_some() || self.encoding.is_some() || self.decimal.is_some()
    }

    /// Refuse options that do not belong to the file, and values that are not on the lists.
    /// What passes is put into the reader's SQL as literals.
    pub fn check(&self, path: &Path) -> Result<()> {
        if crate::Workbook::is_xlsx(path) {
            if self.for_csv() {
                bail!("the delimiter, header, encoding and decimal mark are for CSV files");
            }
            if self.sheets.as_ref().is_some_and(Vec::is_empty) {
                bail!("choose at least one sheet");
            }
            return Ok(());
        }
        if self.sheets.is_some() {
            bail!("only Excel and OpenDocument files have sheets to choose from");
        }
        if Format::from_path(path) != Format::Csv && self.for_csv() {
            bail!("the delimiter, header, encoding and decimal mark are for CSV files");
        }
        if let Some(d) = &self.delimiter {
            let mut chars = d.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c == '\t' || (c.is_ascii() && !c.is_ascii_control() && !c.is_ascii_alphanumeric() && !matches!(c, '"' | '\'' | '\\')) => {}
                _ => bail!("the delimiter is one character, such as a comma, a semicolon, a tab or |"),
            }
        }
        if let Some(d) = &self.decimal {
            if d != "." && d != "," {
                bail!("the decimal mark is a point or a comma");
            }
            if self.delimiter.as_ref() == Some(d) {
                bail!("the decimal mark and the separator cannot be the same character");
            }
        }
        if let Some(e) = &self.encoding {
            if !ENCODINGS.contains(&e.as_str()) {
                bail!("the encoding is one of {}", ENCODINGS.join(", "));
            }
        }
        Ok(())
    }
}

/// The encoding to try for a file nobody has described yet: `utf-16` for one that starts with
/// its mark; else, once reading it as UTF-8 failed, `latin-1` for a CSV file.
pub fn guess_encoding(path: &Path, failed: bool) -> Option<&'static str> {
    use std::io::Read;
    if Format::from_path(path) != Format::Csv {
        return None;
    }
    let mut start = [0u8; 2];
    let marked = std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut start)).is_ok() && matches!(start, [0xFF, 0xFE] | [0xFE, 0xFF]);
    match (marked, failed) {
        (true, _) => Some("utf-16"),
        (false, true) => Some("latin-1"),
        (false, false) => None,
    }
}

/// How many bytes a compressed CSV or JSON file (gzip or zstd) expands to, or `None` for a file
/// that is not compressed. Nothing is kept, and reading stops soon after `limit` bytes: a larger
/// answer than `limit` means "at least this many".
pub fn expanded_size(path: &Path, limit: u64) -> Result<Option<u64>> {
    use std::io::Read;
    if !matches!(Format::from_path(path), Format::Csv | Format::Json) || crate::Workbook::is_xlsx(path) {
        return Ok(None);
    }
    let mut start = Vec::new();
    std::fs::File::open(path)?.take(4).read_to_end(&mut start)?;
    let name = path.to_string_lossy().to_ascii_lowercase();
    let file = std::io::BufReader::new(std::fs::File::open(path)?);
    let mut data: Box<dyn Read> = if name.ends_with(".gz") || start.starts_with(&[0x1f, 0x8b]) {
        Box::new(flate2::bufread::MultiGzDecoder::new(file))
    } else if name.ends_with(".zst") || start == [0x28, 0xb5, 0x2f, 0xfd] {
        Box::new(zstd::Decoder::with_buffer(file)?)
    } else {
        return Ok(None);
    };
    let (mut buf, mut total) = (vec![0u8; 256 << 10], 0u64);
    while total <= limit {
        match data.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => total += n as u64,
            Err(e) => bail!("the compressed file cannot be read: {e}"),
        }
    }
    Ok(Some(total))
}

/// A user's choice of type for one column.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct ColumnType {
    pub name: String,
    pub sql_type: String,
}

/// One column in an import preview.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct PreviewColumn {
    pub name: String,
    /// The type the column will be imported as (detected, or the override).
    pub sql_type: String,
    pub kind: Kind,
    /// What the reader detected, before overrides.
    pub detected: String,
    /// Values that the chosen type would change without an error: fractions rounded away, a time
    /// cut off a date, zeros before a number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub changes: Option<TypeChanges>,
}

/// How many values of a column a chosen type changes, and the first of them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct TypeChanges {
    pub count: u64,
    /// The rows looked at, when the file has more: the count is of these.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub of_first: Option<u64>,
    /// The first changed value, as the file has it and as it would be kept.
    pub from: String,
    pub to: String,
}

/// Rows of a file that [`changed_values`] reads.
pub const CHECKED_ROWS: u64 = if cfg!(test) { 1_000 } else { 1_000_000 };

/// A query of the values of `column` in `found` (the file as it was detected) that casting to
/// `target` changes: their count, the first as it is and as it would be, and the rows read.
/// None when this cast changes nothing, or refuses what it cannot keep.
pub(crate) fn changed_values(found: &str, column: &str, detected: &str, target: &str) -> Option<String> {
    let (from, to) = (Kind::from_sql_type(detected), Kind::from_sql_type(target));
    let v = ident(column);
    let cast = format!("TRY_CAST({v} AS {target})");
    let differs = match (from, to) {
        (_, Kind::Text) => return None,
        // Text read as numbers: `007` loses its zeros, and `49.5` its fraction.
        (Kind::Text, Kind::Int | Kind::Number) => format!("regexp_matches(trim({v}), '^[+-]?0[0-9]') OR TRY_CAST({cast} AS DOUBLE) IS DISTINCT FROM TRY_CAST({v} AS DOUBLE)"),
        (Kind::Text, Kind::Date) => format!("TRY_CAST({cast} AS TIMESTAMP) IS DISTINCT FROM TRY_CAST({v} AS TIMESTAMP)"),
        (Kind::Text, _) => return None,
        // The day goes.
        (Kind::Datetime, Kind::Time) => "TRUE".into(),
        // Anything else is the same when it comes back the same.
        _ => format!("TRY_CAST({cast} AS {detected}) IS DISTINCT FROM {v}"),
    };
    // What the cast refuses, the import refuses too, and says so.
    Some(format!(
        "SELECT count(*) FILTER (hit AND n <= {CHECKED_ROWS}), (min_by(shown, n) FILTER (hit)), (min_by(kept, n) FILTER (hit)), count(*)
         FROM (SELECT row_number() OVER () AS n, CAST({v} AS VARCHAR) AS shown, CAST({cast} AS VARCHAR) AS kept, ({v} IS NOT NULL AND {cast} IS NOT NULL AND ({differs})) AS hit
               FROM (SELECT {v} FROM ({found}) LIMIT {}))",
        CHECKED_ROWS + 1
    ))
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct FilePreview {
    /// "CSV", "Parquet", "JSON" or "Arrow".
    pub format: String,
    pub suggested_name: String,
    pub columns: Vec<PreviewColumn>,
    /// The first rows, converted as they will be imported.
    #[ts(type = "CellValue[][]")]
    pub rows: Vec<Vec<Value>>,
    /// Types a user can choose from.
    pub type_choices: Vec<String>,
    /// The decimal mark worked out from a CSV file's numbers, when it is a comma and nobody
    /// said so: the preview shows the guess and the person can change it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub guessed_decimal: Option<String>,
}

/// An import failure with enough structure for the UI to offer a fix.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct ImportProblem {
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub line: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub value: Option<String>,
    /// A type that would accept the failing value (always Text for conversion errors).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub suggested_type: Option<String>,
    /// Every value of `column` that its type refuses, not only the first one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub misfits: Option<Misfits>,
}

/// The values of a column that cannot be read as the type chosen for it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct Misfits {
    pub count: u64,
    /// The rows looked at, when the file has more: the count is of these.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub of_first: Option<u64>,
    /// Which of the rows of the preview hold one, from 0.
    pub rows: Vec<u32>,
}

impl std::fmt::Display for ImportProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ImportProblem {}

pub const TYPE_CHOICES: &[&str] =
    &["VARCHAR", "BIGINT", "DOUBLE", "DECIMAL(18,2)", "DECIMAL(38,10)", "BOOLEAN", "DATE", "TIMESTAMP", "TIMESTAMPTZ", "TIME"];

/// Types an override may use: the choices above plus any `DECIMAL(p,s)` and common aliases.
pub fn valid_override_type(t: &str) -> bool {
    let u = t.trim().to_ascii_uppercase();
    if TYPE_CHOICES.contains(&u.as_str()) || ["INTEGER", "HUGEINT", "SMALLINT", "TINYINT", "FLOAT", "TEXT"].contains(&u.as_str()) {
        return true;
    }
    if let Some(args) = u.strip_prefix("DECIMAL(").and_then(|a| a.strip_suffix(')')) {
        let parts: Vec<&str> = args.split(',').map(str::trim).collect();
        if let [p, s] = parts.as_slice() {
            if let (Ok(p), Ok(s)) = (p.parse::<u32>(), s.parse::<u32>()) {
                return (1..=38).contains(&p) && s <= p;
            }
        }
    }
    false
}

/// `SELECT … FROM <reader>` for a file, with overrides applied the right way for each
/// format: CSV types are set in the reader (so `007` read as text stays `007`); other
/// formats are cast after reading.
pub(crate) fn reader_select(path: &Path, overrides: &[ColumnType]) -> Result<String> {
    reader_select_with(path, overrides, &ImportOptions::default())
}

/// [`reader_select`] with what the person said about the file.
pub(crate) fn reader_select_with(path: &Path, overrides: &[ColumnType], options: &ImportOptions) -> Result<String> {
    options.check(path)?;
    for o in overrides {
        if !valid_override_type(&o.sql_type) {
            bail!("{:?} is not a type you can import as", o.sql_type);
        }
    }
    let file = lit(&path.to_string_lossy());
    Ok(match Format::from_path(path) {
        Format::Csv => format!("SELECT * FROM read_csv({})", csv_arguments(path, overrides, options)),
        format => {
            let reader = match format {
                Format::Parquet => format!("read_parquet({file})"),
                Format::Arrow => format!("read_parquet({})", lit(&crate::arrowio::parquet_copy(path)?.to_string_lossy())),
                _ => format!("read_json_auto({file})"),
            };
            cast_select(&reader, overrides)
        }
    })
}

/// Everything `reader` reads, with overrides as casts.
fn cast_select(reader: &str, overrides: &[ColumnType]) -> String {
    if overrides.is_empty() {
        return format!("SELECT * FROM {reader}");
    }
    let casts: Vec<String> = overrides.iter().map(|o| format!("CAST({} AS {}) AS {}", ident(&o.name), o.sql_type, ident(&o.name))).collect();
    format!("SELECT * REPLACE ({}) FROM {reader}", casts.join(", "))
}

/// The column that the Parquet reader adds when asked: the place of each row in its file, from 0.
pub(crate) const FILE_ROW: &str = "file_row_number";

/// [`reader_select_with`] with the column [`FILE_ROW`] as well, for a file whose rows can be
/// numbered by it and read by every thread. `None` when a window must number them: the format has
/// no such numbers, the path stands for several files (each counts from 0), or the file is not one
/// that [`every_thread_can_read`]. The SELECT fails when the file has a column of that name.
pub(crate) fn numbered_select(conn: &duckdb::Connection, path: &Path, overrides: &[ColumnType], options: &ImportOptions) -> Option<String> {
    options.check(path).ok()?;
    let file = match Format::from_path(path) {
        Format::Parquet => path.to_path_buf(),
        Format::Arrow => crate::arrowio::parquet_copy(path).ok()?,
        Format::Csv | Format::Json => return None,
    };
    let file = file.to_string_lossy();
    // The marks by which the engine takes a path for a pattern.
    if file.contains(['*', '?', '[']) {
        return None;
    }
    let file = lit(&file);
    // What cannot be told here is left to the window, and the import itself says what is wrong.
    every_thread_can_read(conn, &file).unwrap_or(false).then(|| cast_select(&format!("read_parquet({file}, {FILE_ROW} = true)"), overrides))
}

/// The part of the memory limit that the row groups being read may take, as one in so many. The
/// rest is for writing the table and for everything else that the workbook does meanwhile.
const READ_SHARE: f64 = 4.0;

/// Whether every thread can read a row group of the Parquet file `file` (a SQL literal) at the same
/// time. A thread holds its row group as it is in the file, and the pages it has unpacked: at most
/// the whole group, as some writers make one page of each column. The largest groups are counted,
/// one for each thread. What the threads write is not counted, because the file does not tell it.
/// Asked before the import: a change that ran out of memory cannot go on, and only a new one can
/// read the file another way (see [`crate::Workbook::import_file_as`]).
///
/// The reader numbers rows only where every column has at least as many values as its row group has
/// rows, and refuses the file otherwise. Without the numbers it asks that of fewer columns, so a
/// file that says anything else is left to the window.
fn every_thread_can_read(conn: &duckdb::Connection, file: &str) -> Result<bool> {
    let (limit, threads): (f64, i64) =
        conn.query_row("SELECT parse_formatted_bytes(current_setting('memory_limit'))::DOUBLE, current_setting('threads')::BIGINT", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let (held, whole): (f64, bool) = conn.query_row(
        &format!(
            "WITH parts AS MATERIALIZED (
               SELECT sum(total_compressed_size::DOUBLE + greatest(total_compressed_size, total_uncompressed_size)::DOUBLE) AS bytes,
                 bool_and(num_values >= row_group_num_rows) AS whole
               FROM parquet_metadata({file}) GROUP BY row_group_id)
             SELECT (SELECT coalesce(sum(bytes), 0)::DOUBLE FROM (SELECT bytes FROM parts ORDER BY bytes DESC LIMIT {threads})),
               (SELECT coalesce(bool_and(whole), true) FROM parts)"
        ),
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(whole && held < limit / READ_SHARE)
}

/// How a CSV file is read, as the arguments of DuckDB's reader (and of its sniffer).
fn csv_arguments(path: &Path, overrides: &[ColumnType], options: &ImportOptions) -> String {
    let types = if overrides.is_empty() {
        String::new()
    } else {
        let pairs: Vec<String> = overrides.iter().map(|o| format!("{}: {}", lit(&o.name), lit(&o.sql_type))).collect();
        format!(", types = {{{}}}", pairs.join(", "))
    };
    // When our own scan settles the delimiter it read the file with standard quoting
    // (`"…"`, `""` inside), so DuckDB is told the same: its sniffer, left to guess the
    // quote, can take `'` (from a value like `"'"`) and then misread the header.
    let delim = settled_delimiter(path, options).map(|d| format!(", delim = {}, quote = '\"', escape = '\"'", lit(&d))).unwrap_or_default();
    let decimal = if comma_decimals(path, options) { ", decimal_separator = ','" } else { "" };
    let header = options.header.map(|h| format!(", header = {h}")).unwrap_or_default();
    let encoding = options.encoding.as_deref().map(|e| format!(", encoding = {}", lit(e))).unwrap_or_default();
    format!("{}, auto_detect = true, sample_size = 100000{delim}{decimal}{header}{encoding}{types}", lit(&path.to_string_lossy()))
}

/// Every value of `column` in a CSV file that cannot be read as `target`, where `value` is one the
/// reader refused. The reader stops at the first, so the column is read as text and each value is
/// tried. `None` when that cannot be told: nothing is said then, rather than a wrong count.
pub(crate) fn misfits(conn: &duckdb::Connection, path: &Path, column: &str, target: &str, value: &str, types: &[ColumnType], options: &ImportOptions) -> Option<Misfits> {
    if Format::from_path(path) != Format::Csv || !valid_override_type(target) {
        return None;
    }
    // The reader settles on one way to write the dates of a file, and takes no other.
    let kind = Kind::from_sql_type(target);
    let sniffed = match kind {
        Kind::Date => Some("DateFormat"),
        Kind::Datetime => Some("TimestampFormat"),
        _ => None,
    };
    let own_format: Option<String> = match sniffed {
        Some(f) => {
            let sql = format!("SELECT CAST({f} AS VARCHAR) FROM sniff_csv({})", csv_arguments(path, types, options));
            conn.query_row(&sql, [], |r| r.get::<_, Option<String>>(0)).ok()?.filter(|f| !f.is_empty() && !f.starts_with("%Y-%m-%d"))
        }
        None => None,
    };
    let numbers = matches!(kind, Kind::Int | Kind::Number) && comma_decimals(path, options);
    let read = |v: &str| match &own_format {
        Some(f) => format!("try_strptime({v}, {})", lit(f)),
        None if numbers => format!("CASE WHEN contains({v}, '.') THEN NULL ELSE TRY_CAST(replace({v}, ',', '.') AS {target}) END"),
        None => format!("TRY_CAST({v} AS {target})"),
    };
    let as_text = [ColumnType { name: column.to_string(), sql_type: "VARCHAR".into() }];
    let sql = format!(
        "SELECT count(*) FILTER (bad AND n <= {CHECKED_ROWS}), coalesce(string_agg(CAST(n - 1 AS VARCHAR), ',' ORDER BY n) FILTER (bad AND n <= {PREVIEW_ROWS}), ''), count(*), any_value({} IS NULL)
         FROM (SELECT row_number() OVER () AS n, (v IS NOT NULL AND {} IS NULL) AS bad FROM (SELECT {} AS v FROM ({}) LIMIT {}))",
        read(&lit(value)),
        read("v"),
        ident(column),
        reader_select_with(path, &as_text, options).ok()?,
        CHECKED_ROWS + 1
    );
    let (count, rows, read, agrees): (i64, String, i64, Option<bool>) = conn.query_row(&sql, [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).ok()?;
    // The value that was refused must be refused here too, or this is not how the reader reads.
    agrees.filter(|a| *a)?;
    Some(Misfits { count: count as u64, of_first: (read as u64 > CHECKED_ROWS).then_some(CHECKED_ROWS), rows: rows.split(',').filter_map(|n| n.parse().ok()).collect() })
}

/// Whether a CSV file's numbers have a decimal comma: chosen, or worked out.
fn comma_decimals(path: &Path, options: &ImportOptions) -> bool {
    Format::from_path(path) == Format::Csv
        && match options.decimal.as_deref() {
            Some(d) => d == ",",
            None => guessed_decimal(path, options).is_some(),
        }
}

/// Rows looked at to tell a column of grouped numbers, as many as the CSV reader looks at.
const SAMPLE_ROWS: usize = 100_000;

/// [`reader_select_with`], reading columns such as `1.234,56` as numbers when the file has a
/// decimal comma. The reader itself takes them as text; its option for a thousands mark would
/// drop every point in any value, and make a number of `24.12.2026`.
pub(crate) fn file_select(db: &crate::reads::Db<'_>, path: &Path, overrides: &[ColumnType], options: &ImportOptions) -> Result<String> {
    if !comma_decimals(path, options) {
        return reader_select_with(path, overrides, options);
    }
    let numeric = |t: &str| {
        let t = t.trim().to_ascii_uppercase();
        ["BIGINT", "DOUBLE", "INTEGER", "HUGEINT", "SMALLINT", "TINYINT", "FLOAT"].contains(&t.as_str()) || t.starts_with("DECIMAL")
    };
    let wanted = |name: &str| overrides.iter().find(|o| o.name == name);
    let detected = db.describe(&reader_select_with(path, &[], options)?)?;
    let texts: Vec<&str> = detected.iter().filter(|c| c.sql_type == "VARCHAR" && wanted(&c.name).is_none_or(|o| numeric(&o.sql_type))).map(|c| c.name.as_str()).collect();
    if texts.is_empty() {
        return reader_select_with(path, overrides, options);
    }
    // As the file writes them: points only between groups of three, no zeros in front.
    const WHOLE: &str = "[+-]?(0|[1-9][0-9]*|[1-9][0-9]{0,2}([.][0-9]{3})+)";
    const GROUPED: &str = "[+-]?[1-9][0-9]{0,2}([.][0-9]{3})+(,[0-9]*)?";
    let looks: Vec<String> = texts
        .iter()
        .map(|c| {
            let v = format!("nullif(trim({}), '')", ident(c));
            format!(
                "coalesce(bool_and({v} IS NULL OR regexp_full_match({v}, {})), false) AND coalesce(bool_or(regexp_full_match({v}, {})), false), coalesce(bool_or(contains({v}, ',')), false) OR coalesce(max(length({v})), 0) > 23",
                lit(&format!("{WHOLE}(,[0-9]*)?")),
                lit(GROUPED)
            )
        })
        .collect();
    let raw: Vec<ColumnType> = overrides.iter().filter(|o| !texts.contains(&o.name.as_str())).cloned().collect();
    let sample = format!("SELECT {} FROM (SELECT * FROM ({}) LIMIT {SAMPLE_ROWS})", looks.join(", "), reader_select_with(path, &raw, options)?);
    let found: Vec<(bool, bool)> = db.conn.query_row(&sample, [], |r| (0..texts.len()).map(|i| Ok((r.get(i * 2)?, r.get(i * 2 + 1)?))).collect())?;
    let grouped: Vec<(&str, bool)> = texts.iter().zip(found).filter(|(_, (yes, _))| *yes).map(|(c, (_, fraction))| (*c, fraction)).collect();
    if grouped.is_empty() {
        return reader_select_with(path, overrides, options);
    }
    let kept: Vec<ColumnType> = overrides.iter().filter(|o| !grouped.iter().any(|(c, _)| *c == o.name)).cloned().collect();
    let numbers: Vec<String> = grouped
        .iter()
        .map(|(c, fraction)| {
            let ty = wanted(c).map(|o| o.sql_type.as_str()).unwrap_or(if *fraction { "DOUBLE" } else { "BIGINT" });
            // A fraction would be rounded away by a whole-number type: that is an error too.
            let whole = !(ty.starts_with("DECIMAL") || ["DOUBLE", "FLOAT"].contains(&ty.to_ascii_uppercase().as_str()) || ty.to_ascii_uppercase().starts_with("DECIMAL"));
            let pattern = if whole { WHOLE.to_string() } else { format!("{WHOLE}(,[0-9]*)?") };
            let v = format!("nullif(trim({}), '')", ident(c));
            let problem = lit(&format!("\" in column \"{c}\" is not a number written like 1.234,56. Import \"{c}\" as text, or fix the value in the file."));
            format!(
                "CASE WHEN {v} IS NULL THEN NULL WHEN regexp_full_match({v}, {}) THEN CAST(rtrim(replace(replace({v}, '.', ''), ',', '.'), '.') AS {ty}) ELSE error('\"' || {v} || {problem}) END AS {}",
                lit(&pattern),
                ident(c)
            )
        })
        .collect();
    Ok(format!("SELECT * REPLACE ({}) FROM ({})", numbers.join(", "), reader_select_with(path, &kept, options)?))
}

/// The delimiter that was chosen, or that the start of the file settles. The scan looks at
/// ASCII marks only, so it can read UTF-8 and Latin-1 alike; in UTF-16 the choice is DuckDB's.
fn settled_delimiter(path: &Path, options: &ImportOptions) -> Option<String> {
    let scans = options.encoding.as_deref() != Some("utf-16");
    options.delimiter.clone().or_else(|| csv_delimiter(path).filter(|_| scans).map(|d| d.to_string()))
}

/// The decimal mark to read a CSV file with when nobody chose one: a comma when its numbers
/// say so ([`decimal_comma`]); `None` leaves the point.
pub(crate) fn guessed_decimal(path: &Path, options: &ImportOptions) -> Option<&'static str> {
    if options.decimal.is_some() || Format::from_path(path) != Format::Csv || options.encoding.as_deref() == Some("utf-16") {
        return None;
    }
    let delimiter = settled_delimiter(path, options)?.chars().next()?;
    decimal_comma(path, delimiter).then_some(",")
}

/// Whether the numbers in the start of a CSV file are written with a decimal comma (`12,5`,
/// or `1.234,56` with points between the thousands). Never for a comma-separated file, nor
/// when a decimal point is in use (`1.234` is no proof of one: in a file with decimal commas
/// it is a thousand), nor when every comma stands before exactly three digits:
/// `1,234` may be a thousand.
fn decimal_comma(path: &Path, delimiter: char) -> bool {
    use std::io::Read;
    if delimiter == ',' {
        return false;
    }
    let mut bytes = Vec::new();
    if std::fs::File::open(path).and_then(|f| f.take(64 * 1024).read_to_end(&mut bytes)).is_err() {
        return false;
    }
    let mut commas = false;
    for line in String::from_utf8_lossy(&bytes).lines() {
        for field in line.split(delimiter) {
            let field = field.trim().trim_matches('"').trim_start_matches(['+', '-']);
            let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
            let split = |mark: char| field.split_once(mark).filter(|(a, b)| digits(a) && digits(b));
            // 1.234,56: groups of three between points, then a comma and the decimals.
            let grouped = field.split_once(',').is_some_and(|(whole, decimals)| {
                let mut groups = whole.split('.');
                groups.next().is_some_and(|g| digits(g) && g.len() <= 3) && whole.contains('.') && groups.all(|g| digits(g) && g.len() == 3) && digits(decimals)
            });
            if split('.').is_some_and(|(whole, rest)| rest.len() != 3 || whole.len() > 3 || whole.starts_with('0')) {
                return false;
            }
            commas |= grouped || split(',').is_some_and(|(_, decimals)| decimals.len() != 3);
        }
    }
    commas
}

/// The delimiter of a CSV file when its start settles it: the one candidate (`,`, `;`, tab,
/// `|`) that splits every complete record of the first 64 KiB into the same number of
/// fields, more than one, reading `"…"` (with `""` inside) as one value. When several do,
/// the one making the most fields wins, then the earlier in that list. `None` leaves the
/// choice to DuckDB's sniffer, which on its own can pick a delimiter that only appears
/// inside quoted values (`1," ","\t"` / `2,"\t;","a"` was read as `;`-separated; found by
/// the CSV fuzz target on 7 November 2026).
fn csv_delimiter(path: &Path) -> Option<char> {
    use std::io::Read;
    const SAMPLE: u64 = 64 * 1024;
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(SAMPLE).read_to_end(&mut bytes).ok()?;
    let truncated = bytes.len() as u64 == SAMPLE;
    let text = String::from_utf8_lossy(&bytes);
    let mut best: Option<(char, usize)> = None;
    for delim in [',', ';', '\t', '|'] {
        let Some(counts) = field_counts(&text, delim, truncated) else { continue };
        let Some(&first) = counts.first() else { continue };
        if first > 1 && counts.iter().all(|&n| n == first) && best.is_none_or(|(_, b)| first > b) {
            best = Some((delim, first));
        }
    }
    best.map(|(d, _)| d)
}

/// Fields per record of `text` split by `delim`, with RFC 4180 quoting; blank lines are
/// skipped. A `truncated` sample leaves out its last record, which may be cut off.
/// `None` when a quoted value is still open at the end of a whole file.
fn field_counts(text: &str, delim: char, truncated: bool) -> Option<Vec<usize>> {
    let mut counts = Vec::new();
    let (mut fields, mut at_field_start, mut in_quotes, mut blank) = (1, true, false, true);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                } else {
                    in_quotes = false;
                }
            }
            continue;
        }
        match c {
            '"' if at_field_start => {
                in_quotes = true;
                at_field_start = false;
                blank = false;
            }
            '\n' | '\r' => {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                if !blank {
                    counts.push(fields);
                }
                (fields, at_field_start, blank) = (1, true, true);
            }
            c if c == delim => {
                fields += 1;
                at_field_start = true;
                blank = false;
            }
            _ => {
                at_field_start = false;
                blank = false;
            }
        }
    }
    if truncated {
        if blank {
            counts.pop();
        }
    } else if in_quotes {
        return None;
    } else if !blank {
        counts.push(fields);
    }
    Some(counts)
}

/// The name of a new table for a file called `file`.
pub(crate) fn suggested_name(file: &str) -> String {
    file.split('.').next().unwrap_or("table").to_string()
}

pub(crate) fn format_label(path: &Path) -> &'static str {
    Format::from_path(path).label()
}

/// Between the folders of a path. Windows takes both, and the rule here is the same everywhere.
const BETWEEN: [char; 2] = ['/', '\\'];

/// What comes after the name on disk of a file, or of its copy in Parquet, at the start of `text`.
fn after_name<'a>(text: &'a str, disk: &str) -> Option<&'a str> {
    text.strip_prefix(disk).or_else(|| text.strip_prefix(&*crate::arrowio::copy_stem(disk.as_ref()))).filter(|_| !disk.is_empty())
}

/// Whether `path` starts at a drive of Windows, as in `C:\data`.
fn has_drive(path: &str) -> bool {
    matches!(path.as_bytes(), [d, b':', b'/' | b'\\', ..] if d.is_ascii_alphabetic())
}

/// What comes after `\\?\` or `\\?\UNC\`, which a resolved path of Windows starts with. Text that
/// does not start so stays, without the separators at its start.
fn plain_start(text: &str) -> &str {
    let bare = text.trim_start_matches(BETWEEN);
    let Some(rest) = bare.strip_prefix('?').filter(|r| bare.len() < text.len() && r.starts_with(BETWEEN)) else { return bare };
    let rest = rest.trim_start_matches(BETWEEN);
    rest.strip_prefix("UNC").filter(|r| r.starts_with(BETWEEN)).map_or(rest, |r| r.trim_start_matches(BETWEEN))
}

/// What comes after `folder` at the start of `text`, when something in the folder is named there.
/// An error can write other separators than the folder was made with, or double them, and with
/// or without `\\?\`; on Windows also other capitals, such as those of the drive.
fn after_folder<'a>(text: &'a str, folder: &str) -> Option<&'a str> {
    let any_capitals = folder.starts_with(r"\\") || has_drive(folder);
    if !has_drive(plain_start(folder)) && folder.starts_with(BETWEEN) != text.starts_with(BETWEEN) {
        return None;
    }
    let mut rest = plain_start(text);
    let mut parts = plain_start(folder).split(BETWEEN).filter(|p| !p.is_empty()).peekable();
    parts.peek()?;
    for part in parts {
        let found = rest.get(..part.len()).filter(|t| *t == part || any_capitals && t.eq_ignore_ascii_case(part))?;
        let after = &rest[found.len()..];
        rest = after.trim_start_matches(BETWEEN);
        if rest.len() == after.len() {
            return None;
        }
    }
    Some(rest)
}

/// `text` without the `folders` that lead to the file called `disk`, which people call `said`.
/// Only looks at its arguments, so that the paths of every system can be tested on each.
///
/// The time grows with the length of `text`, which can be megabytes: an error can quote a value
/// whole. So a run of separators is one step, and never looked through again from its middle.
fn without_folders(text: &str, folders: &[String], disk: &str, said: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        // A path starts here, and not in the middle of a word or of a longer path.
        let starts = !text[..at].ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '-') || BETWEEN.contains(&c));
        let after = match folders.iter().filter(|_| starts).find_map(|f| after_folder(rest, f)) {
            Some(file) => match after_name(file, disk) {
                Some(after) => {
                    out.push_str(said);
                    after
                }
                None => file,
            },
            None => {
                let after = if BETWEEN.contains(&c) { rest.trim_start_matches(BETWEEN) } else { &rest[c.len_utf8()..] };
                out.push_str(&rest[..rest.len() - after.len()]);
                after
            }
        };
        at = text.len() - after.len();
    }
    out
}

/// `text` without the folder of the file at `path`, which people call `said`. The folder is looked
/// for as it is, and not by the marks around it: errors put paths in `"`, in `'` or in nothing,
/// and each of these can stand in a name too.
pub fn without_folder(text: &str, path: &Path, said: &str) -> String {
    let Some(folder) = path.parent().filter(|f| !f.as_os_str().is_empty()) else { return text.to_string() };
    // Resolved too: that is another path where a link or a short name (`RUNNER~1`) leads to it.
    let folders: Vec<String> = [Some(folder.to_path_buf()), folder.canonicalize().ok()].iter().flatten().map(|f| f.to_string_lossy().to_string()).collect();
    without_folders(text, &folders, &path.file_name().unwrap_or_default().to_string_lossy(), said)
}

/// The text with only the names of the files it tells: where the server keeps them is not told.
/// `kept` is the file on disk and the name to say instead; the copy of an Arrow file has more
/// after it. `windows` says whose paths they are: elsewhere `C:\x` and `\\x` are no paths, but
/// can be a person's own value or the name of a column.
fn without_paths(text: &str, kept: Option<(&Path, &str)>, windows: bool) -> String {
    let text = kept.map_or_else(|| text.to_string(), |(path, said)| without_folder(text, path, said));
    let kept = kept.map(|(path, said)| (path.file_name().unwrap_or_default().to_string_lossy(), said));
    // Any other file that is quoted, wherever it is.
    let name = |(i, part): (usize, &str)| match part.rsplit(|c| c == '/' || windows && c == '\\').next() {
        Some(name) if i % 2 == 1 && (part.starts_with('/') || windows && (part.starts_with(r"\\") || has_drive(part))) => {
            kept.as_ref().and_then(|(disk, said)| Some(format!("{said}{}", after_name(name, disk)?))).unwrap_or_else(|| name.to_string())
        }
        _ => part.to_string(),
    };
    text.split('"').enumerate().map(name).collect::<Vec<_>>().join("\"")
}

/// Turn a DuckDB import error into a message that says what to change.
pub fn explain_error(raw: &str) -> ImportProblem {
    explain_error_in::<Path>(raw, None)
}

/// [`explain_error`], with the file on disk that it is about and the name to say instead.
pub(crate) fn explain_error_in<P: AsRef<Path> + ?Sized>(raw: &str, kept: Option<(&P, &str)>) -> ImportProblem {
    let kept = kept.map(|(path, said)| (path.as_ref(), said));
    let line = raw.split("CSV Error on Line: ").nth(1).and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next()).and_then(|n| n.parse().ok());
    let conversion = raw
        .split("Error when converting column \"")
        .nth(1)
        .and_then(|rest| {
            let (column, rest) = rest.split_once("\". Could not convert string \"")?;
            let (value, rest) = rest.split_once("\" to '")?;
            let ty = rest.split('\'').next()?;
            Some((column.to_string(), value.to_string(), ty.to_string()))
        });
    match conversion {
        Some((column, value, ty)) => ImportProblem {
            message: format!(
                "{}\"{value}\" in column \"{column}\" is not {}. Import \"{column}\" as text, or fix the value in the file.",
                line.map(|l| format!("Line {l}: ")).unwrap_or_default(),
                crate::wire::type_words(&ty)
            ),
            line,
            column: Some(column),
            value: Some(value),
            suggested_type: Some("VARCHAR".into()),
            misfits: None,
        },
        None => {
            let first = &without_paths(raw.lines().next().unwrap_or(raw).trim(), kept, cfg!(windows));
            let message = if first.starts_with("INTERRUPT") {
                "Cancelled.".to_string()
            } else if first.contains("No files found") || first.contains("No such file") {
                "The uploaded file could not be found on the server; upload it again.".to_string()
            } else if raw.contains("Invalid Input Error: No magic bytes found") || raw.contains("is not a Parquet file") {
                "This file is not a valid Parquet file.".to_string()
            } else if first.contains("Error when sniffing file") {
                "This is not a table that Alephgrid can read. Choose a CSV, Excel, Parquet, JSON or Arrow file.".to_string()
            } else if raw.contains("Malformed JSON") || raw.contains("JSON") && raw.contains("Invalid Input Error") {
                format!("The JSON could not be read: {first}")
            } else {
                first.to_string()
            };
            ImportProblem { message, line, column: None, value: None, suggested_type: None, misfits: None }
        }
    }
}

/// Stops an import from outside. Interrupting a statement is not enough: an interrupt that
/// lands between two statements is lost, and the import would go on and commit. A stop that is
/// accepted here always wins: the import's change is refused at its commit. Once the import has
/// begun to commit it is too late, and the stop is refused instead.
#[derive(Debug, Default)]
pub struct ImportStop(std::sync::atomic::AtomicU8);

impl ImportStop {
    const RUNNING: u8 = 0;
    const STOPPED: u8 = 1;
    const COMMITTING: u8 = 2;

    fn settle(&self, to: u8) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        match self.0.compare_exchange(Self::RUNNING, to, SeqCst, SeqCst) {
            Ok(_) => true,
            Err(now) => now == to,
        }
    }

    /// Ask the import to stop. True: it will leave nothing behind. False: it is committing or done.
    pub fn stop(&self) -> bool {
        self.settle(Self::STOPPED)
    }

    pub fn stopped(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst) == Self::STOPPED
    }

    /// The import is about to commit: an error when it was stopped.
    pub(crate) fn check_commit(&self) -> Result<()> {
        if self.settle(Self::COMMITTING) { Ok(()) } else { Err(cancelled()) }
    }
}

/// Whether the engine ended an import because it had no memory left, or no temporary space.
pub(crate) fn out_of_memory(e: &anyhow::Error) -> bool {
    e.chain().any(|cause| cause.to_string().starts_with("Out of Memory Error"))
}

/// What a stopped import says.
pub fn cancelled() -> anyhow::Error {
    anyhow!(explain_error("INTERRUPT"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_is_no_table_is_said_without_its_path() {
        let raw = "Invalid Input Error: Error when sniffing file \"/data/.uploads/2408/image.csv\".\nIt was not possible to detect the dialect";
        assert_eq!(explain_error(raw).message, "This is not a table that Alephgrid can read. Choose a CSV, Excel, Parquet, JSON or Arrow file.");
        let raw = "IO Error: Could not read \"/data/.uploads/2408/a b.csv\": the value \"x/y\" is odd";
        assert_eq!(explain_error(raw).message, "IO Error: Could not read \"a b.csv\": the value \"x/y\" is odd");
    }

    #[test]
    fn issue_357_no_mark_around_a_path_is_needed_to_find_it() {
        let (disk, said) = (Path::new("/data/it's/2408/q_4.csv.gz"), "q?'4.csv.gz");
        for (raw, told) in [
            ("Footer length error in file '/data/it's/2408/q_4.csv.gz'", "Footer length error in file 'q?'4.csv.gz'"),
            ("Input is not a GZIP stream: /data/it's/2408/q_4.csv.gz", "Input is not a GZIP stream: q?'4.csv.gz"),
            ("Cannot open \"/data/it's/2408/q_4.csv.gz.parquet.part\"", "Cannot open \"q?'4.csv.gz.parquet.part\""),
            ("two: /data/it's/2408/other.csv and /data/it's/2408/q_4.csv.gz", "two: other.csv and q?'4.csv.gz"),
            ("another folder: /data/it's/24081/q_4.csv.gz", "another folder: /data/it's/24081/q_4.csv.gz"),
            ("no path: q_4.csv.gz", "no path: q_4.csv.gz"),
        ] {
            assert_eq!(without_folder(raw, disk, said), told);
        }
        for (raw, told) in [("in 'data/a.csv'", "in 'b.csv'"), ("in 'metadata/a.csv'", "in 'metadata/a.csv'"), ("in '/x/data/a.csv'", "in '/x/data/a.csv'")] {
            assert_eq!(without_folder(raw, Path::new("data/a.csv"), "b.csv"), told);
        }
        let long = Path::new("/data").join(format!("{}.arrow", "x".repeat(200)));
        let copy = crate::arrowio::sidecar(&long);
        assert_eq!(without_folder(&format!("in '{}'", copy.display()), &long, "long.arrow"), "in 'long.arrow.parquet'");
    }

    /// Windows paths as text, on every system.
    #[test]
    fn issue_357_the_ways_a_windows_path_is_written() {
        let told = |text: &str, folders: &[&str]| without_folders(text, &folders.iter().map(|f| f.to_string()).collect::<Vec<_>>(), "q_4.parquet", "q?4.parquet");
        let ways = |folder: &str| [format!("{folder}\\q_4.parquet"), format!("{folder}\\q_4.parquet").replace('\\', "/"), format!("{folder}\\q_4.parquet").replace('\\', r"\\"), format!("{folder}/q_4.parquet")];
        let plain = r"C:\Users\Ada's PC\data\.uploads\5f00\c9bd";
        let verbatim = format!(r"\\?\{plain}");
        let mixed = r"C:/Users/Ada's PC/data\.uploads\5f00\c9bd";
        for folder in [plain, &verbatim, mixed] {
            for written in [plain, &verbatim, mixed, r"c:\Users\Ada's PC\data\.uploads\5f00\c9bd"].iter().flat_map(|f| ways(f)) {
                for (before, after) in [("Footer length error in file '", "'"), ("Input is not a GZIP stream: ", ""), ("Cannot open \"", ".parquet.part\": Access is denied."), ("{\"error\":\"File '", "' too small\"}")] {
                    assert_eq!(told(&format!("{before}{written}{after}"), &[folder]), format!("{before}q?4.parquet{after}"), "{written} in {folder}");
                }
            }
        }
        // A share, and a short name beside the long one it stands for.
        let share = r"\\server\share\data\c9bd";
        for written in [share, r"\\?\UNC\server\share\data\c9bd"].iter().flat_map(|f| ways(f)) {
            assert_eq!(told(&format!("in '{written}'"), &[share]), "in 'q?4.parquet'", "{written}");
            assert_eq!(told(&format!("in '{written}'"), &[r"\\?\UNC\server\share\data\c9bd"]), "in 'q?4.parquet'", "{written}");
        }
        let both = [r"C:\Users\RUNNER~1\AppData\Local\Temp\c9bd", r"\\?\C:\Users\runneradmin\AppData\Local\Temp\c9bd"];
        for written in both.iter().flat_map(|f| ways(f)) {
            assert_eq!(told(&format!("in '{written}'"), &both), "in 'q?4.parquet'", "{written}");
        }
        for other in [r"in 'C:\Users\Ada's PC\data\.uploads\5f00\c9bd2\q_4.parquet'", r"in 'D:\Users\Ada's PC\data\.uploads\5f00\c9bd\q_4.parquet'", r#"the value "\N""#, "a:b 'x'.csv.gz"] {
            assert_eq!(told(other, &[plain]), other);
        }
        // Quoted files that are not the one that is read.
        let text = r#"in "C:\data\x\a.csv" and "\\?\C:\data\b.csv": the value "\N" is odd"#;
        assert_eq!(without_paths(text, None, true), r#"in "a.csv" and "b.csv": the value "\N" is odd"#);
    }

    /// Elsewhere the same signs are a person's own text, which stays whole.
    #[test]
    fn issue_357_a_value_like_a_windows_path_is_whole_on_other_systems() {
        let kept = Some((Path::new("/data/2408/q_4.parquet"), "q?4.parquet"));
        for text in [r#"the value "C:\Users\ada\x.csv" is odd"#, r#"the column "\\server\share" is odd"#, r#"the value "C:/x/y" is odd"#] {
            assert_eq!(without_paths(text, kept, false), text);
            assert_ne!(without_paths(text, kept, true), text);
        }
        assert_eq!(without_paths(r#"in "/srv/x/a\b.csv""#, kept, false), r#"in "a\b.csv""#);
        assert_eq!(without_paths(r#"in "/data/2408/q_4.parquet": "C:\x""#, kept, false), r#"in "q?4.parquet": "C:\x""#);
    }

    #[test]
    fn issue_357_only_a_whole_path_is_taken_for_the_folder() {
        let folders = ["/data/2408".to_string(), r"C:\data\2408".to_string(), "data/2408".to_string()];
        for text in ["in '/backup/data/2408/q_4.csv'", r"in 'D:\old\data\2408\q_4.csv'", "in '/old.d/data/2408/q_4.csv'", "in 'my-data/2408/q_4.csv'", "in '/x//data/2408/q_4.csv'"] {
            assert_eq!(without_folders(text, &folders, "q_4.csv", "q?4.csv"), text);
        }
        for text in ["/data/2408/q_4.csv", "in:/data/2408/q_4.csv", "in '//data//2408//q_4.csv", "in (data/2408/q_4.csv"] {
            assert!(without_folders(text, &folders, "q_4.csv", "q?4.csv").ends_with("q?4.csv"), "{text}");
        }
        // A relative folder is not the same one at the root.
        assert_eq!(without_folders("in '/data/2408/q_4.csv'", &folders[2..], "q_4.csv", "q?4.csv"), "in '/data/2408/q_4.csv'");
    }

    /// An error can quote a value of many megabytes. Looking through a run again from each of its
    /// signs took 24 s for 200 KB of `/` in an optimised build, and four times that for twice the
    /// length; now each of these takes well under a second in a debug build.
    #[test]
    fn issue_357_a_very_long_message_takes_no_longer_than_its_length() {
        const LONG: usize = 256 << 10;
        let (done, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let folders = ["/data/data/data/2408".to_string(), r"\\?\C:\data\2408".to_string(), "data/data/2408".to_string()];
            for unit in ["/", "\\", "/\\", "?/"] {
                let value = unit.repeat(LONG / unit.len());
                let text = format!("Could not convert string '{value}' to INT64");
                assert_eq!(without_folders(&text, &folders, "q_4.csv", "q?4.csv"), text, "{unit:?}");
            }
            // One long run after each part of a folder.
            let run = "/".repeat(LONG);
            let text = format!("'{run}data{run}data{run}data{run}2408{run}q_4.csv'");
            assert_eq!(without_folders(&text, &folders, "q_4.csv", "q?4.csv"), "'q?4.csv'");
            done.send(()).unwrap();
        });
        wait.recv_timeout(std::time::Duration::from_secs(30)).expect("a long message is cleaned in time");
    }

    /// The ways a Windows path is written: resolved, plain, with `/`, and quoted.
    #[cfg(windows)]
    #[test]
    fn issue_357_a_windows_path_is_found_in_every_spelling() {
        let disk = Path::new(r"\\?\C:\data\2408\q_4.parquet");
        for path in [r"\\?\C:\data\2408\q_4.parquet", r"C:\data\2408\q_4.parquet", "C:/data/2408/q_4.parquet", r"C:\\data\\2408\\q_4.parquet", r"C:/data/2408\q_4.parquet"] {
            assert_eq!(without_folder(&format!("error in file '{path}'"), disk, "q?4.parquet"), "error in file 'q?4.parquet'");
        }
    }

    #[test]
    fn issue_335_an_error_says_the_name_that_was_sent() {
        let raw = "Invalid Input Error: Malformed JSON in file \"/data/.uploads/2408/_con.json\", at byte 3";
        assert_eq!(explain_error_in(raw, Some(("_con.json", "con.json"))).message, "The JSON could not be read: Invalid Input Error: Malformed JSON in file \"con.json\", at byte 3");
        let raw = "IO Error: Could not read \"/data/.uploads/2408/q_4.arrow.parquet\": the value \"q_4.arrow\" is odd";
        assert_eq!(explain_error_in(raw, Some(("q_4.arrow", "q\n4.arrow"))).message, "IO Error: Could not read \"q\n4.arrow.parquet\": the value \"q_4.arrow\" is odd");
    }

    #[test]
    fn csv_delimiter_reads_quoted_values_as_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("d.csv");
        let cases: [(&str, Option<char>); 7] = [
            ("n,c1,c2\n1,\" \",\"\t\"\n2,\"\t;\",\"a\"\n", Some(',')),
            ("a;b;c\r\n1;\"x,y\";3\r\n", Some(';')),
            ("a\tb\n1\t2\n\n", Some('\t')),
            ("a|b\n\"p\nq\"|2\n", Some('|')),
            ("name\nAda\n", None),
            ("a,b\n1,2,3\n", None),
            ("a,b\n\"open,1\n", None),
        ];
        for (text, expected) in cases {
            std::fs::write(&path, text).unwrap();
            assert_eq!(csv_delimiter(&path), expected, "{text:?}");
        }
    }

    #[test]
    fn the_decimal_comma_is_guessed_from_the_numbers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("d.csv");
        let latin = ImportOptions { encoding: Some("latin-1".into()), ..Default::default() };
        let auto = ImportOptions::default();
        let cases: [(&[u8], &ImportOptions, Option<&str>); 10] = [
            (b"name;price\nCoffee;12,5\nTea;7,25\n", &auto, Some(",")),
            (b"name;price\nCaf\xe9;12,5\nTea;7,25\n", &latin, Some(",")),
            (b"name;total\nA;1.234,56\nB;12.000,00\n", &auto, Some(",")),
            (b"name;price\nCoffee;12.5\nTea;7,25\n", &auto, None),
            (b"name;count\nCoffee;1,234\nTea;7,250\n", &auto, None),
            (b"name,price\nCoffee,12\nTea,7\n", &auto, None),
            (b"name;price\nCoffee;12\nTea;7\n", &auto, None),
            (b"name\tprice\nCoffee\t-0,5\n", &auto, Some(",")),
            (b"name;total;sold\nA;1.234,56;1.234\n", &auto, Some(",")),
            (b"name;weight\nA;1.234\nB;2.500\n", &auto, None),
        ];
        for (bytes, options, expected) in cases {
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(guessed_decimal(&path, options), expected, "{:?}", String::from_utf8_lossy(bytes));
        }
        // Said by the person: nothing is guessed.
        std::fs::write(&path, "a;b\n1;2,5\n").unwrap();
        assert_eq!(guessed_decimal(&path, &ImportOptions { decimal: Some(".".into()), ..Default::default() }), None);
    }

    #[test]
    fn options_are_allow_listed_and_belong_to_the_file() {
        let csv = Path::new("a.csv");
        let with = |delimiter: Option<&str>, encoding: Option<&str>| ImportOptions { delimiter: delimiter.map(Into::into), encoding: encoding.map(Into::into), ..Default::default() };
        for d in [",", ";", "\t", "|", "^", ":"] {
            assert!(with(Some(d), None).check(csv).is_ok(), "{d:?}");
        }
        for d in ["", ",,", "'", "\"", "\\", "\n", "a", "1", "é", "', header = true"] {
            assert!(with(Some(d), None).check(csv).is_err(), "{d:?}");
        }
        assert!(with(None, Some("latin-1")).check(csv).is_ok());
        assert!(with(None, Some("utf-7', x = '")).check(csv).is_err());
        assert!(with(Some(","), None).check(Path::new("a.parquet")).is_err());
        assert!(with(Some(","), None).check(Path::new("a.xlsx")).is_err());
        let sheets = |s: &[&str]| ImportOptions { sheets: Some(s.iter().map(|x| x.to_string()).collect()), ..Default::default() };
        assert!(sheets(&["One"]).check(Path::new("a.XLSX")).is_ok());
        assert!(sheets(&[]).check(Path::new("a.xlsx")).is_err());
        assert!(sheets(&["One"]).check(csv).is_err());
    }

    #[test]
    fn explains_conversion_errors() {
        let raw = "Conversion Error: CSV Error on Line: 30002\nOriginal Line: oops,x\nError when converting column \"n\". Could not convert string \"oops\" to 'BIGINT'\nColumn n is being converted as type BIGINT";
        let p = explain_error(raw);
        assert_eq!(p.line, Some(30002));
        assert_eq!(p.column.as_deref(), Some("n"));
        assert_eq!(p.value.as_deref(), Some("oops"));
        assert_eq!(p.suggested_type.as_deref(), Some("VARCHAR"));
        assert_eq!(p.message, "Line 30002: \"oops\" in column \"n\" is not a whole number. Import \"n\" as text, or fix the value in the file.");
        assert_eq!(explain_error("INTERRUPT Error: Interrupted!").message, "Cancelled.");
        let other = explain_error("IO Error: something odd\nmore detail");
        assert_eq!((other.message.as_str(), other.column), ("IO Error: something odd", None));
    }

    #[test]
    fn override_types_are_allow_listed() {
        for ok in ["VARCHAR", "bigint", "DECIMAL(10,2)", "decimal(38, 10)", "TIMESTAMPTZ"] {
            assert!(valid_override_type(ok), "{ok}");
        }
        for bad in ["VARCHAR); DROP TABLE x; --", "DECIMAL(39,2)", "DECIMAL(5,6)", "", "MAP(INT,INT)", "STRUCT(a INT)"] {
            assert!(!valid_override_type(bad), "{bad}");
        }
    }
}
