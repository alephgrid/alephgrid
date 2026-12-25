//! Google Sheets (API v4) and Excel online (Microsoft Graph workbook API) as linked sources
//! and change targets (docs/CHANGE_TARGETS.md).
//!
//! * **Connect**: `sheets.googleapis.com` or `graph.microsoft.com` only; one spreadsheet or
//!   workbook per connection, named in its settings. Google accounts and Microsoft accounts
//!   are connected through the server's own OAuth clients (the refresh token is sealed); a
//!   Google service account key works too.
//! * **A linked table is a cell range** on one sheet: its first row is the header (the column
//!   names, which must be filled and distinct), the rows below are the data, and the person
//!   chooses the key column when linking (its values must be filled and distinct). Column
//!   types are inferred: all numbers, all true or false, else text. A range may end at a row
//!   (`A1:F200`) or stay open (`A1:F`). Rows that are empty across the range are skipped.
//! * **Read**: the range's values (unformatted: numbers as numbers). Google Sheets pins a read
//!   by a digest of the values; Excel online by the file's change tag (`cTag`).
//! * **Write-back** ([`SheetsTarget`]): the range is read again just before the write; every
//!   row the change touches is found by its key and compared with its reviewed before-image;
//!   cells that hold formulas are never written. Then one request:
//!   - Google Sheets: one `spreadsheets.batchUpdate` (all its requests apply or none do):
//!     changed cells, new rows below the data, deleted rows removed from the range's columns
//!     only (bottom up), and a marker row in the `_alephgrid` sheet when the spreadsheet has
//!     one, in the same batch (exactly once). Values are written as typed values, never as
//!     text a person typed, so nothing becomes a formula.
//!   - Excel online: one `PATCH` of one rectangle of cells (it applies whole or not at all),
//!     from the first row the change touches to the last; rows below a deleted row move up
//!     inside the rectangle. The file's change tag is read before the check and again right
//!     before the write; if it moved, nothing is written. A marker row goes to the
//!     `_alephgrid` sheet after the write, when the workbook has one (not in the same request).
//!
//!   Neither API has a conditional write: an edit made between the last check and the write
//!   is overwritten. The review page says so.

use std::path::Path;

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

use alephgrid_core::sources::{RowKind, SourceMoved, SourceUnavailable, WritebackRows};
use alephgrid_core::SourceLink;

use super::connectors::{Bearer, Cred, RemoteColumn, RemoteRead, RemoteTable, RowSink};
use super::lake::LakeConfig;
use super::outbound::{self, Http, ValueKind};
use super::postgres::SourceEntry;
use super::targets::{check_reviewed, rows_digest, ChangeTarget, CommitStatus, InDoubt, Intent, TargetCommit, TargetPreview, TargetShape};

/// Most rows one changeset writes back to a spreadsheet.
pub const MAX_ROWS: u64 = 10_000;
/// Cells one Excel online write may rewrite (one rectangle, one request).
pub const MAX_CELLS: usize = 200_000;
/// The sheet that holds markers, when the owner made one.
pub const MARKER_SHEET: &str = "_alephgrid";
/// Rows a spreadsheet range may have.
const MAX_GRID_ROWS: u32 = 1_000_000;
const MOVED_SHOWN: usize = 5;

// ------------------------------------------------------------------ ranges

/// A cell range: columns (0-based) and rows (1-based); `r1` none: open to the last row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub c0: u32,
    pub r0: u32,
    pub c1: u32,
    pub r1: Option<u32>,
}

impl Range {
    pub fn width(&self) -> usize {
        (self.c1 - self.c0 + 1) as usize
    }

    /// `A1:F200`.
    pub fn a1(&self, last: u32) -> String {
        format!("{}{}:{}{}", col_letters(self.c0), self.r0, col_letters(self.c1), self.r1.unwrap_or(last).max(self.r0))
    }
}

/// The column letters of a 0-based column (`0` is `A`, `26` is `AA`).
pub fn col_letters(c: u32) -> String {
    let mut n = c + 1;
    let mut s = Vec::new();
    while n > 0 {
        let r = (n - 1) % 26;
        s.push((b'A' + r as u8) as char);
        n = (n - 1) / 26;
    }
    s.iter().rev().collect()
}

fn cell_ref(s: &str) -> Option<(u32, Option<u32>)> {
    let letters: String = s.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    let digits = &s[letters.len()..];
    if letters.is_empty() || letters.len() > 3 || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let col = letters.to_ascii_uppercase().bytes().fold(0u32, |a, b| a * 26 + (b - b'A' + 1) as u32) - 1;
    let row = if digits.is_empty() { None } else { Some(digits.parse().ok().filter(|r| *r >= 1 && *r <= MAX_GRID_ROWS)?) };
    Some((col, row))
}

/// `A1:F`, `A1:F200` or `B2:H`: a start cell with its row and an end column (an end row is
/// optional). No sheet name: the sheet is the link's schema.
pub fn parse_range(a1: &str) -> Result<Range> {
    let bad = || crate::auth::bad_request(format!("{a1:?} is not a cell range like A1:F or A1:F200 (the first row holds the column names)"));
    let (a, b) = a1.trim().split_once(':').ok_or_else(bad)?;
    let (c0, r0) = cell_ref(a).ok_or_else(bad)?;
    let (c1, r1) = cell_ref(b).ok_or_else(bad)?;
    let r0 = r0.ok_or_else(bad)?;
    if c1 < c0 || r1.is_some_and(|r| r <= r0) || c1 - c0 >= 1000 {
        return Err(bad());
    }
    Ok(Range { c0, r0, c1, r1 })
}

/// A sheet name quoted for A1 notation (`'It''s'!A1:B`).
pub fn quote_sheet(name: &str) -> String {
    format!("'{}'", name.replace('\'', "''"))
}

fn sheet_ok(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 100 || name.contains(['[', ']', '*', '?', '/', '\\', '\n']) {
        bail!(crate::auth::bad_request(format!("{name:?} is not a sheet name")));
    }
    Ok(())
}

// ------------------------------------------------------------------ the grid

/// One data row of a range: its sheet row, values as text (empty cells are NULL), and which
/// cells hold formulas.
#[derive(Debug, Clone, PartialEq)]
pub struct GridRow {
    pub row: u32,
    pub values: Vec<Option<String>>,
    pub formula: Vec<bool>,
}

/// A range as read: the header, the data rows (empty rows skipped), the last data row, the
/// inferred type of each column.
#[derive(Debug, Clone, PartialEq)]
pub struct Grid {
    pub range: Range,
    pub header: Vec<String>,
    pub rows: Vec<GridRow>,
    /// The last sheet row with data in the range (the header row when there is none).
    pub last: u32,
    pub types: Vec<String>,
}

/// A cell's JSON value as text; empty text is NULL.
pub fn cell_text(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        other => Some(other.to_string()),
    }
}

/// Build a grid from a values matrix (rows from the range's first row) and, when known, the
/// formulas matrix of the same cells.
pub fn grid_of(range: Range, values: &[Vec<Value>], formulas: Option<&[Vec<Value>]>) -> Result<Grid> {
    let w = range.width();
    let head = values.first().cloned().unwrap_or_default();
    let mut header = Vec::with_capacity(w);
    for i in 0..w {
        let name = head.get(i).and_then(cell_text).map(|s| s.trim().to_string()).unwrap_or_default();
        if name.is_empty() {
            bail!(crate::auth::bad_request(format!("the header row has no name in column {}; every column of the range needs one", col_letters(range.c0 + i as u32))));
        }
        if header.contains(&name) {
            bail!(crate::auth::bad_request(format!("the header row names {name:?} twice")));
        }
        header.push(name);
    }
    let mut rows = Vec::new();
    let mut kinds: Vec<(bool, bool)> = vec![(true, true); w]; // (all numbers, all booleans)
    let mut last = range.r0;
    for (k, raw) in values.iter().enumerate().skip(1) {
        let row = range.r0 + k as u32;
        if range.r1.is_some_and(|r1| row > r1) {
            break;
        }
        let cells: Vec<Value> = (0..w).map(|i| raw.get(i).cloned().unwrap_or(Value::Null)).collect();
        let vals: Vec<Option<String>> = cells.iter().map(cell_text).collect();
        if vals.iter().all(Option::is_none) {
            continue;
        }
        for (i, c) in cells.iter().enumerate() {
            if cell_text(c).is_some() {
                kinds[i].0 &= c.is_number();
                kinds[i].1 &= c.is_boolean();
            }
        }
        let formula = (0..w).map(|i| formulas.and_then(|f| f.get(k)).and_then(|r| r.get(i)).and_then(|v| v.as_str()).is_some_and(|s| s.starts_with('='))).collect();
        rows.push(GridRow { row, values: vals, formula });
        last = row;
    }
    let types = (0..w)
        .map(|i| {
            let any = rows.iter().any(|r| r.values[i].is_some());
            match kinds[i] {
                (true, _) if any => "number",
                (_, true) if any => "boolean",
                _ => "string",
            }
            .to_string()
        })
        .collect();
    Ok(Grid { range, header, rows, last, types })
}

/// A key value in one spelling per value: numbers as Rust prints them (`1.0` is `1`),
/// true and false in lower case, text as it is.
pub fn norm_key(kind: ValueKind, v: &str) -> String {
    match kind {
        ValueKind::Number => v.trim().parse::<f64>().ok().filter(|f| f.is_finite()).map(|f| format!("{f}")).unwrap_or_else(|| v.to_string()),
        ValueKind::Bool => v.to_ascii_lowercase(),
        _ => v.to_string(),
    }
}

/// How a column of this inferred type compares and is kept.
pub fn kind_of(ty: &str) -> (ValueKind, &'static str) {
    match ty {
        "number" => (ValueKind::Number, "DOUBLE"),
        "boolean" => (ValueKind::Bool, "BOOLEAN"),
        _ => (ValueKind::Text, "VARCHAR"),
    }
}

impl Grid {
    fn table(&self, sheet: &str, a1: &str) -> RemoteTable {
        let columns = self
            .header
            .iter()
            .enumerate()
            .map(|(i, name)| RemoteColumn { name: name.clone(), ty: self.types[i].clone(), key: false, writable: !self.rows.iter().any(|r| r.formula[i]), duck: kind_of(&self.types[i]).1.into() })
            .collect();
        RemoteTable { schema: sheet.into(), table: a1.into(), view: false, columns }
    }

    /// The data rows by key value (`key`: column positions; values compared as the column's
    /// type, so `1` and `1.0` are one key); refused when a key is empty or repeated.
    pub fn by_key(&self, key: &[usize], kinds: &[ValueKind]) -> Result<std::collections::HashMap<Vec<String>, usize>> {
        let mut map = std::collections::HashMap::new();
        for (n, r) in self.rows.iter().enumerate() {
            let k: Option<Vec<String>> = key.iter().map(|&i| r.values[i].as_deref().map(|v| norm_key(kinds.get(i).copied().unwrap_or(ValueKind::Text), v))).collect();
            let Some(k) = k else { bail!(crate::auth::bad_request(format!("row {} has an empty key; every row of a linked range needs a key", r.row))) };
            if map.insert(k.clone(), n).is_some() {
                bail!(crate::auth::bad_request(format!("the key {} appears twice (row {}); keys of a linked range must be distinct", k.join(", "), r.row)));
            }
        }
        Ok(map)
    }

    fn digest(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        for r in &self.rows {
            h.update(r.row.to_le_bytes());
            for v in &r.values {
                match v {
                    None => h.update(b"\x00"),
                    Some(s) => {
                        h.update(b"\x01");
                        h.update((s.len() as u64).to_le_bytes());
                        h.update(s.as_bytes());
                    }
                }
            }
        }
        alephgrid_auth::hex(&h.finalize())
    }
}

// ------------------------------------------------------------------ the APIs

enum Backend {
    Google { spreadsheet: String },
    Excel { drive: String, item: String },
}

/// One spreadsheet (Google Sheets) or workbook (Excel online).
pub struct Client {
    http: Http,
    backend: Backend,
    bearer: Bearer,
}

impl Client {
    pub async fn new(config: &LakeConfig, bearer: Bearer) -> Result<Client> {
        Ok(match config {
            LakeConfig::GoogleSheets { spreadsheet_id, .. } => Client { http: Http::new("sheets.googleapis.com").await?, backend: Backend::Google { spreadsheet: spreadsheet_id.clone() }, bearer },
            LakeConfig::ExcelOnline { drive, item_id, .. } => Client { http: Http::new("graph.microsoft.com").await?, backend: Backend::Excel { drive: drive.clone(), item: item_id.clone() }, bearer },
            _ => bail!("not a spreadsheet connection"),
        })
    }

    fn excel(&self) -> bool {
        matches!(self.backend, Backend::Excel { .. })
    }

    /// `/v1.0/me/drive/items/{item}` or `/v1.0/drives/{drive}/items/{item}`, then `rest`.
    fn graph_url(&self, rest: &[&str]) -> Result<reqwest::Url> {
        let Backend::Excel { drive, item } = &self.backend else { bail!("not Excel") };
        let mut segs: Vec<&str> = if drive == "me" { vec!["v1.0", "me", "drive", "items", item] } else { vec!["v1.0", "drives", drive, "items", item] };
        segs.extend_from_slice(rest);
        self.http.url(&segs)
    }

    fn sheets_url(&self, rest: &[&str]) -> Result<reqwest::Url> {
        let Backend::Google { spreadsheet } = &self.backend else { bail!("not Google Sheets") };
        let mut segs = vec!["v4", "spreadsheets", spreadsheet.as_str()];
        segs.extend_from_slice(rest);
        self.http.url(&segs)
    }

    async fn call(&self, method: reqwest::Method, url: reqwest::Url, body: Option<&Value>, doing: &str) -> Result<(reqwest::StatusCode, Value)> {
        let mut r = self.http.client.request(method, url).bearer_auth(self.bearer.token()?.as_str());
        if let Some(b) = body {
            r = r.json(b);
        }
        let (s, _, v) = outbound::send_json(r, doing).await?;
        Ok((s, v))
    }

    async fn ok(&self, method: reqwest::Method, url: reqwest::Url, body: Option<&Value>, doing: &str) -> Result<Value> {
        let (s, v) = self.call(method, url, body, doing).await?;
        if s.as_u16() == 404 {
            bail!(crate::auth::not_found(format!("{doing}: not found (the spreadsheet, the sheet or the range)")));
        }
        if !s.is_success() {
            return Err(outbound::refused(s, &v, doing, |b| b["error"]["message"].as_str().map(str::to_string)));
        }
        Ok(v)
    }

    /// Google: the sheets with their ids and row counts.
    async fn google_sheets(&self) -> Result<Vec<(String, i64, u32)>> {
        let mut u = self.sheets_url(&[])?;
        u.query_pairs_mut().append_pair("fields", "sheets.properties(sheetId,title,gridProperties(rowCount,columnCount))");
        let v = self.ok(reqwest::Method::GET, u, None, "reading the spreadsheet").await?;
        Ok(v["sheets"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| {
                let p = &s["properties"];
                (p["title"].as_str().unwrap_or("").to_string(), p["sheetId"].as_i64().unwrap_or(0), p["gridProperties"]["rowCount"].as_u64().unwrap_or(0) as u32)
            })
            .collect())
    }

    /// Google: a values matrix of `'sheet'!A1` in `render` (`UNFORMATTED_VALUE` or `FORMULA`).
    async fn google_values(&self, sheet: &str, a1: &str, render: &str) -> Result<Vec<Vec<Value>>> {
        let range = format!("{}!{a1}", quote_sheet(sheet));
        let mut u = self.sheets_url(&["values", &range])?;
        u.query_pairs_mut().append_pair("valueRenderOption", render).append_pair("dateTimeRenderOption", "FORMATTED_STRING").append_pair("majorDimension", "ROWS");
        let v = self.ok(reqwest::Method::GET, u, None, "reading the sheet").await?;
        Ok(v["values"].as_array().into_iter().flatten().map(|r| r.as_array().cloned().unwrap_or_default()).collect())
    }

    /// Excel: the sheet's last used row.
    async fn excel_last_row(&self, sheet: &str) -> Result<u32> {
        let mut u = self.graph_url(&["workbook", "worksheets", sheet, "usedRange(valuesOnly=true)"])?;
        u.query_pairs_mut().append_pair("$select", "address");
        let v = self.ok(reqwest::Method::GET, u, None, "reading the sheet's used range").await?;
        let addr = v["address"].as_str().unwrap_or("");
        let end = addr.rsplit(':').next().unwrap_or(addr);
        Ok(cell_ref(end.rsplit('!').next().unwrap_or(end)).and_then(|(_, r)| r).unwrap_or(1))
    }

    /// Excel: values and formulas of `a1` on `sheet`.
    async fn excel_range(&self, sheet: &str, a1: &str) -> Result<(Vec<Vec<Value>>, Vec<Vec<Value>>)> {
        let mut u = self.graph_url(&["workbook", "worksheets", sheet, &format!("range(address='{a1}')")])?;
        u.query_pairs_mut().append_pair("$select", "values,formulas");
        let v = self.ok(reqwest::Method::GET, u, None, "reading the range").await?;
        let m = |x: &Value| -> Vec<Vec<Value>> { x.as_array().into_iter().flatten().map(|r| r.as_array().cloned().unwrap_or_default()).collect() };
        Ok((m(&v["values"]), m(&v["formulas"])))
    }

    /// Excel: the file's change tag.
    async fn excel_tag(&self) -> Result<String> {
        let mut u = self.graph_url(&[])?;
        u.query_pairs_mut().append_pair("$select", "cTag,eTag");
        let v = self.ok(reqwest::Method::GET, u, None, "reading the workbook's change tag").await?;
        Ok(v["cTag"].as_str().or(v["eTag"].as_str()).unwrap_or("").to_string())
    }

    /// The range now, with formulas when `formulas`.
    pub async fn grid(&self, sheet: &str, a1: &str, formulas: bool) -> Result<Grid> {
        sheet_ok(sheet)?;
        let range = parse_range(a1)?;
        if self.excel() {
            let last = match range.r1 {
                Some(r) => r,
                None => self.excel_last_row(sheet).await?.max(range.r0),
            };
            let (values, f) = self.excel_range(sheet, &range.a1(last)).await?;
            grid_of(range, &values, Some(&f))
        } else {
            let values = self.google_values(sheet, a1, "UNFORMATTED_VALUE").await?;
            let f = if formulas { Some(self.google_values(sheet, a1, "FORMULA").await?) } else { None };
            grid_of(range, &values, f.as_deref())
        }
    }

    pub async fn list(&mut self) -> Result<Vec<SourceEntry>> {
        let mut out = Vec::new();
        if self.excel() {
            let v = self.ok(reqwest::Method::GET, self.graph_url(&["workbook", "worksheets"])?, None, "listing the workbook's sheets").await?;
            for s in v["value"].as_array().into_iter().flatten().take(50) {
                let name = s["name"].as_str().unwrap_or("").to_string();
                if name == MARKER_SHEET {
                    continue;
                }
                let mut u = self.graph_url(&["workbook", "worksheets", &name, "usedRange(valuesOnly=true)"])?;
                u.query_pairs_mut().append_pair("$select", "address,rowCount");
                let used = self.ok(reqwest::Method::GET, u, None, "reading a sheet's used range").await.unwrap_or(Value::Null);
                let addr = used["address"].as_str().unwrap_or("A1:A1");
                let local = addr.rsplit('!').next().unwrap_or(addr);
                let (start, end) = local.split_once(':').unwrap_or((local, local));
                let end_col: String = end.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
                out.push(SourceEntry { schema: name, table: format!("{start}:{end_col}"), kind: "range".into(), key: vec![], estimated_rows: used["rowCount"].as_i64().map(|n| n - 1).unwrap_or(-1) });
            }
        } else {
            for (title, _, rows) in self.google_sheets().await?.into_iter().take(50) {
                if title == MARKER_SHEET {
                    continue;
                }
                let head = self.google_values(&title, "1:1", "UNFORMATTED_VALUE").await.unwrap_or_default();
                let width = head.first().map(|r| r.iter().take_while(|c| cell_text(c).is_some()).count()).unwrap_or(0).max(1) as u32;
                out.push(SourceEntry { schema: title, table: format!("A1:{}", col_letters(width - 1)), kind: "range".into(), key: vec![], estimated_rows: rows as i64 - 1 });
            }
        }
        Ok(out)
    }

    pub async fn describe(&mut self, sheet: &str, a1: &str) -> Result<RemoteTable> {
        let g = self.grid(sheet, a1, true).await?;
        Ok(g.table(sheet, a1))
    }

    pub async fn read(&mut self, t: &RemoteTable, out: &Path) -> Result<RemoteRead> {
        let g = self.grid(&t.schema, &t.table, false).await?;
        let key = t.key();
        if !key.is_empty() {
            g.by_key(&key, &t.columns.iter().map(|c| kind_of(&c.ty).0).collect::<Vec<_>>())?;
        }
        let ndjson = out.with_extension("ndjson");
        let mut sink = RowSink::create(&ndjson, g.header.len())?;
        for r in &g.rows {
            sink.push(&r.values)?;
        }
        let rows = super::connectors::finish_read(sink, &ndjson, out, &t.columns).await?;
        let (snapshot, replay) = if self.excel() {
            let tag = self.excel_tag().await.unwrap_or_default();
            (format!("ctag:{tag}"), "an Excel online read is pinned by the file's change tag; the file's version history may hold it".to_string())
        } else {
            (format!("sha256:{}", g.digest()), "a Google Sheets read is pinned by a digest of the values; the spreadsheet's version history may hold it".to_string())
        };
        Ok(RemoteRead { rows, source_rows: g.rows.len() as u64, snapshot, high_water: None, replay })
    }
}

// ------------------------------------------------------------------ the write

/// A text value as the typed cell value written (never parsed, so never a formula).
pub fn google_cell(v: Option<&str>, kind: ValueKind) -> Value {
    match v {
        None => json!({}),
        Some(s) => match kind {
            ValueKind::Number => match s.trim().parse::<f64>() {
                Ok(f) if f.is_finite() => json!({ "userEnteredValue": { "numberValue": f } }),
                _ => json!({ "userEnteredValue": { "stringValue": s } }),
            },
            ValueKind::Bool if s.eq_ignore_ascii_case("true") || s.eq_ignore_ascii_case("false") => json!({ "userEnteredValue": { "boolValue": s.eq_ignore_ascii_case("true") } }),
            _ => json!({ "userEnteredValue": { "stringValue": s } }),
        },
    }
}

/// Whether Excel may read `s` as a formula when it is written: Microsoft documents `=`, `+` and
/// `-` in front for a range's values and formulas; `@` starts one when it is typed.
fn reads_as_formula(s: &str) -> bool {
    s.starts_with(['=', '+', '-', '@'])
}

/// A text value as an Excel cell value; text that Excel would read as a formula is refused.
pub fn excel_cell(v: Option<&str>, kind: ValueKind) -> Result<Value> {
    Ok(match v {
        None => json!(""),
        Some(s) => match kind {
            ValueKind::Number => match s.trim().parse::<f64>() {
                Ok(f) if f.is_finite() => json!(f),
                _ => excel_text(s)?,
            },
            ValueKind::Bool if s.eq_ignore_ascii_case("true") || s.eq_ignore_ascii_case("false") => json!(s.eq_ignore_ascii_case("true")),
            _ => excel_text(s)?,
        },
    })
}

/// Whether `s` is a phone number as people write it with a country code: `+`, then 7 to 15 digits
/// that do not start with 0, with nothing between them but single spaces, dots, hyphens and one
/// pair of parentheses. No letter, no other sign and no second `+`.
fn is_phone(s: &str) -> bool {
    let Some(rest) = s.strip_prefix('+') else { return false };
    let digits = rest.chars().filter(char::is_ascii_digit).count();
    let mark = |c: char| matches!(c, ' ' | '.' | '-');
    let chars: Vec<char> = rest.chars().collect();
    (7..=15).contains(&digits)
        && matches!(chars[0], '1'..='9')
        && chars.last().is_some_and(char::is_ascii_digit)
        && chars.iter().all(|&c| c.is_ascii_digit() || mark(c) || matches!(c, '(' | ')'))
        && !chars.windows(2).any(|w| mark(w[0]) && mark(w[1]))
        && match (rest.find('('), rest.find(')')) {
            (None, None) => true,
            (Some(open), Some(close)) => open < close && rest.matches(['(', ')']).count() == 2,
            _ => false,
        }
}

fn excel_text(s: &str) -> Result<Value> {
    if is_phone(s) {
        // The apostrophe in front says "this is text" to Excel and is not part of the text: it
        // keeps the plus, and nothing after it is ever worked out.
        return Ok(json!(format!("'{s}")));
    }
    if reads_as_formula(s) {
        bail!(crate::auth::bad_request(format!("{s:?} starts with {}, which Excel online would read as a formula; write-back never writes formulas", &s[..1])));
    }
    Ok(json!(s))
}

/// What one checked write does to the range.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// `(sheet row, column, new value)` of each changed cell.
    pub cells: Vec<(u32, usize, Option<String>)>,
    /// New rows, in order, written below the last data row.
    pub inserts: Vec<Vec<Option<String>>>,
    /// Sheet rows to remove, highest first.
    pub deletes: Vec<u32>,
}

/// Check `rows` against the range as it is now and plan the write: each touched row found by
/// its key with exactly its before-image, new keys absent, no formula overwritten. `Err` with
/// [`SourceMoved`] names the keys that moved.
pub fn plan(g: &Grid, rows: &WritebackRows, kinds: &[ValueKind]) -> Result<Plan> {
    let key = rows.key.clone();
    let index = g.by_key(&key, kinds).map_err(|e| anyhow!(SourceMoved(format!("{e:#}. Nothing was written, there or here."))))?;
    let key_of = |image: &[Option<String>]| -> Option<Vec<String>> { key.iter().map(|&k| image.get(k).cloned().flatten().map(|v| norm_key(kinds.get(k).copied().unwrap_or(ValueKind::Text), &v))).collect() };
    let mut cells = Vec::new();
    let mut inserts = Vec::new();
    let mut deletes = Vec::new();
    let mut moved: Vec<String> = Vec::new();
    for r in &rows.rows {
        let image = if r.kind == RowKind::Insert { &r.after } else { &r.before };
        let k = key_of(image).unwrap_or_default();
        let found = index.get(&k).map(|&n| &g.rows[n]);
        match (r.kind, found) {
            (RowKind::Insert, None) => inserts.push(r.after.clone()),
            (RowKind::Insert, Some(_)) => moved.push(k.join(", ")),
            (_, None) => moved.push(k.join(", ")),
            (_, Some(cur)) => {
                let same = (0..kinds.len()).all(|i| outbound::same_value(kinds[i], r.before.get(i).and_then(|v| v.as_deref()), cur.values.get(i).and_then(|v| v.as_deref()), true));
                if !same {
                    moved.push(k.join(", "));
                    continue;
                }
                if r.kind == RowKind::Delete {
                    if let Some(i) = cur.formula.iter().position(|f| *f) {
                        bail!(crate::auth::bad_request(format!("row {} holds a formula in {}; write-back never removes formulas", cur.row, g.header[i])));
                    }
                    deletes.push(cur.row);
                } else {
                    for (i, &kind) in kinds.iter().enumerate() {
                        if !outbound::same_value(kind, r.before.get(i).and_then(|v| v.as_deref()), r.after.get(i).and_then(|v| v.as_deref()), true) {
                            if cur.formula[i] {
                                bail!(crate::auth::bad_request(format!("{} in row {} is a formula; write-back never overwrites formulas", g.header[i], cur.row)));
                            }
                            cells.push((cur.row, i, r.after.get(i).cloned().flatten()));
                        }
                    }
                }
            }
        }
    }
    if !moved.is_empty() {
        let shown: Vec<String> = moved.iter().take(MOVED_SHOWN).cloned().collect();
        bail!(SourceMoved(format!(
            "The sheet moved since this change was reviewed: rows changed, went, or a new row's key is taken (key {}{}). Nothing was written, there or here. Refresh the table and ask for the change again.",
            shown.join("; "),
            if moved.len() > MOVED_SHOWN { " and more" } else { "" }
        )));
    }
    if let Some(r1) = g.range.r1 {
        if g.last + inserts.len() as u32 > r1 {
            bail!(crate::auth::bad_request(format!("the linked range ends at row {r1}; there is no room for {} new rows. Link a range that stays open (like A1:F)", inserts.len())));
        }
    }
    deletes.sort_unstable_by(|a, b| b.cmp(a));
    Ok(Plan { cells, inserts, deletes })
}

/// The Google Sheets `batchUpdate` of a plan (marker row first, changed cells, new rows,
/// deletes bottom up), all in one request.
pub fn google_requests(g: &Grid, p: &Plan, kinds: &[ValueKind], sheet_id: i64, grid_rows: u32, marker: Option<(i64, Vec<String>)>) -> Value {
    let mut reqs = Vec::new();
    if let Some((mid, cells)) = marker {
        reqs.push(json!({ "appendCells": { "sheetId": mid, "rows": [{ "values": cells.iter().map(|c| json!({ "userEnteredValue": { "stringValue": c } })).collect::<Vec<_>>() }], "fields": "userEnteredValue" } }));
    }
    let c0 = g.range.c0 as usize;
    for (row, col, v) in &p.cells {
        reqs.push(json!({ "updateCells": {
            "range": { "sheetId": sheet_id, "startRowIndex": row - 1, "endRowIndex": row, "startColumnIndex": c0 + col, "endColumnIndex": c0 + col + 1 },
            "rows": [{ "values": [google_cell(v.as_deref(), kinds[*col])] }], "fields": "userEnteredValue" } }));
    }
    if !p.inserts.is_empty() {
        let start = g.last; // 0-based index of the row after the last data row
        let end = start + p.inserts.len() as u32;
        if end > grid_rows {
            reqs.push(json!({ "appendDimension": { "sheetId": sheet_id, "dimension": "ROWS", "length": end - grid_rows } }));
        }
        let rows: Vec<Value> = p.inserts.iter().map(|r| json!({ "values": (0..kinds.len()).map(|i| google_cell(r.get(i).and_then(|v| v.as_deref()), kinds[i])).collect::<Vec<_>>() })).collect();
        reqs.push(json!({ "updateCells": { "range": { "sheetId": sheet_id, "startRowIndex": start, "endRowIndex": end, "startColumnIndex": c0, "endColumnIndex": c0 + kinds.len() }, "rows": rows, "fields": "userEnteredValue" } }));
    }
    for row in &p.deletes {
        reqs.push(json!({ "deleteRange": { "range": { "sheetId": sheet_id, "startRowIndex": row - 1, "endRowIndex": row, "startColumnIndex": c0, "endColumnIndex": c0 + kinds.len() }, "shiftDimension": "ROWS" } }));
    }
    json!({ "requests": reqs, "includeSpreadsheetInResponse": false })
}

/// The Excel online rectangle of a plan: the first sheet row it writes and the cells (as
/// `formulas`, so formulas left in place keep theirs). Rows below a deleted row move up inside
/// the rectangle; a formula in a row that would move refuses the write.
pub fn excel_rectangle(g: &Grid, p: &Plan, kinds: &[ValueKind], formulas_now: &std::collections::HashMap<u32, Vec<Value>>) -> Result<(u32, Vec<Vec<Value>>)> {
    let w = kinds.len();
    // The sheet's rows from the first touched row down to the last data row, as they are.
    let touched: Vec<u32> = p.cells.iter().map(|c| c.0).chain(p.deletes.iter().copied()).collect();
    let first = touched.iter().copied().min().unwrap_or(g.last + 1).min(if p.inserts.is_empty() { u32::MAX } else { g.last + 1 });
    let last_after = if p.deletes.is_empty() { touched.iter().copied().max().unwrap_or(0).max(if p.inserts.is_empty() { 0 } else { g.last + p.inserts.len() as u32 }) } else { g.last + p.inserts.len() as u32 };
    let span_end = last_after.max(if p.deletes.is_empty() { 0 } else { g.last });
    let height = (span_end + 1).saturating_sub(first) as usize;
    if height * w > MAX_CELLS {
        bail!(crate::auth::bad_request(format!("this change rewrites {} cells of the sheet in one rectangle; Excel online write-back takes at most {MAX_CELLS}. Split it", height * w)));
    }
    let by_row: std::collections::HashMap<u32, &GridRow> = g.rows.iter().map(|r| (r.row, r)).collect();
    // The rows as they will be, top to bottom, from `first`.
    let mut out: Vec<Vec<Value>> = Vec::with_capacity(height);
    let mut moved_any = false;
    for row in first..=g.last.max(first.saturating_sub(1)) {
        if row < first || row > g.last {
            continue;
        }
        if p.deletes.contains(&row) {
            moved_any = true;
            continue;
        }
        let cur = by_row.get(&row);
        let mut cells = Vec::with_capacity(w);
        for (i, &kind) in kinds.iter().enumerate() {
            let changed = p.cells.iter().find(|c| c.0 == row && c.1 == i);
            let v = match changed {
                Some((_, _, nv)) => excel_cell(nv.as_deref(), kind)?,
                None => {
                    let f = formulas_now.get(&row).and_then(|r| r.get(i)).cloned().unwrap_or(Value::Null);
                    if cur.is_some_and(|c| c.formula[i]) && moved_any {
                        bail!(crate::auth::bad_request(format!("row {row} holds a formula in {} and would move up; write-back never moves formulas", g.header[i])));
                    }
                    match f {
                        Value::Null => cur.map(|c| excel_cell(c.values[i].as_deref(), kind)).transpose()?.unwrap_or(json!("")),
                        // Text that is there already and looks like a formula: written again, it
                        // could become one. Null leaves a cell as it is.
                        Value::String(t) if cur.is_some_and(|c| !c.formula[i]) && reads_as_formula(&t) => {
                            // A row that moves up takes its own text along: Null there would
                            // keep the text of the row that stood in that place before.
                            if moved_any { excel_text(&t)? } else { Value::Null }
                        }
                        other => other,
                    }
                }
            };
            cells.push(v);
        }
        out.push(cells);
    }
    for r in &p.inserts {
        out.push((0..w).map(|i| excel_cell(r.get(i).and_then(|v| v.as_deref()), kinds[i])).collect::<Result<Vec<_>>>()?);
    }
    while out.len() < height {
        out.push(vec![json!(""); w]);
    }
    out.truncate(height);
    Ok((first, out))
}

/// A refused write: in doubt when the service may have carried it out (a server error).
fn in_doubt(e: anyhow::Error, commit_id: &str) -> anyhow::Error {
    if outbound::maybe_sent(&e) { e.context(InDoubt(commit_id.to_string())) } else { e }
}

/// A linked cell range as a [`ChangeTarget`].
pub struct SheetsTarget {
    cred: Cred,
    link: SourceLink,
    client: Option<Client>,
}

impl SheetsTarget {
    pub fn new(cred: Cred, link: SourceLink, _local_types: Vec<String>) -> SheetsTarget {
        SheetsTarget { cred, link, client: None }
    }

    async fn client(&mut self) -> Result<&mut Client> {
        if self.client.is_none() {
            let bearer = self.cred.bearer().await?;
            self.client = Some(Client::new(&self.cred.config, bearer).await?);
        }
        self.client.as_mut().ok_or_else(|| anyhow!("no client"))
    }

    fn kinds(&self) -> Vec<ValueKind> {
        self.link.columns.iter().map(|c| kind_of(&c.source_type).0).collect()
    }

    /// The range now, checked against the link's header.
    async fn grid(&mut self) -> Result<Grid> {
        let (sheet, a1) = (self.link.schema.clone(), self.link.source_table.clone());
        let g = self.client().await?.grid(&sheet, &a1, true).await?;
        let then: Vec<&str> = self.link.columns.iter().map(|c| c.source.as_str()).collect();
        if g.header.iter().map(String::as_str).collect::<Vec<_>>() != then {
            bail!(crate::auth::bad_request(format!("the header row of {} changed since it was linked; link the range again", self.link.qualified())));
        }
        Ok(g)
    }

    /// The marker rows of the `_alephgrid` sheet: `(workbook, changeset, attempt)`, if the
    /// sheet exists.
    async fn markers(&mut self) -> Result<Option<Vec<(String, String, String)>>> {
        let c = self.client().await?;
        let values = if c.excel() {
            let last = match c.excel_last_row(MARKER_SHEET).await {
                Ok(l) => l,
                Err(_) => return Ok(None),
            };
            c.excel_range(MARKER_SHEET, &format!("A1:C{}", last.max(1))).await?.0
        } else {
            if !c.google_sheets().await?.iter().any(|s| s.0 == MARKER_SHEET) {
                return Ok(None);
            }
            c.google_values(MARKER_SHEET, "A1:C", "UNFORMATTED_VALUE").await?
        };
        Ok(Some(values.iter().map(|r| (0..3).map(|i| r.get(i).and_then(cell_text).unwrap_or_default()).collect::<Vec<_>>()).map(|v| (v[0].clone(), v[1].clone(), v[2].clone())).collect()))
    }
}

impl ChangeTarget for SheetsTarget {
    fn kind(&self) -> &'static str {
        match self.cred.config {
            LakeConfig::ExcelOnline { .. } => "excel_online",
            _ => "google_sheets",
        }
    }

    async fn describe(&mut self) -> Result<TargetShape> {
        let g = self.grid().await?;
        let key: Vec<bool> = self.link.columns.iter().map(|c| c.key).collect();
        Ok(TargetShape { columns: g.header.iter().enumerate().map(|(i, h)| (h.clone(), g.types[i].clone(), key.get(i).copied().unwrap_or(false))).collect(), snapshot: Some(format!("sha256:{}", g.digest())) })
    }

    async fn preview(&mut self, rows: &WritebackRows) -> Result<TargetPreview> {
        let digest = rows_digest(rows);
        let g = self.grid().await?;
        let kinds = self.kinds();
        let mut moved = Vec::new();
        for (i, r) in rows.rows.iter().enumerate() {
            let one = WritebackRows { table: rows.table.clone(), columns: rows.columns.clone(), key: rows.key.clone(), rows: vec![r.clone()] };
            if let Err(e) = plan(&g, &one, &kinds) {
                if e.downcast_ref::<SourceMoved>().is_some() {
                    moved.push(i);
                }
            }
        }
        Ok(TargetPreview { digest, moved, checked: rows.rows.len() })
    }

    async fn applied(&mut self, workbook: &str, changeset: &str) -> Result<Option<String>> {
        Ok(self.markers().await?.and_then(|m| m.into_iter().find(|(w, c, _)| w == workbook && c == changeset).map(|(_, _, a)| format!("sheet:{a}"))))
    }

    async fn status(&mut self, commit_id: &str) -> Result<CommitStatus> {
        let Some(attempt) = commit_id.strip_prefix("sheet:").filter(|a| !a.is_empty()) else { return Ok(CommitStatus::Unknown) };
        let excel = self.client().await?.excel();
        Ok(match self.markers().await? {
            Some(m) if m.iter().any(|(_, _, a)| a == attempt) => CommitStatus::Committed,
            // Google writes the marker in the same batch: no marker, nothing committed. Excel
            // writes it after the data, so its absence proves nothing.
            Some(_) if !excel => CommitStatus::Aborted,
            _ => CommitStatus::Unknown,
        })
    }

    async fn apply(&mut self, rows: &WritebackRows, reviewed: Option<&str>, intent: &mut Intent<'_>) -> Result<TargetCommit> {
        let digest = check_reviewed(rows, reviewed)?;
        let kinds = self.kinds();
        let excel = self.client().await?.excel();
        let tag_before = if excel { Some(self.client().await?.excel_tag().await?) } else { None };
        let g = self.grid().await?;
        let markers = self.markers().await?;
        if markers.as_ref().is_some_and(|m| m.iter().any(|(w, c, _)| w == intent.workbook && c == intent.changeset)) {
            bail!(SourceUnavailable("The sheet already holds this change: an earlier attempt wrote it. Approve it again to finish recording it here.".into()));
        }
        let p = plan(&g, rows, &kinds)?;
        let commit_id = format!("sheet:{}", intent.attempt);
        let now = outbound::utc_iso(crate::auth::now_ms() as i64);
        let marker_cells = vec![intent.workbook.to_string(), intent.changeset.to_string(), intent.attempt.to_string(), digest.clone(), now.clone()];
        let (sheet, method) = (self.link.schema.clone(), if excel { "range_patch" } else { "batch_update" });
        let mut details = json!({ "evidence": if markers.is_some() { "marker row and request" } else { "request" }, "cells": p.cells.len(), "rows_added": p.inserts.len(), "rows_removed": p.deletes.len() });
        if excel {
            let mut formulas_now = std::collections::HashMap::new();
            let first_touched = p.cells.iter().map(|c| c.0).chain(p.deletes.iter().copied()).min().unwrap_or(g.last + 1);
            if first_touched <= g.last {
                let a1 = format!("{}{}:{}{}", col_letters(g.range.c0), first_touched, col_letters(g.range.c1), g.last);
                let (_, f) = self.client().await?.excel_range(&sheet, &a1).await?;
                for (k, r) in f.into_iter().enumerate() {
                    formulas_now.insert(first_touched + k as u32, r);
                }
            }
            let (first, cells) = excel_rectangle(&g, &p, &kinds, &formulas_now)?;
            let a1 = format!("{}{}:{}{}", col_letters(g.range.c0), first, col_letters(g.range.c1), first + cells.len() as u32 - 1);
            // The file's change tag again, right before the write: if it moved, stop.
            let c = self.client().await?;
            if Some(c.excel_tag().await?) != tag_before {
                bail!(SourceUnavailable("The workbook changed while this change was being checked; nothing was written. Try again.".into()));
            }
            if let Err(e) = (intent.record)(&commit_id) {
                bail!(SourceUnavailable(format!("The ledger could not record this attempt ({e:#}), so nothing was written to the sheet. Try again.")));
            }
            let url = c.graph_url(&["workbook", "worksheets", &sheet, &format!("range(address='{a1}')")])?;
            match c.call(reqwest::Method::PATCH, url, Some(&json!({ "formulas": cells })), "writing the range").await {
                Ok((s, _)) if s.is_success() => {}
                Ok((s, v)) => return Err(in_doubt(outbound::refused(s, &v, "writing the range", |b| b["error"]["message"].as_str().map(str::to_string)), &commit_id)),
                Err(e) => return Err(e.context(InDoubt(commit_id))),
            }
            details["rectangle"] = json!(a1);
            if markers.is_some() {
                // After the data, not in the same request: a marker proves the write; its absence
                // proves nothing.
                let next = c.excel_last_row(MARKER_SHEET).await.unwrap_or(0) + 1;
                let u = c.graph_url(&["workbook", "worksheets", MARKER_SHEET, &format!("range(address='A{next}:E{next}')")])?;
                if let Err(e) = c.ok(reqwest::Method::PATCH, u, Some(&json!({ "values": [marker_cells] })), "writing the marker row").await {
                    tracing::warn!("Excel online write {commit_id} committed but its marker row was not written: {e:#}");
                    details["marker_error"] = json!(format!("{e:#}"));
                }
            }
            details["revision"] = json!(c.excel_tag().await.ok());
        } else {
            let c = self.client().await?;
            let sheets = c.google_sheets().await?;
            let (_, sheet_id, grid_rows) = sheets.iter().find(|s| s.0 == sheet).cloned().ok_or_else(|| crate::auth::not_found(format!("the spreadsheet has no sheet {sheet:?}")))?;
            let marker = sheets.iter().find(|s| s.0 == MARKER_SHEET).map(|s| (s.1, marker_cells.clone()));
            let body = google_requests(&g, &p, &kinds, sheet_id, grid_rows, marker);
            if let Err(e) = (intent.record)(&commit_id) {
                bail!(SourceUnavailable(format!("The ledger could not record this attempt ({e:#}), so nothing was written to the sheet. Try again.")));
            }
            let Backend::Google { spreadsheet } = &c.backend else { bail!("not Google Sheets") };
            let url = c.http.url(&["v4", "spreadsheets", &format!("{spreadsheet}:batchUpdate")])?;
            match c.call(reqwest::Method::POST, url, Some(&body), "writing the sheet").await {
                Ok((s, _)) if s.is_success() => {}
                // One batch applies whole or not at all: a refusal wrote nothing.
                Ok((s, v)) => return Err(in_doubt(outbound::refused(s, &v, "writing the sheet", |b| b["error"]["message"].as_str().map(str::to_string)), &commit_id)),
                Err(e) => return Err(e.context(InDoubt(commit_id))),
            }
        }
        let (inserted, updated, deleted) = rows.counts();
        Ok(TargetCommit { id: commit_id, at: Some(now), inserted, updated, deleted, method: method.into(), digest, returned_digest: None, marker: markers.is_some(), log_position: None, images: vec![], details })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alephgrid_core::sources::RowChange;

    fn s(v: &str) -> Option<String> {
        Some(v.into())
    }

    fn sample() -> Grid {
        let values = vec![
            vec![json!("id"), json!("name"), json!("amount")],
            vec![json!(1), json!("Ann"), json!(10.5)],
            vec![json!(2), json!("Bob"), json!(3)],
            vec![],
            vec![json!(3), json!("Cy"), json!("")],
        ];
        let formulas = vec![vec![], vec![json!(1), json!("Ann"), json!(10.5)], vec![json!(2), json!("Bob"), json!("=1+2")], vec![], vec![json!(3), json!("Cy"), json!("")]];
        grid_of(parse_range("A1:C").unwrap(), &values, Some(&formulas)).unwrap()
    }

    #[test]
    fn ranges_parse_strictly() {
        assert_eq!(parse_range("A1:F").unwrap(), Range { c0: 0, r0: 1, c1: 5, r1: None });
        assert_eq!(parse_range("b2:AA200").unwrap(), Range { c0: 1, r0: 2, c1: 26, r1: Some(200) });
        for bad in ["A:F", "F1:A", "A1", "A1:F1", "'Sheet'!A1:F", "A0:B", "A1:B;x"] {
            assert!(parse_range(bad).is_err(), "{bad}");
        }
        assert_eq!(col_letters(0), "A");
        assert_eq!(col_letters(25), "Z");
        assert_eq!(col_letters(26), "AA");
        assert_eq!(quote_sheet("It's"), "'It''s'");
        assert_eq!(Range { c0: 0, r0: 1, c1: 2, r1: None }.a1(40), "A1:C40");
    }

    #[test]
    fn the_header_names_columns_and_types_are_inferred() {
        let g = sample();
        assert_eq!(g.header, vec!["id", "name", "amount"]);
        assert_eq!(g.types, vec!["number", "string", "number"]);
        assert_eq!(g.rows.len(), 3, "the empty row is skipped");
        assert_eq!(g.rows[2].row, 5);
        assert_eq!(g.last, 5);
        assert!(g.rows[1].formula[2]);
        let t = g.table("Sheet1", "A1:C");
        assert!(!t.columns[2].writable, "a column with a formula is not written");
        assert!(grid_of(parse_range("A1:C").unwrap(), &[vec![json!("id"), json!(""), json!("x")]], None).is_err(), "an empty header name");
        assert!(grid_of(parse_range("A1:B").unwrap(), &[vec![json!("id"), json!("id")]], None).is_err(), "a repeated header name");
    }

    fn change(kind: RowKind, before: Vec<Option<String>>, after: Vec<Option<String>>) -> RowChange {
        RowChange { kind, before, after }
    }

    #[test]
    fn a_plan_checks_each_row_by_key_and_never_touches_formulas() {
        let g = sample();
        let kinds = [ValueKind::Number, ValueKind::Text, ValueKind::Number];
        let rows = WritebackRows {
            table: "t".into(),
            columns: vec![],
            key: vec![0],
            rows: vec![
                change(RowKind::Update, vec![s("1.0"), s("Ann"), s("10.50")], vec![s("1.0"), s("Anne"), s("10.50")]),
                change(RowKind::Delete, vec![s("3"), s("Cy"), None], vec![]),
                change(RowKind::Insert, vec![], vec![s("4"), s("Dee"), s("=2+2")]),
            ],
        };
        let p = plan(&g, &rows, &kinds).unwrap();
        assert_eq!(p.cells, vec![(2, 1, s("Anne"))], "numbers compare as numbers; only the changed cell");
        assert_eq!(p.deletes, vec![5]);
        assert_eq!(p.inserts.len(), 1);
        // A row that moved stops everything.
        let mut stale = rows.clone();
        stale.rows[0].before[1] = s("Annie");
        assert!(plan(&g, &stale, &kinds).unwrap_err().downcast_ref::<SourceMoved>().is_some());
        // A new row whose key is taken.
        let taken = WritebackRows { table: "t".into(), columns: vec![], key: vec![0], rows: vec![change(RowKind::Insert, vec![], vec![s("2"), s("X"), None])] };
        assert!(plan(&g, &taken, &kinds).unwrap_err().downcast_ref::<SourceMoved>().is_some());
        // Overwriting a formula is refused.
        let f = WritebackRows { table: "t".into(), columns: vec![], key: vec![0], rows: vec![change(RowKind::Update, vec![s("2"), s("Bob"), s("3")], vec![s("2"), s("Bob"), s("4")])] };
        let e = plan(&g, &f, &kinds).unwrap_err();
        assert!(e.downcast_ref::<SourceMoved>().is_none() && format!("{e}").contains("formula"));
        // A closed range has no room below.
        let closed = grid_of(parse_range("A1:C5").unwrap(), &[vec![json!("id"), json!("name"), json!("amount")], vec![], vec![], vec![], vec![json!(9), json!("Z"), json!(1)]], None).unwrap();
        let more = WritebackRows { table: "t".into(), columns: vec![], key: vec![0], rows: vec![change(RowKind::Insert, vec![], vec![s("10"), s("Y"), None])] };
        assert!(plan(&closed, &more, &kinds).is_err());
    }

    #[test]
    fn the_google_batch_writes_typed_values_and_deletes_bottom_up() {
        let g = sample();
        let kinds = [ValueKind::Number, ValueKind::Text, ValueKind::Number];
        let p = Plan { cells: vec![(2, 1, s("=IMPORTXML(\"x\")"))], inserts: vec![vec![s("4"), s("Dee"), None]], deletes: vec![5, 3] };
        let body = google_requests(&g, &p, &kinds, 7, 5, Some((9, vec!["wb".into(), "cs".into(), "a1".into()])));
        let reqs = body["requests"].as_array().unwrap();
        assert_eq!(reqs[0]["appendCells"]["sheetId"], 9, "the marker row is in the same batch, first");
        assert_eq!(reqs[1]["updateCells"]["rows"][0]["values"][0]["userEnteredValue"]["stringValue"], "=IMPORTXML(\"x\")", "text stays text, never a formula");
        assert_eq!(reqs[1]["updateCells"]["range"]["startRowIndex"], 1);
        assert_eq!(reqs[2]["appendDimension"]["length"], 1, "the grid has 5 rows; one more is needed");
        assert_eq!(reqs[3]["updateCells"]["rows"][0]["values"][0]["userEnteredValue"]["numberValue"], 4.0);
        assert_eq!(reqs[3]["updateCells"]["rows"][0]["values"][2], json!({}), "an empty cell");
        assert_eq!(reqs[4]["deleteRange"]["range"]["startRowIndex"], 4);
        assert_eq!(reqs[5]["deleteRange"]["range"]["startRowIndex"], 2);
        assert_eq!(reqs[4]["deleteRange"]["shiftDimension"], "ROWS");
        assert_eq!(reqs[4]["deleteRange"]["range"]["endColumnIndex"], 3, "only the range's columns");
    }

    #[test]
    fn the_excel_rectangle_moves_rows_up_and_keeps_formulas() {
        let g = sample();
        let kinds = [ValueKind::Number, ValueKind::Text, ValueKind::Number];
        let formulas: std::collections::HashMap<u32, Vec<Value>> = [(2u32, vec![json!(1), json!("Ann"), json!(10.5)]), (3, vec![json!(2), json!("Bob"), json!("=1+2")]), (5, vec![json!(3), json!("Cy"), json!("")])].into_iter().collect();
        // An update in row 3 (not the formula cell) keeps the formula.
        let p = Plan { cells: vec![(3, 1, s("Rob"))], inserts: vec![], deletes: vec![] };
        let (first, cells) = excel_rectangle(&g, &p, &kinds, &formulas).unwrap();
        assert_eq!(first, 3);
        assert_eq!(cells, vec![vec![json!(2), json!("Rob"), json!("=1+2")]]);
        // Deleting row 2 would move row 3's formula up: refused.
        let d = Plan { cells: vec![], inserts: vec![], deletes: vec![2] };
        assert!(excel_rectangle(&g, &d, &kinds, &formulas).is_err());
        // Deleting the last row clears it.
        let d = Plan { cells: vec![], inserts: vec![], deletes: vec![5] };
        let (first, cells) = excel_rectangle(&g, &d, &kinds, &formulas).unwrap();
        assert_eq!((first, cells), (5, vec![vec![json!(""), json!(""), json!("")]]));
        // New rows go below the last data row.
        let i = Plan { cells: vec![], inserts: vec![vec![s("4"), s("Dee"), s("1.5")]], deletes: vec![] };
        let (first, cells) = excel_rectangle(&g, &i, &kinds, &formulas).unwrap();
        assert_eq!((first, cells), (6, vec![vec![json!(4.0), json!("Dee"), json!(1.5)]]));
        for text in ["=1+1", "+1+1", "-1+1", "@SUM(A1)"] {
            for kind in [ValueKind::Text, ValueKind::Number, ValueKind::Bool] {
                assert!(excel_cell(Some(text), kind).is_err(), "text Excel would read as a formula: {text}");
            }
        }
        // A plain phone number goes in as text: the apostrophe keeps it from being read.
        for phone in ["+14155550123", "+1 415 555 0123", "+44 20 7946 0958", "+1 (415) 555-0123", "+49.30.1234567"] {
            assert_eq!(excel_cell(Some(phone), ValueKind::Text).unwrap(), json!(format!("'{phone}")));
        }
        // What only looks like one is refused as before.
        for text in ["+1+4155550123", "+1 415 555 0123*2", "+A1234567", "+1 555", "+1234567890123456", "+(1415)5550123", "+1--4155550123", "+1 415 555 0123 ", "+1(415)(555)0123", "+1)415(5550123", "+1415555012E3", "+1415555,0123", "+1415555\n0123", "-14155550123", "=14155550123", "+", "++14155550123", "+1415555!0123", "+٤٤٢٠٧٩٤٦٠٩٥٨"] {
            assert!(excel_cell(Some(text), ValueKind::Text).is_err(), "not a plain phone number: {text}");
        }
        assert_eq!(excel_cell(Some("-1.5"), ValueKind::Number).unwrap(), json!(-1.5), "a negative number is a number");
        assert_eq!(excel_cell(Some("a-b"), ValueKind::Text).unwrap(), json!("a-b"));
    }

    #[test]
    fn text_in_an_excel_row_that_looks_like_a_formula_is_not_written_again() {
        let values = vec![vec![json!("id"), json!("name")], vec![json!(1), json!("+1 555")], vec![json!(2), json!("-x")]];
        let g = grid_of(parse_range("A1:B").unwrap(), &values, Some(&values)).unwrap();
        // How the grid tells a formula: by the = in front.
        assert!(g.rows.iter().all(|r| r.formula.iter().all(|f| !f)));
        let kinds = [ValueKind::Number, ValueKind::Text];
        let now: std::collections::HashMap<u32, Vec<Value>> = [(2u32, values[1].clone()), (3, values[2].clone())].into_iter().collect();
        let p = Plan { cells: vec![(2, 0, s("9"))], inserts: vec![], deletes: vec![] };
        assert_eq!(excel_rectangle(&g, &p, &kinds, &now).unwrap(), (2, vec![vec![json!(9.0), Value::Null]]), "null leaves the cell alone");
        let d = Plan { cells: vec![], inserts: vec![], deletes: vec![2] };
        assert!(excel_rectangle(&g, &d, &kinds, &now).is_err(), "it would have to move up");
    }

    /// A phone number is text that may be written again: when the row above goes, it moves up with
    /// its own row. Null there would leave the number of the row that went.
    #[test]
    fn a_row_that_moves_up_takes_its_own_phone_number_along() {
        let values = vec![vec![json!("id"), json!("phone")], vec![json!(1), json!("+1 415 555 0123")], vec![json!(2), json!("+44 20 7946 0958")]];
        let g = grid_of(parse_range("A1:B").unwrap(), &values, Some(&values)).unwrap();
        let kinds = [ValueKind::Number, ValueKind::Text];
        let mut now: std::collections::HashMap<u32, Vec<Value>> = [(2u32, values[1].clone()), (3, values[2].clone())].into_iter().collect();
        let d = Plan { cells: vec![], inserts: vec![], deletes: vec![2] };
        assert_eq!(excel_rectangle(&g, &d, &kinds, &now).unwrap(), (2, vec![vec![json!(2), json!("'+44 20 7946 0958")], vec![json!(""), json!("")]]));
        // The row that stays where it is keeps its cell untouched.
        let d = Plan { cells: vec![], inserts: vec![], deletes: vec![3] };
        assert_eq!(excel_rectangle(&g, &d, &kinds, &now).unwrap(), (3, vec![vec![json!(""), json!("")]]));
        // Text that would be read as a formula still stops the write.
        now.insert(3, vec![json!(2), json!("+1+1")]);
        let d = Plan { cells: vec![], inserts: vec![], deletes: vec![2] };
        assert!(excel_rectangle(&g, &d, &kinds, &now).unwrap_err().to_string().contains("would read as a formula"));
    }

    /// End to end against a Google spreadsheet, when `ALEPHGRID_TEST_GOOGLE_SHEETS` is set to a
    /// JSON object: `{"spreadsheet_id", "key_file"}` (a service account the spreadsheet is
    /// shared with as an editor). It writes `Sheet1!A1:C`.
    #[tokio::test]
    async fn round_trip_against_google_sheets() {
        let Ok(spec_json) = std::env::var("ALEPHGRID_TEST_GOOGLE_SHEETS") else { return };
        let v: Value = serde_json::from_str(&spec_json).expect("ALEPHGRID_TEST_GOOGLE_SHEETS is JSON");
        let key = std::fs::read_to_string(v["key_file"].as_str().expect("key_file")).expect("the key file");
        let config: LakeConfig = serde_json::from_value(json!({ "kind": "google_sheets", "spreadsheet_id": v["spreadsheet_id"], "auth": "service_account" })).unwrap();
        let cred = Cred { config: config.clone(), secret: Some(super::super::lake::LakeSecret { secret: Some(key), ..Default::default() }), write: true, subject: None, state: None, connection: "c".into() };
        let c = Client::new(&config, cred.bearer().await.unwrap()).await.unwrap();
        let Backend::Google { spreadsheet } = &c.backend else { unreachable!() };
        let url = c.http.url(&["v4", "spreadsheets", spreadsheet, "values", "'Sheet1'!A1:C3"]).unwrap();
        let mut url = url;
        url.query_pairs_mut().append_pair("valueInputOption", "RAW");
        c.ok(reqwest::Method::PUT, url, Some(&json!({ "values": [["id", "name", "amount"], [1, "Ann", 10], [2, "Bob", 3]] })), "seeding").await.unwrap();
        let mut c2 = Client::new(&config, cred.bearer().await.unwrap()).await.unwrap();
        let t = c2.describe("Sheet1", "A1:C").await.unwrap().with_key(&["id".into()]).unwrap();
        let link = SourceLink {
            id: "l".into(), table: "t".into(), connection: "c".into(), kind: "google_sheets".into(), schema: "Sheet1".into(), source_table: "A1:C".into(), view: false,
            columns: t.columns.iter().map(|x| alephgrid_core::SourceColumn { name: x.name.clone(), source: x.name.clone(), source_type: x.ty.clone(), key: x.key }).collect(),
            updated_column: None, snapshot: None, high_water: None, source_rows: 2, refreshed_at: 0, refreshed_by: "t".into(), refresh_mode: "link".into(), created_at: 0, created_by: "t".into(), query: None,
        };
        let mut target = SheetsTarget::new(cred, link, vec![]);
        let rows = WritebackRows { table: "t".into(), columns: vec![], key: vec![0], rows: vec![change(RowKind::Update, vec![s("1.0"), s("Ann"), s("10.0")], vec![s("1.0"), s("Anne"), s("10.0")])] };
        let mut rec = |_x: &str| -> Result<()> { Ok(()) };
        let mut intent = Intent { workbook: "wb", changeset: &crate::auth::random_id(), attempt: &crate::auth::random_id(), record: &mut rec };
        target.apply(&rows, None, &mut intent).await.unwrap();
        assert_eq!(target.preview(&rows).await.unwrap().moved, vec![0]);
        target.revert(&rows, &mut intent).await.unwrap();
    }

    /// End to end against an Excel workbook, when `ALEPHGRID_TEST_EXCEL` is set to a JSON
    /// object: `{"drive", "item_id", "access_token"}` (a Graph token with Files.ReadWrite; the
    /// workbook's `Sheet1!A1:C3` is overwritten).
    #[tokio::test]
    async fn round_trip_against_excel_online() {
        let Ok(spec_json) = std::env::var("ALEPHGRID_TEST_EXCEL") else { return };
        let v: Value = serde_json::from_str(&spec_json).expect("ALEPHGRID_TEST_EXCEL is JSON");
        let config: LakeConfig = serde_json::from_value(json!({ "kind": "excel_online", "drive": v["drive"].as_str().unwrap_or("me"), "item_id": v["item_id"], "auth": "oauth" })).unwrap();
        let bearer = || Bearer::fixed("", zeroize::Zeroizing::new(v["access_token"].as_str().unwrap().to_string()));
        let c = Client::new(&config, bearer()).await.unwrap();
        let u = c.graph_url(&["workbook", "worksheets", "Sheet1", "range(address='A1:C3')"]).unwrap();
        c.ok(reqwest::Method::PATCH, u, Some(&json!({ "values": [["id", "name", "amount"], [1, "Ann", 10], [2, "Bob", 3]] })), "seeding").await.unwrap();
        let g = c.grid("Sheet1", "A1:C", true).await.unwrap();
        assert_eq!(g.rows.len(), 2);
        let kinds = [ValueKind::Number, ValueKind::Text, ValueKind::Number];
        let rows = WritebackRows { table: "t".into(), columns: vec![], key: vec![0], rows: vec![change(RowKind::Update, vec![s("1"), s("Ann"), s("10")], vec![s("1"), s("Anne"), s("10")])] };
        let p = plan(&g, &rows, &kinds).unwrap();
        let (first, cells) = excel_rectangle(&g, &p, &kinds, &Default::default()).unwrap();
        let a1 = format!("A{first}:C{}", first + cells.len() as u32 - 1);
        let u = c.graph_url(&["workbook", "worksheets", "Sheet1", &format!("range(address='{a1}')")]).unwrap();
        c.ok(reqwest::Method::PATCH, u, Some(&json!({ "formulas": cells })), "writing").await.unwrap();
        let after = c.grid("Sheet1", "A1:C", true).await.unwrap();
        assert_eq!(after.rows[0].values[1], s("Anne"));
    }
}
