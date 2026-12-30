//! The small picture of a workbook on the home screen: the first cells of its first sheet.
//!
//! A preview never opens a workbook. While one is open its preview is read from it, and a copy
//! is kept beside its data (`preview.json`) when the last person leaves. A closed workbook is
//! shown from that copy, if nothing changed since; otherwise it has no preview until it is
//! opened again.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use alephgrid_core::{Align, CellStyle, GridRange, Kind, Reader};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::sched::Class;
use crate::state::{now, Shared, Work, WorkbookHandle};

const FILE: &str = "preview.json";
const ROWS: u64 = 8;
const COLUMNS: u32 = 8;
/// Longest text kept of a cell: more never fits.
const TEXT: usize = 40;
/// A sorted table of many rows may have to be sorted again to know its first ones: then there
/// is no preview.
const DEADLINE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct WorkbookPreview {
    /// The first sheet's name.
    pub sheet: String,
    /// The cells from A1, row by row; `null` where a cell is empty.
    pub rows: Vec<Vec<Option<PreviewCell>>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct PreviewCell {
    /// What an ordinary cell shows, or the value of a table's cell.
    #[ts(type = "CellValue")]
    pub value: Value,
    /// The kind of a table's column; absent in ordinary cells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub kind: Option<Kind>,
    /// A table's header cell.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub head: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub align: Option<Align>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub style: Option<CellStyle>,
}

/// `preview.json`: the preview, when it was read, and the `updated_at` it was read at.
#[derive(Serialize, Deserialize)]
struct Kept {
    updated_at: u64,
    read_at: u64,
    preview: WorkbookPreview,
}

fn short(v: Value) -> Value {
    match v {
        Value::String(s) if s.chars().count() > TEXT => Value::String(s.chars().take(TEXT).collect()),
        v => v,
    }
}

/// Read the preview, and whether it is whole: a cell that waits for a new result is left out.
/// `None` when the workbook has no sheet yet.
fn read(r: &Reader) -> Result<Option<(WorkbookPreview, bool)>> {
    let Some(sheet) = r.sheets().list().into_iter().next() else { return Ok(None) };
    let area = r.area_read(sheet.index, GridRange { row: 0, column: 0, rows: ROWS, columns: COLUMNS })?;
    let mut rows: Vec<Vec<Option<PreviewCell>>> = vec![vec![None; COLUMNS as usize]; ROWS as usize];
    let mut whole = true;
    let mut put = |row: u64, column: u32, cell: PreviewCell| {
        if let Some(at) = rows.get_mut(row as usize).and_then(|r| r.get_mut(column as usize)) {
            *at = Some(cell);
        }
    };
    for (i, row) in area.cells.rows.into_iter().enumerate() {
        for (j, cell) in row.into_iter().enumerate() {
            let Some(cell) = cell else { continue };
            let (row, column) = (area.cells.row_start as u64 + i as u64, area.cells.column_start + j as u32);
            // The picture has no mark for a cell that waits for a new result: rather than its
            // earlier value it shows nothing.
            if area.cells.stale.iter().any(|(r, c)| *r as u64 == row && *c == column) {
                whole = false;
                continue;
            }
            let style = area.cells.styles.iter().find(|s| s.row as u64 == row && s.column == column).map(|s| s.style.clone());
            put(row, column, PreviewCell { value: short(Value::String(cell.0)), kind: None, head: false, align: Some(cell.1), style });
        }
    }
    for block in area.tables {
        let names = block.header.unwrap_or_default();
        let columns = r.view_info(block.view_id)?.columns;
        let kinds: Vec<Option<Kind>> = names.iter().map(|n| columns.iter().find(|c| &c.name == n).map(|c| c.kind)).collect();
        for (j, name) in names.into_iter().enumerate() {
            put(0, block.column_start + j as u32, PreviewCell { value: short(Value::String(name)), kind: kinds[j], head: true, align: None, style: None });
        }
        for (i, row) in block.records.rows.into_iter().enumerate() {
            for (j, value) in row.into_iter().enumerate() {
                if !value.is_null() {
                    put(block.row_start + i as u64, block.column_start + j as u32, PreviewCell { value: short(value), kind: kinds.get(j).copied().flatten(), head: false, align: None, style: None });
                }
            }
        }
    }
    Ok(Some((WorkbookPreview { sheet: sheet.name, rows }, whole)))
}

/// The kept copy, if the workbook did not change since it was read.
fn kept(dir: &Path, updated_at: u64) -> Option<Kept> {
    let k: Kept = serde_json::from_slice(&std::fs::read(dir.join(FILE)).ok()?).ok()?;
    (k.updated_at == updated_at).then_some(k)
}

/// Keep a copy. Losing it costs nothing, so failures are only logged.
pub(crate) fn keep(dir: &Path, updated_at: u64, preview: WorkbookPreview) {
    let write = || -> Result<()> {
        let part = dir.join(format!(".{FILE}.{}", crate::state::new_id()));
        std::fs::write(&part, serde_json::to_vec(&Kept { updated_at, read_at: now(), preview })?)?;
        std::fs::rename(&part, dir.join(FILE)).inspect_err(|_| { let _ = std::fs::remove_file(&part); })?;
        Ok(())
    };
    if let Err(e) = write() {
        tracing::debug!("keeping a preview: {e:#}");
    }
}

/// Give a copy of a workbook the preview of the one it was made from.
pub(crate) fn copy(from: &Path, from_updated_at: u64, to: &Path, updated_at: u64) {
    if let Some(k) = kept(from, from_updated_at) {
        keep(to, updated_at, k.preview);
    }
}

/// Read an open workbook's preview through its scheduler, like any small read, and keep a copy
/// when it is whole.
pub(crate) async fn refresh(state: &Shared, handle: &Arc<WorkbookHandle>) -> Result<Option<WorkbookPreview>> {
    // Taken before the read: a change made meanwhile leaves the copy out of date, never wrong.
    let updated_at = handle.meta.lock().unwrap().updated_at;
    let mut job = crate::http::http_job(Class::Interactive, state);
    job.deadline = Instant::now() + DEADLINE;
    let preview = handle.run(job, None, None, Work::Read(Box::new(read))).await?;
    // With cells left out it is good for now, not for later: nothing would fill them in.
    if let Some((p, true)) = preview.clone() {
        let dir = state.workbook_dir(&handle.id);
        let _ = tokio::task::spawn_blocking(move || keep(&dir, updated_at, p)).await;
    }
    Ok(preview.map(|(p, _)| p))
}

/// The preview of a workbook the caller may view, or `None`. It does not open the workbook.
pub(crate) async fn of(state: &Shared, id: &str) -> Option<WorkbookPreview> {
    let dir = state.workbook_dir(id);
    let handle = state.controller.handle(id).filter(|h| !h.is_closing());
    let updated_at = match &handle {
        Some(h) => h.meta.lock().unwrap().updated_at,
        None => crate::state::read_meta(&dir).ok()?.updated_at,
    };
    let copy = tokio::task::spawn_blocking(move || kept(&dir, updated_at)).await.ok().flatten();
    match handle {
        // Times are whole seconds: a copy from the second of the last change may miss it.
        Some(h) if h.sessions() > 0 || !copy.as_ref().is_some_and(|c| c.read_at > updated_at) => match refresh(state, &h).await {
            Ok(p) => p,
            Err(e) => {
                tracing::debug!(workbook = id, "no preview: {e:#}");
                None
            }
        },
        _ => copy.map(|c| c.preview),
    }
}
