//! Arrow in and out: record batches to a Parquet file (Arrow files a person imports, and what an
//! ADBC driver returns), and a query's result to an Arrow IPC file.
//!
//! The batches go through a table function of a **private in-memory engine** that runs one
//! statement, ours, and may write only the output's directory. The function is never registered
//! on a workbook's engine, so no query can name it. Columns are copied as columns; nothing is
//! turned into rows on the way.

use std::borrow::Cow;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, bail, Context, Result};
use arrow_ipc::reader::{FileReader, StreamReader};
use arrow_ipc::writer::FileWriter;
use duckdb::arrow::array::{Array, ArrayRef, RecordBatch, RecordBatchReader, UInt32Array};
use duckdb::arrow::compute::{can_cast_types, cast_with_options, concat_batches, take, CastOptions};
use duckdb::arrow::datatypes::{DataType, Field, FieldRef, Schema, SchemaRef, TimeUnit};
use duckdb::core::DataChunkHandle;
use duckdb::vtab::arrow::{record_batch_to_duckdb_data_chunk, to_duckdb_logical_type_for_field};
use duckdb::vtab::{BindInfo, InitInfo, TableFunctionInfo, VTab};

use crate::sql::lit;

/// Rows DuckDB takes from a table function at a time.
const VECTOR: usize = 2048;
/// Rows of one record batch in an exported file.
const EXPORT_BATCH: usize = 65_536;

/// Batches from an Arrow file or a driver.
pub type Batches = Box<dyn RecordBatchReader + Send>;

/// What [`to_parquet`] wrote.
#[derive(Debug, Clone, PartialEq)]
pub struct Written {
    pub rows: u64,
    /// `(name, Arrow type)` of each column: names made unique, types as they arrived.
    pub columns: Vec<(String, String)>,
}

// ------------------------------------------------------------------ columns

/// The type a column is handed to DuckDB as. Types it takes no other way, or takes with a loss
/// that would go unseen (an interval's missing values), become the nearest one it does.
fn plain(t: &DataType) -> DataType {
    let child = |f: &FieldRef| Arc::new(Field::new(f.name(), plain(f.data_type()), f.is_nullable()));
    match t {
        DataType::Dictionary(_, v) => plain(v),
        DataType::RunEndEncoded(_, v) => plain(v.data_type()),
        DataType::Null | DataType::Interval(_) | DataType::Duration(_) => DataType::Utf8,
        DataType::Float16 => DataType::Float32,
        DataType::Decimal32(p, s) | DataType::Decimal64(p, s) | DataType::Decimal128(p, s) if *s < 0 => {
            let digits = u32::from(*p) + u32::from(s.unsigned_abs());
            if digits <= 38 { DataType::Decimal128(digits as u8, 0) } else { DataType::Utf8 }
        }
        DataType::Decimal256(p, s) if *p <= 38 && *s >= 0 => DataType::Decimal128(*p, *s),
        DataType::Decimal256(..) => DataType::Utf8,
        DataType::Timestamp(TimeUnit::Second | TimeUnit::Millisecond, None) => DataType::Timestamp(TimeUnit::Microsecond, None),
        DataType::Timestamp(_, Some(tz)) => DataType::Timestamp(TimeUnit::Microsecond, Some(tz.clone())),
        DataType::Time32(_) | DataType::Time64(_) => DataType::Time64(TimeUnit::Microsecond),
        DataType::Date64 => DataType::Date32,
        DataType::List(f) | DataType::ListView(f) | DataType::FixedSizeList(f, _) => DataType::List(child(f)),
        DataType::LargeList(f) | DataType::LargeListView(f) => DataType::LargeList(child(f)),
        DataType::Struct(fields) => DataType::Struct(fields.iter().map(child).collect()),
        DataType::Map(f, sorted) => DataType::Map(child(f), *sorted),
        other => other.clone(),
    }
}

/// Whether two types differ in more than the names and metadata of nested fields.
fn same(a: &DataType, b: &DataType) -> bool {
    a == b || a.equals_datatype(b)
}

/// The schema handed to DuckDB: plain types, every column named, and no two names that differ
/// only by case.
fn plan(schema: &Schema, wanted: fn(&Field) -> Option<DataType>) -> Result<SchemaRef> {
    if schema.fields().is_empty() {
        bail!("there are no columns to read");
    }
    let mut taken: HashSet<String> = HashSet::new();
    let mut fields = Vec::new();
    for (i, f) in schema.fields().iter().enumerate() {
        let base = if f.name().trim().is_empty() { format!("column{}", i + 1) } else { f.name().clone() };
        let mut name = base.clone();
        let mut n = 2;
        while !taken.insert(name.to_lowercase()) {
            name = format!("{base}_{n}");
            n += 1;
        }
        let to = wanted(f).unwrap_or_else(|| plain(f.data_type()));
        if !same(f.data_type(), &to) && !can_cast_types(f.data_type(), &to) {
            bail!("the column {name:?} has the type {}, which cannot be read here", f.data_type());
        }
        // An extension's name (a UUID's, say) belongs to the type it came with.
        let field = if same(f.data_type(), &to) { Field::new(name, f.data_type().clone(), true).with_metadata(f.metadata().clone()) } else { Field::new(name, to, true) };
        to_duckdb_logical_type_for_field(&field).map_err(|e| anyhow!("the column {:?} cannot be read: {e}", field.name()))?;
        fields.push(field);
    }
    Ok(Arc::new(Schema::new(fields)))
}

/// The next rows of one column, as the plan has it.
fn column(from: &ArrayRef, to: &Field) -> Result<ArrayRef> {
    let nested = matches!(from.data_type(), DataType::List(_) | DataType::LargeList(_) | DataType::ListView(_) | DataType::LargeListView(_) | DataType::FixedSizeList(..) | DataType::Struct(_) | DataType::Map(..));
    // A slice of a nested column still holds every value of its batch: keep only these rows'.
    let own = if nested { take(from.as_ref(), &UInt32Array::from_iter_values(0..from.len() as u32), None)? } else { from.clone() };
    if same(own.data_type(), to.data_type()) {
        return Ok(own);
    }
    // A value that does not fit is an error, never a silent blank.
    cast_with_options(&own, to.data_type(), &CastOptions { safe: false, ..Default::default() }).with_context(|| format!("the column {:?}", to.name()))
}

// ------------------------------------------------------------------ into DuckDB

struct Feed {
    schema: SchemaRef,
    state: Mutex<FeedState>,
}

struct FeedState {
    batches: Batches,
    /// The batch being handed over and the rows of it already taken.
    now: Option<(RecordBatch, usize)>,
    left: u64,
    rows: u64,
}

impl Feed {
    /// The next rows, at most [`VECTOR`]; `None` at the end or at the limit.
    fn next(&self) -> Result<Option<RecordBatch>> {
        let mut s = self.state.lock().map_err(|_| anyhow!("the read stopped"))?;
        loop {
            if s.left == 0 {
                return Ok(None);
            }
            if let Some((batch, at)) = s.now.take() {
                let n = (batch.num_rows() - at).min(VECTOR).min(usize::try_from(s.left).unwrap_or(usize::MAX));
                if n > 0 {
                    let columns = batch.columns().iter().zip(self.schema.fields()).map(|(c, f)| column(&c.slice(at, n), f)).collect::<Result<Vec<_>>>()?;
                    s.now = Some((batch, at + n));
                    s.left -= n as u64;
                    s.rows += n as u64;
                    return Ok(Some(RecordBatch::try_new(self.schema.clone(), columns)?));
                }
            }
            match s.batches.next() {
                None => return Ok(None),
                Some(b) => {
                    let b = b?;
                    if b.num_columns() != self.schema.fields().len() {
                        bail!("a batch has other columns than the first");
                    }
                    s.now = Some((b, 0));
                }
            }
        }
    }
}

/// The table function over a [`Feed`] (its extra info).
struct FeedFunction;

type Failure = Box<dyn std::error::Error>;

impl VTab for FeedFunction {
    type InitData = ();
    type BindData = Arc<Feed>;

    fn bind(bind: &BindInfo) -> std::result::Result<Self::BindData, Failure> {
        // Set by `to_parquet` when it registers the function; it lives as long as the function.
        let feed = unsafe { &*bind.get_extra_info::<Arc<Feed>>() }.clone();
        for f in feed.schema.fields() {
            bind.add_result_column(f.name(), to_duckdb_logical_type_for_field(f)?);
        }
        Ok(feed)
    }

    fn init(init: &InitInfo) -> std::result::Result<Self::InitData, Failure> {
        init.set_max_threads(1);
        Ok(())
    }

    fn func(info: &TableFunctionInfo<Self>, output: &mut DataChunkHandle) -> std::result::Result<(), Failure> {
        match info.get_bind_data().next().map_err(|e| format!("{e:#}"))? {
            Some(batch) => record_batch_to_duckdb_data_chunk(&batch, output)?,
            None => output.set_len(0),
        }
        Ok(())
    }
}

/// Write `batches` to `out` as Parquet, at most `limit` rows. `wanted` may name another type for
/// a column than the one it arrives with.
pub fn to_parquet(batches: Batches, out: &Path, limit: Option<u64>, wanted: fn(&Field) -> Option<DataType>) -> Result<Written> {
    let from = batches.schema();
    let schema = plan(&from, wanted)?;
    let columns = schema.fields().iter().zip(from.fields()).map(|(f, was)| (f.name().clone(), was.data_type().to_string())).collect();
    let feed = Arc::new(Feed { schema, state: Mutex::new(FeedState { batches, now: None, left: limit.unwrap_or(u64::MAX), rows: 0 }) });
    let dir = out.parent().ok_or_else(|| anyhow!("no directory"))?;
    let conn = duckdb::Connection::open_in_memory()?;
    conn.execute_batch(&format!(
        "SET threads = 2; SET async_threads = 0; SET allowed_directories = [{}]; SET enable_external_access = false; SET autoinstall_known_extensions = false; SET autoload_known_extensions = false;",
        lit(&dir.to_string_lossy())
    ))?;
    conn.register_table_function_with_extra_info::<FeedFunction, _>("arrow_batches", &feed)?;
    conn.execute_batch(&format!("COPY (SELECT * FROM arrow_batches()) TO {} (FORMAT parquet, COMPRESSION zstd);", lit(&out.to_string_lossy())))?;
    let rows = feed.state.lock().map_err(|_| anyhow!("the read stopped"))?.rows;
    Ok(Written { rows, columns })
}

// ------------------------------------------------------------------ Arrow files

/// Open an Arrow IPC file: the file format (also called Feather, version 2) or the stream format,
/// told apart by how the file starts, not by its name.
pub fn open_file(path: &Path) -> Result<Batches> {
    use std::io::Read;
    let mut start = Vec::new();
    File::open(path)?.take(6).read_to_end(&mut start)?;
    let file = File::open(path)?;
    if start == b"ARROW1" {
        return Ok(Box::new(FileReader::try_new_buffered(file, None)?));
    }
    if start.starts_with(b"FEA1") {
        bail!("this is a Feather version 1 file; save it again as Feather version 2 or as an Arrow file");
    }
    Ok(Box::new(StreamReader::try_new_buffered(file, None)?))
}

/// The most bytes of a file's name that the name of its copy repeats.
const REPEATED: usize = 100;

/// What the copy of a file called `name` is called, before its ending. A long name is cut, so that
/// the copy's fits on every system; the digest keeps two files with the same start apart.
pub(crate) fn copy_stem(name: &OsStr) -> Cow<'_, str> {
    use sha2::{Digest, Sha256};
    let text = name.to_string_lossy();
    if name.to_str().is_some() && text.len() <= REPEATED {
        return text;
    }
    let mut at = text.len().min(REPEATED);
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let digest: String = Sha256::digest(name.as_encoded_bytes())[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{digest}", &text[..at]).into()
}

/// Where the Parquet copy of an Arrow file is kept: beside it, so it goes when the upload goes.
pub fn sidecar(path: &Path) -> PathBuf {
    path.with_file_name(format!("{}.parquet", copy_stem(path.file_name().unwrap_or_default())))
}

/// Make the Parquet copy of an Arrow file that every later step reads (its preview and its
/// import), unless a current one is there. The server calls this in a process of its own first
/// (`arrow_reader`), because the file is a stranger's; the engine then finds the copy.
pub fn parquet_copy(path: &Path) -> Result<PathBuf> {
    let out = sidecar(path);
    let changed = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    if let (Some(copy), Some(file)) = (changed(&out), changed(path)) {
        if copy >= file {
            return Ok(out);
        }
    }
    let part = path.with_file_name(format!("{}.part", out.file_name().unwrap_or_default().to_string_lossy()));
    // A malformed file must not take more than its own import down.
    let done = std::panic::catch_unwind(|| open_file(path).and_then(|b| to_parquet(b, &part, None, |_| None))).unwrap_or_else(|_| Err(anyhow!("the file is damaged")));
    if let Err(e) = done {
        let _ = std::fs::remove_file(&part);
        bail!("The Arrow file could not be read: {}", format!("{e:#}").lines().next().unwrap_or_default());
    }
    std::fs::rename(&part, &out)?;
    Ok(out)
}

/// Write the result of a prepared `SELECT` to `path` as an Arrow IPC file, and return its rows.
/// `path` is the server's own (the engine's directory rules do not see this write).
pub(crate) fn export(stmt: &mut duckdb::Statement<'_>, params: Vec<duckdb::types::Value>, path: &Path) -> Result<u64> {
    let _ = stmt.stream_arrow(duckdb::params_from_iter(params))?;
    let mut writer: Option<FileWriter<_>> = None;
    let mut waiting: Vec<RecordBatch> = Vec::new();
    let (mut rows, mut total) = (0, 0u64);
    loop {
        // `step`, not the stream's iterator: that one panics when a query is cancelled midway.
        let batch = stmt.step()?.map(|s| RecordBatch::from(&s));
        let end = batch.is_none();
        if let Some(b) = batch {
            rows += b.num_rows();
            total += b.num_rows() as u64;
            waiting.push(b);
        }
        if !end && rows < EXPORT_BATCH {
            continue;
        }
        let schema = waiting.first().map(|b| b.schema()).unwrap_or_else(|| stmt.schema());
        if writer.is_none() {
            writer = Some(FileWriter::try_new_buffered(File::create(path)?, &schema)?);
        }
        let w = writer.as_mut().expect("made above");
        if !waiting.is_empty() {
            w.write(&concat_batches(&schema, &waiting)?)?;
        }
        waiting.clear();
        rows = 0;
        if end {
            w.finish()?;
            w.flush()?;
            return Ok(total);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckdb::arrow::array::{DictionaryArray, Int32Array, Int64Array, IntervalDayTimeArray, ListArray, RecordBatchIterator, StringArray, TimestampMillisecondArray};
    use duckdb::arrow::datatypes::{Int32Type, Int64Type};

    fn feed(columns: Vec<(&str, ArrayRef)>) -> Batches {
        let schema = Arc::new(Schema::new(columns.iter().map(|(n, c)| Field::new(*n, c.data_type().clone(), true)).collect::<Vec<_>>()));
        let batch = RecordBatch::try_new(schema.clone(), columns.into_iter().map(|c| c.1).collect()).unwrap();
        Box::new(RecordBatchIterator::new([Ok(batch)], schema))
    }

    fn texts(file: &Path, sql: &str) -> Vec<String> {
        let c = duckdb::Connection::open_in_memory().unwrap();
        let mut s = c.prepare(&sql.replace("$f", &format!("read_parquet({})", lit(&file.to_string_lossy())))).unwrap();
        let r = s.query_map([], |r| r.get::<_, String>(0)).unwrap();
        r.map(|x| x.unwrap()).collect()
    }

    #[test]
    fn batches_become_parquet_with_missing_values_kept() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("o.parquet");
        let n = 5000i64;
        let words: DictionaryArray<Int32Type> = (0..n).map(|i| if i % 7 == 0 { None } else if i % 2 == 0 { Some("even") } else { Some("odd") }).collect();
        let lists = ListArray::from_iter_primitive::<Int64Type, _, _>((0..n).map(|i| (i % 5 != 0).then(|| vec![Some(i), None, Some(i + 1)])));
        let w = to_parquet(
            feed(vec![
                ("id", Arc::new((0..n).collect::<Int64Array>())),
                ("word", Arc::new(words)),
                ("when", Arc::new((0..n).map(|i| (i != 3).then_some(i * 1000)).collect::<TimestampMillisecondArray>())),
                ("list", Arc::new(lists)),
                ("gap", Arc::new((0..n).map(|i| (i != 4).then(|| duckdb::arrow::datatypes::IntervalDayTime::new(1, 0))).collect::<IntervalDayTimeArray>())),
                ("ID", Arc::new((0..n).map(|i| i as i32).collect::<Int32Array>())),
                ("", Arc::new((0..n).map(|_| Some("x")).collect::<StringArray>())),
            ]),
            &out,
            None,
            |_| None,
        )
        .unwrap();
        assert_eq!(w.rows, 5000);
        assert_eq!(w.columns.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["id", "word", "when", "list", "gap", "ID_2", "column7"]);
        assert_eq!(texts(&out, "SELECT concat_ws('|', count(*), sum(id), count(word), count(\"when\"), count(list), count(gap), sum(\"ID_2\")) FROM $f"), ["5000|12497500|4285|4999|4000|4999|12497500"]);
        // Past the first 2,048 rows a list still has its own values.
        assert_eq!(texts(&out, "SELECT CAST(list AS VARCHAR) FROM $f WHERE id = 4999"), ["[4999, NULL, 5000]"]);
        assert_eq!(texts(&out, "SELECT CAST(\"when\" AS VARCHAR) FROM $f WHERE id = 60"), ["1970-01-01 00:01:00"]);
    }

    #[test]
    fn a_read_stops_at_its_limit() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("o.parquet");
        let w = to_parquet(feed(vec![("id", Arc::new((0..5000).collect::<Int64Array>()))]), &out, Some(3000), |_| None).unwrap();
        assert_eq!(w.rows, 3000);
        assert_eq!(texts(&out, "SELECT CAST(max(id) AS VARCHAR) FROM $f"), ["2999"]);
    }

    #[test]
    fn the_kind_of_file_is_read_from_its_start() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.arrow");
        std::fs::write(&p, b"FEA1....").unwrap();
        assert!(parquet_copy(&p).unwrap_err().to_string().contains("version 1"));
        std::fs::write(&p, b"id,name\n1,Ada\n").unwrap();
        assert!(parquet_copy(&p).unwrap_err().to_string().contains("could not be read"));
        std::fs::write(&p, b"ARROW1\0\0 not really").unwrap();
        assert!(parquet_copy(&p).is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "nothing is left beside the file");
    }
}
