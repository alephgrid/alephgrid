//! Linked tables on the server (docs/OPERATIONS.md).
//!
//! * **E1, live reads.** A person who edits a workbook links a table or view of a Postgres
//!   connection (`lake.rs`, kind `postgres`, made by space owners). The server reads it with
//!   the connection's read credential (`postgres.rs`) into a Parquet file in the workbook's
//!   upload directory, and the workbook brings it in as a table with its link
//!   (`alephgrid_core::sources`): source, primary key, row count, snapshot marker, when and by
//!   whom. A `read` receipt pins what was read. Refresh reads it again (only changed rows when
//!   the source allows it) and merges by key. People may schedule refreshes; the scheduler runs
//!   them as bulk jobs on the workbook's write lane. Agents read a linked table like any table:
//!   masking, read budgets and premise pins apply unchanged.
//! * **E2, governed write-back.** A space owner turns write-back on per linked table (a
//!   `decision` receipt). From then on a changeset whose target is that table is checked at
//!   proposal against the source's rules (keys never change, new rows have a key, at most
//!   [`WRITEBACK_MAX_ROWS`] rows), never approved automatically by a rule, and on approval
//!   written to the source first, in one source transaction, each row conditional on its
//!   before-image; then the workbook commits (`writeback.rs`: an intent in the control
//!   database first, a marker and the transaction id at the source, a reconciler for crashes).
//!   The source transaction id goes into the `change` receipt. The write credential is opened
//!   only for writing; agents and the web never see it. A revert is a compensating change
//!   through the same path.
//!
//! Governance facts that must agree across a cluster live in the control database
//! (`source_links`: write-back on or off, the schedule, the last refresh and its error;
//! `source_writebacks`: every write-back with its source transaction id and outcome). What
//! travels with the workbook lives in the workbook.

use anyhow::{bail, Context, Result};
use duckdb::{params, OptionalExt};
use serde::Serialize;
use serde_json::{json, Value};

use alephgrid_core::sources::{NeedsFullRefresh, NewLink, RefreshFacts};
use alephgrid_core::{ChangeOp, SourceLink, Workbook};

use super::lake::{self, LakeConfig, LakeConnection};
use super::postgres::{self, Since};
use crate::sched::Class;
use crate::state::Shared;

/// Most rows one changeset may write back to its source.
pub const WRITEBACK_MAX_ROWS: u64 = 100_000;
/// Shortest and longest refresh schedule, in minutes.
pub const MIN_REFRESH_MINUTES: u64 = 5;
pub const MAX_REFRESH_MINUTES: u64 = 7 * 24 * 60;
/// A table refreshed by an updated-at column is read whole at least this often, to catch rows
/// a late commit gave an older timestamp.
const FULL_EVERY_MS: u64 = 24 * 3600 * 1000;

// ------------------------------------------------------------------ control database

/// What the control database holds about one link.
#[derive(Debug, Clone, Default, Serialize, ts_rs::TS)]
pub struct LinkControl {
    /// Approved changesets to this table are written to its source.
    pub writeback: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub writeback_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub writeback_at: Option<u64>,
    /// Refresh every this many minutes (none: on request only).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub refresh_minutes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub next_refresh_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub last_refresh_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub last_full_at: Option<u64>,
    /// Refresh every day at this time (`HH:MM`) in `time_zone`, instead of every so many minutes.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub daily_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub time_zone: Option<String>,
    /// Who set the schedule: it runs as them.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub schedule_by: Option<String>,
    /// Failed runs in a row: each doubles the wait until the next.
    #[ts(type = "number")]
    pub failures: u64,
    /// Why the schedule no longer runs, until someone sets it again.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub paused: Option<String>,
    /// When the last refresh ended, whatever came of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub last_run_at: Option<u64>,
    /// Why the last refresh failed, if it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_error: Option<String>,
    /// The source took a change the workbook could not record: the next refresh catches up.
    pub reconcile: bool,
    /// How write-backs to this table guard the rows a change only read: `read_committed`
    /// (the default: locked `FOR SHARE` and compared with the copy) or `serializable` (the
    /// source's serializable isolation, which also catches rows that appeared).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub isolation: Option<String>,
    /// The last refresh found rows that changed at the source without a write-back of the
    /// ledger (until a person dismisses it).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub drift: Option<DriftReport>,
}

/// Rows that changed at the source outside the ledger, as the last refresh that found them
/// reported it: who and when are unknown, which rows are known.
#[derive(Debug, Clone, Default, Serialize, serde::Deserialize, ts_rs::TS)]
pub struct DriftReport {
    /// When the refresh found it.
    #[ts(type = "number")]
    pub at: u64,
    /// `full` or `incremental` (an incremental read cannot see deletes).
    pub mode: String,
    #[ts(type = "number")]
    pub updated: u64,
    #[ts(type = "number")]
    pub inserted: u64,
    #[ts(type = "number")]
    pub deleted: u64,
    pub keys: Vec<alephgrid_core::sources::DriftKey>,
    /// Who ran the refresh (`schedule` for the scheduler).
    pub by: String,
}

/// [`LinkControl::isolation`] for SERIALIZABLE write-backs.
pub const SERIALIZABLE: &str = "serializable";

/// A linked table as people see it.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct LinkedTable {
    pub link: SourceLink,
    pub control: LinkControl,
    /// The connection's name (`None`: revoked or in another space).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub connection_name: Option<String>,
    /// The connection has a write credential, so write-back can be turned on.
    pub can_write: bool,
    /// Rows a refresh that runs now has read so far (none: no refresh runs).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub refreshing: Option<u64>,
    /// What write-back to this kind of source promises, in a sentence (all or nothing, per
    /// record, …), as the review page states it.
    pub guarantee: String,
}

fn control_row(r: &duckdb::Row) -> duckdb::Result<LinkControl> {
    let u = |v: Option<i64>| v.map(|x| x.max(0) as u64);
    Ok(LinkControl {
        writeback: r.get(0)?,
        writeback_by: r.get(1)?,
        writeback_at: u(r.get(2)?),
        refresh_minutes: u(r.get(3)?),
        next_refresh_at: u(r.get(4)?),
        last_refresh_at: u(r.get(5)?),
        last_full_at: u(r.get(6)?),
        last_error: r.get(7)?,
        reconcile: r.get(8)?,
        isolation: r.get(9)?,
        drift: r.get::<_, Option<String>>(10)?.and_then(|d| serde_json::from_str(&d).ok()),
        daily_at: r.get(11)?,
        time_zone: r.get(12)?,
        schedule_by: r.get(13)?,
        failures: r.get::<_, Option<i64>>(14)?.unwrap_or(0).max(0) as u64,
        paused: r.get(15)?,
        last_run_at: u(r.get(16)?),
    })
}

const CONTROL_COLS: &str = "writeback, writeback_by, writeback_at, refresh_minutes, next_refresh_at, last_refresh_at, last_full_at, last_error, reconcile, isolation, drift, daily_at, time_zone, schedule_by, failures, paused, last_run_at";

pub fn control(store: &crate::auth::Store, workbook: &str, link: &str) -> Result<LinkControl> {
    store.txn(|c| {
        Ok(c.query_row(&format!("SELECT {CONTROL_COLS} FROM source_links WHERE workbook = ? AND link_id = ?"), params![workbook, link], control_row).optional()?.unwrap_or_default())
    })
}

fn ensure(c: &duckdb::Connection, workbook: &str, link: &str, space: &str, connection: &str) -> Result<()> {
    let n: i64 = c.query_row("SELECT count(*) FROM source_links WHERE workbook = ? AND link_id = ?", params![workbook, link], |r| r.get(0))?;
    if n == 0 {
        c.execute("INSERT INTO source_links (workbook, link_id, space_id, connection_id, writeback, reconcile) VALUES (?, ?, ?, ?, false, false)", params![workbook, link, space, connection])?;
    }
    Ok(())
}

fn forget(store: &crate::auth::Store, workbook: &str, link: &str) -> Result<()> {
    store.txn(|c| {
        c.execute("DELETE FROM source_links WHERE workbook = ? AND link_id = ?", params![workbook, link])?;
        Ok(())
    })
}

fn record_refresh(store: &crate::auth::Store, workbook: &str, link: &str, full: bool, error: Option<&str>) -> Result<()> {
    let now = crate::auth::now_ms() as i64;
    store.txn(|c| {
        if error.is_none() {
            c.execute(
                "UPDATE source_links SET last_refresh_at = ?, last_full_at = CASE WHEN ? THEN ? ELSE last_full_at END, last_error = NULL, reconcile = false, failures = 0, last_run_at = ? WHERE workbook = ? AND link_id = ?",
                params![now, full, now, now, workbook, link],
            )?;
        } else {
            c.execute("UPDATE source_links SET last_error = ?, failures = coalesce(failures, 0) + 1, last_run_at = ? WHERE workbook = ? AND link_id = ?", params![error, now, workbook, link])?;
        }
        Ok(())
    })?;
    super::refreshes::plan_next(store, workbook, link)
}

// ------------------------------------------------------------------ connections

/// The connection of a link, if it still exists in the workbook's space (Postgres, a kind of
/// `connectors.rs`, or files in a bucket).
pub(crate) fn connection_of(state: &Shared, space: &str, id: &str) -> Result<LakeConnection> {
    lake::get(&state.auth.store, id)?.filter(|c| c.space_id == space && c.config.is_readable()).ok_or_else(|| crate::auth::not_found("the link's connection is gone (revoked, or in another space)"))
}

fn read_user(c: &LakeConnection) -> Result<String> {
    match &c.config {
        LakeConfig::Postgres { user, .. } => Ok(user.clone()),
        _ => bail!("not a Postgres connection"),
    }
}

/// `(source name, source type, key)` of each column, in the source's order.
fn link_columns(t: &postgres::PgTable) -> Vec<(String, String, bool)> {
    t.columns.iter().map(|c| (c.name.clone(), c.ty.clone(), c.key.is_some())).collect()
}

/// Whether the source still has the link's columns, in order, with the same types.
fn same_shape(link: &SourceLink, now: &postgres::PgTable) -> Result<()> {
    let then: Vec<(&str, &str)> = link.columns.iter().map(|c| (c.source.as_str(), c.source_type.as_str())).collect();
    let now_cols: Vec<(&str, &str)> = now.columns.iter().map(|c| (c.name.as_str(), c.ty.as_str())).collect();
    if then != now_cols {
        bail!(crate::auth::conflict(format!("the columns of {} changed since it was linked; link it again to bring the new shape in", link.qualified())));
    }
    Ok(())
}

/// A column the source sets when a row changes, fit to read changed rows by.
fn updated_column_ok(t: &postgres::PgTable, name: &str) -> Result<usize> {
    let (i, c) = t.columns.iter().enumerate().find(|(_, c)| c.name == name).ok_or_else(|| crate::auth::bad_request(format!("{}.{} has no column {name:?}", t.schema, t.table)))?;
    let ty = postgres::duck_type(&c.ty);
    if !matches!(ty.as_str(), "TIMESTAMP" | "TIMESTAMPTZ" | "DATE" | "INTEGER" | "BIGINT" | "SMALLINT") || !postgres::safe_type(&c.ty) {
        bail!(crate::auth::bad_request(format!("{name:?} is {}; changed rows are read by a timestamp, date or whole-number column", c.ty)));
    }
    Ok(i)
}

// ------------------------------------------------------------------ link and refresh

/// The scratch Parquet file a read goes to (removed with its directory afterwards).
pub(crate) fn scratch(state: &Shared, workbook: &str) -> Result<std::path::PathBuf> {
    Ok(state.scratch_dir(crate::state::UPLOADS, workbook)?.join("source.parquet"))
}

pub(crate) fn drop_scratch(file: &std::path::Path) {
    if let Some(d) = file.parent() {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// What linking asks for.
pub struct LinkRequest {
    pub connection: String,
    pub schema: String,
    pub table: String,
    pub name: Option<String>,
    pub updated_column: Option<String>,
    /// The key columns (by source name) when the source declares none or another one is
    /// wanted: a spreadsheet range's key column, an unenforced warehouse key, a Salesforce
    /// external id. Empty: the source's own key (Postgres always uses its primary key).
    pub key: Vec<String>,
    /// Read the result of this query over the schema's tables instead of one table
    /// (`sourceread.rs`: the source itself never sees it).
    pub query: Option<String>,
}

/// Link `schema.table` of a connection into the workbook as a new table (Postgres here; the
/// kinds of `connectors.rs` through it). `subject`: the person linking, for connections that
/// read as the person.
pub async fn link(state: &Shared, space: &crate::auth::Space, workbook: &str, actor: &str, req: LinkRequest, subject: Option<String>) -> Result<Value> {
    // A linked table adds data: not past the workbook's size limit (SEC.11).
    state.check_workbook_size(workbook)?;
    let (s, sp, cid) = (state.clone(), space.id.clone(), req.connection.clone());
    let (conn, secret) = tokio::task::spawn_blocking(move || -> Result<_> {
        let c = connection_of(&s, &sp, &cid)?;
        let secret = lake::secret(&s.auth.store, &c.id)?;
        Ok((c, secret))
    })
    .await
    ??;
    let file = scratch(state, workbook)?;
    let fetched = if let Some(sql) = &req.query {
        super::sourceread::fetch_query(state, &conn, secret.as_ref(), &req.schema, sql, &file).await
    } else if conn.config.is_files() {
        super::sourceread::fetch_files(state, &conn, subject.as_deref(), &req.table, &file).await
    } else if conn.config.is_postgres() {
        async {
            let mut client = postgres::connect_read(&conn.config, secret.as_ref()).await?;
            let table = postgres::describe(&client, &req.schema, &req.table).await?;
            let updated = req.updated_column.as_deref().filter(|c| !c.is_empty()).map(|c| updated_column_ok(&table, c)).transpose()?;
            let read = postgres::read_table(&mut client, &table, &Since::All, updated, &file).await?;
            Ok::<_, anyhow::Error>(super::connectors::Fetched {
                kind: "postgres".into(),
                schema: table.schema.clone(),
                source_table: table.table.clone(),
                view: table.view,
                columns: link_columns(&table),
                snapshot: read.snapshot,
                high_water: read.high_water,
                source_rows: read.source_rows,
                replay: "a Postgres read is pinned by its snapshot marker and row count; the source has no time travel".into(),
            })
        }
        .await
    } else {
        super::connectors::fetch(state, &conn, subject.as_deref(), &req.schema, &req.table, &req.key, &file).await
    };
    let fetched = match fetched {
        Ok(r) => r,
        Err(e) => {
            drop_scratch(&file);
            return Err(e);
        }
    };
    let name = req.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| if req.query.is_some() { "query".into() } else { fetched.source_table.clone() });
    let (w, a, f, cid) = (workbook.to_string(), actor.to_string(), file.clone(), conn.id.clone());
    let query = req.query.clone();
    let updated_name = if conn.config.is_postgres() && query.is_none() { req.updated_column.clone().filter(|c| !c.is_empty()) } else { None };
    let (kind, replay) = (fetched.kind.clone(), fetched.replay.clone());
    let done = super::changesets::on_workbook(state, workbook, Class::Bulk, move |wb| {
        let nl = NewLink { query: query.as_deref(), ..super::connectors::new_link(&cid, &fetched, updated_name.as_deref()) };
        let (info, link) = wb.link_source(&f, &name, nl, &a)?;
        Ok((info, link, wb.revision()?))
    })
    .await;
    drop_scratch(&file);
    let (info, link, revision) = done.with_context(|| if req.query.is_some() { "reading the query (nothing was changed)".to_string() } else { format!("linking {}.{} (nothing was changed)", req.schema, req.table) })?;
    {
        let (s, w2, l, sp, c) = (state.clone(), w.clone(), link.id.clone(), space.id.clone(), conn.id.clone());
        tokio::task::spawn_blocking(move || s.auth.store.txn(|x| ensure(x, &w2, &l, &sp, &c))).await??;
        let (s, w2, l) = (state.clone(), w.clone(), link.id.clone());
        let _ = tokio::task::spawn_blocking(move || record_refresh(&s.auth.store, &w2, &l, true, None)).await;
    }
    if let Ok(h) = state.get(workbook) {
        let _ = h.events.send(crate::ws::Event::TablesChanged { origin: 0, revision });
    }
    let source_ref = json!({ "connection": conn.id, "kind": kind, "source": link.qualified(), "snapshot": link.snapshot, "rows": link.source_rows,
                             "key": link.columns.iter().filter(|c| c.key).map(|c| c.source.clone()).collect::<Vec<_>>() });
    let receipt = state.auth.receipt(
        "read",
        Some(&space.id),
        Some(workbook),
        actor,
        json!({ "action": "source_linked", "table": info.name, "link": link.id, "source_ref": source_ref, "revision": revision, "replay": replay,
                "source_evidence": read_evidence(&kind, &conn.id, &link.qualified(), link.snapshot.as_deref(), link.source_rows) }),
    );
    let mut v = json!({ "table": info, "link": link });
    if let Some(r) = receipt {
        v["receipt"] = json!({ "seq": r.seq, "hash": r.hash, "kid": r.kid });
    }
    Ok(v)
}

/// Flag rows that changed at the source outside the ledger (drift): on the link (shown in the
/// explorer and *Linked tables…* until dismissed), as a `source_drift` audit event naming the
/// rows, and to the notification webhook (counts only).
pub(crate) async fn record_drift(state: &Shared, workbook: &str, link: &SourceLink, conn: &LakeConnection, report: &DriftReport) {
    let (s, w, l, body) = (state.clone(), workbook.to_string(), link.id.clone(), serde_json::to_string(report).unwrap_or_default());
    let detail = json!({ "link": link.id, "table": link.table, "source": format!("{}: {}", conn.name, link.qualified()), "mode": report.mode,
                         "updated": report.updated, "inserted": report.inserted, "deleted": report.deleted, "keys": report.keys,
                         "note": "changed at the source without a write-back of the ledger; who and when are unknown" });
    let (space, actor, d2) = (conn.space_id.clone(), report.by.clone(), detail.clone());
    let _ = tokio::task::spawn_blocking(move || {
        let _ = s.auth.store.txn(|c| {
            c.execute("UPDATE source_links SET drift = ? WHERE workbook = ? AND link_id = ?", params![body, w, l])?;
            Ok(())
        });
        let _ = s.auth.store.audit(&crate::auth::store::Audit { actor: &actor, action: "source_drift", org_id: None, space_id: Some(&space), workbook: Some(&w), denied: false, detail: d2 });
    })
    .await;
    tracing::warn!(workbook, link = %link.id, source = %link.qualified(), "rows changed at the source without a write-back of the ledger: {} updated, {} added, {} deleted", report.updated, report.inserted, report.deleted);
    super::plane::source_event(
        state,
        "source.drift",
        workbook,
        json!({ "link": link.id, "table": link.table, "updated": report.updated, "inserted": report.inserted, "deleted": report.deleted, "mode": report.mode }),
    );
}

/// The source evidence of a read (see `targets::SourceEvidence`): where the source was when it
/// was read and how many rows it had.
pub(crate) fn read_evidence(target: &str, connection: &str, object: &str, snapshot: Option<&str>, rows: u64) -> Value {
    super::targets::SourceEvidence {
        target: target.to_string(),
        connection: connection.to_string(),
        object: object.to_string(),
        commit_id: None,
        committed_at: None,
        log_position: None,
        snapshot: snapshot.map(str::to_string),
        evidence: "snapshot marker and row count".into(),
        check: None,
        details: json!({ "rows": rows }),
    }
    .to_value()
}

/// Read a linked table again and merge it in. `full`: read every row even when changed rows
/// could be read alone. Called by [`super::refreshes::run`], which carries who it runs as,
/// its progress and its end.
pub(crate) async fn refresh(state: &Shared, space: &str, workbook: &str, link_id: &str, run: &super::refreshes::Run, full: bool) -> Result<Value> {
    // A refresh can add rows: not past the workbook's size limit (SEC.11).
    state.check_workbook_size(workbook)?;
    let (lid, w) = (link_id.to_string(), workbook.to_string());
    let link = super::changesets::on_workbook(state, workbook, Class::Interactive, move |wb| wb.source_link(&lid)).await?.ok_or_else(|| crate::auth::not_found("no such linked table"))?;
    let (s, sp, cid, w2, l2) = (state.clone(), space.to_string(), link.connection.clone(), w.clone(), link.id.clone());
    let (conn, secret, ctl) = tokio::task::spawn_blocking(move || -> Result<_> {
        let c = connection_of(&s, &sp, &cid)?;
        let secret = lake::secret(&s.auth.store, &c.id)?;
        Ok((c, secret, control(&s.auth.store, &w2, &l2)?))
    })
    .await
    ??;
    let outcome = if conn.config.is_postgres() && link.query.is_none() {
        refresh_inner(state, workbook, &link, &conn, secret.as_ref(), &ctl, run, full).await
    } else {
        // The kinds of connectors.rs read the whole table again and merge it by key; files and
        // the result of a query are read again whole.
        super::connectors::refresh(state, workbook, &link, &conn, run).await
    };
    let (s, w2, l2) = (state.clone(), w.clone(), link.id.clone());
    match outcome {
        Ok((v, was_full)) => {
            let _ = tokio::task::spawn_blocking(move || record_refresh(&s.auth.store, &w2, &l2, was_full, None)).await;
            Ok(v)
        }
        // A person's cancel is not a failure of the source.
        Err(e) if e.downcast_ref::<super::refreshes::Cancelled>().is_some() => {
            let _ = tokio::task::spawn_blocking(move || super::refreshes::plan_next(&s.auth.store, &w2, &l2)).await;
            Err(e)
        }
        Err(e) => {
            let msg = crate::http::sentence(&format!("{e:#}"));
            let _ = tokio::task::spawn_blocking(move || record_refresh(&s.auth.store, &w2, &l2, false, Some(&msg))).await;
            Err(e)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn refresh_inner(state: &Shared, workbook: &str, link: &SourceLink, conn: &LakeConnection, secret: Option<&lake::LakeSecret>, ctl: &LinkControl, run: &super::refreshes::Run, full: bool) -> Result<(Value, bool)> {
    let _ = read_user(conn)?;
    let actor = run.actor.as_str();
    let (mut client, table) = run
        .reading(state, async {
            let client = postgres::connect_read(&conn.config, secret).await?;
            let table = postgres::describe(&client, &link.schema, &link.source_table).await?;
            Ok((client, table))
        })
        .await?;
    same_shape(link, &table)?;
    let updated = link.updated_column.as_deref().map(|c| updated_column_ok(&table, c)).transpose()?;
    let now_snapshot: Option<String> = client.query_one("SELECT CASE WHEN current_setting('server_version_num')::int4 >= 130000 THEN pg_current_snapshot()::text END", &[]).await.ok().and_then(|r| r.get(0));
    let stale_full = updated.is_some() && ctl.last_full_at.is_none_or(|t| crate::auth::now_ms().saturating_sub(t) > FULL_EVERY_MS);
    let mut since = if full || !link.has_key() || ctl.reconcile || stale_full {
        Since::All
    } else {
        postgres::incremental_since(link.view, updated.map(|u| (u, link.high_water.as_deref())), link.snapshot.as_deref(), now_snapshot.as_deref())
    };
    loop {
        let file = scratch(state, workbook)?;
        let read = match run.reading(state, postgres::read_table(&mut client, &table, &since, updated, &file)).await {
            Ok(r) => r,
            Err(e) => {
                drop_scratch(&file);
                return Err(e);
            }
        };
        let mode = if since == Since::All { "full" } else { "incremental" };
        let (lid, f, a, m) = (link.id.clone(), file.clone(), actor.to_string(), mode.to_string());
        let (snap, high, rows, scheduled) = (read.snapshot.clone(), read.high_water.clone(), read.source_rows, run.scheduled);
        let merged = run.merging(state, workbook, move |wb| {
            let out = wb.refresh_source(&lid, &f, RefreshFacts { mode: &m, snapshot: Some(&snap), high_water: high.as_deref(), source_rows: rows, scheduled }, &a)?;
            Ok((out, wb.revision()?))
        })
        .await;
        drop_scratch(&file);
        match merged {
            Ok((out, revision)) => {
                // Rows that changed at the source without a write-back of the ledger: flagged
                // on the link, in the audit log and to the notification webhook.
                if let Some(d) = out.drift.as_ref().filter(|d| d.total() > 0) {
                    let report = DriftReport { at: crate::auth::now_ms(), mode: mode.to_string(), updated: d.updated, inserted: d.inserted, deleted: d.deleted, keys: d.keys.clone(), by: actor.to_string() };
                    record_drift(state, workbook, link, conn, &report).await;
                }
                let changed = out.inserted + out.updated + out.deleted > 0;
                if changed {
                    if let Ok(h) = state.get(workbook) {
                        let _ = h.events.send(crate::ws::Event::TablesChanged { origin: 0, revision });
                    }
                }
                let space = conn.space_id.clone();
                let body = json!({ "action": "source_refreshed", "table": out.table, "link": link.id, "mode": mode, "inserted": out.inserted, "updated": out.updated, "deleted": out.deleted,
                                   "source_ref": { "connection": conn.id, "kind": "postgres", "source": link.qualified(), "snapshot": read.snapshot, "rows": read.source_rows, "read": read.rows },
                                   "source_evidence": read_evidence("postgres", &conn.id, &link.qualified(), Some(read.snapshot.as_str()), read.source_rows),
                                   "drift": out.drift,
                                   "revision": revision, "replay": "a Postgres read is pinned by its snapshot marker and row count; the source has no time travel" });
                let mut v = json!({ "outcome": out, "snapshot": read.snapshot, "rows_read": read.rows, "source_rows": read.source_rows });
                // Every read a person asked for, and every read that changed rows, is receipted.
                if changed || !run.scheduled {
                    if let Some(r) = state.auth.receipt("read", Some(&space), Some(workbook), actor, body) {
                        v["receipt"] = json!({ "seq": r.seq, "hash": r.hash, "kid": r.kid });
                    }
                }
                return Ok((v, mode == "full"));
            }
            Err(e) if e.chain().any(|c| c.downcast_ref::<NeedsFullRefresh>().is_some()) && since != Since::All => {
                // Rows were deleted at the source: read it whole.
                since = Since::All;
                continue;
            }
            Err(e) => return Err(e),
        }
    }
}

// ------------------------------------------------------------------ write-back

/// The link a change writes back to: its target is a linked table whose write-back is on and
/// whose connection (in the workbook's space) has a write credential.
pub struct Writeback {
    pub link: SourceLink,
    pub connection: LakeConnection,
}

impl Writeback {
    /// "connection name: schema.table", as the review page says it.
    pub fn writes_to(&self) -> String {
        format!("{}: {}", self.connection.name, self.link.qualified())
    }

    /// Most rows one changeset may write to this source (per kind of target).
    pub fn max_rows(&self) -> u64 {
        super::connectors::max_rows(&self.connection.config.kind())
    }

    /// What the target promises, in a sentence (`connectors::guarantee`).
    pub fn guarantee(&self) -> &'static str {
        super::connectors::guarantee(&self.connection.config.kind())
    }
}

/// The link of the table `op` changes, when it has one.
pub fn linked_target(wb: &Workbook, op: &ChangeOp) -> Result<Option<SourceLink>> {
    if matches!(op, ChangeOp::SetDescriptions { .. } | ChangeOp::CreateTableFromQuery { .. } | ChangeOp::ImportFile { .. }) {
        return Ok(None);
    }
    let Ok(targets) = wb.change_targets(op) else { return Ok(None) };
    match targets.first() {
        Some(t) => wb.source_link_for_table(t),
        None => Ok(None),
    }
}

/// Whether `op` writes back, and where (called inside the workbook's job: control database
/// reads are blocking and short).
pub fn writeback_for(state: &Shared, workbook: &str, wb: &Workbook, op: &ChangeOp) -> Result<Option<Writeback>> {
    let Some(link) = linked_target(wb, op)? else { return Ok(None) };
    if !control(&state.auth.store, workbook, &link.id)?.writeback {
        return Ok(None);
    }
    let space = state.workbook_space(workbook)?;
    let connection = connection_of(state, &space, &link.connection)?;
    if !connection.has_write_credential {
        bail!(crate::auth::conflict(format!("write-back to {} is on, but its connection has no write credential; ask a space owner", link.qualified())));
    }
    Ok(Some(Writeback { link, connection }))
}

/// Refusals the source's rules give at proposal, as plain sentences.
pub fn refusal(e: &anyhow::Error) -> Option<String> {
    e.chain().find_map(|c| c.downcast_ref::<alephgrid_core::sources::WritebackRefused>()).map(|r| crate::http::sentence(&r.0))
}

// ------------------------------------------------------------------ HTTP

/// Who typed each waiting change, as `viewer` reads it: a name, or nothing for their own.
pub fn with_authors(state: &Shared, mut d: alephgrid_core::SourceDrafts, viewer: &str) -> alephgrid_core::SourceDrafts {
    let mut names: std::collections::HashMap<String, Option<String>> = Default::default();
    let all = d.cells.iter_mut().map(|c| &mut c.by).chain(d.inserts.iter_mut().map(|c| &mut c.by)).chain(d.deletes.iter_mut().map(|c| &mut c.by));
    for by in all {
        let Some(actor) = by.take().filter(|a| a != viewer) else { continue };
        *by = names
            .entry(actor)
            .or_insert_with_key(|a| {
                let person = a.strip_prefix("user:").and_then(|u| state.auth.store.user(u).ok().flatten()).map(|u| u.name);
                Some(person.unwrap_or_else(|| "someone else".into()))
            })
            .clone();
    }
    d
}

pub mod routes {
    use axum::extract::{Path, Query, State};
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::{Extension, Json};
    use serde::Deserialize;
    use serde_json::{json, Value};

    use crate::auth::{Cap, Principal};
    use crate::governance::refreshes;
    use crate::http::{blocking, ApiResult};
    use crate::ops::{Mode, Risk};
    use crate::sched::Class;
    use crate::state::Shared;

    async fn allowed(state: &Shared, p: &Principal, id: &str, cap: Cap) -> ApiResult<crate::auth::Space> {
        let (s, pp, w) = (state.clone(), p.clone(), id.to_string());
        blocking(move || s.require_workbook(&pp, &w, cap).map(|(sp, _)| sp)).await
    }

    /// People only, and never a token: reading a source or writing to the workbook from it.
    fn person(p: &Principal, what: &str) -> anyhow::Result<()> {
        crate::ops::authorize_risk(p, Risk::Write, Mode::Commit)?;
        if !p.is_person() {
            anyhow::bail!(crate::auth::forbidden(format!("{what}: only a signed-in person can")));
        }
        Ok(())
    }

    /// `GET /api/workbooks/{id}/sources`: the workbook's linked tables, with freshness,
    /// write-back and schedule.
    pub async fn list(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
        let space = allowed(&state, &p, &id, Cap::View).await?;
        let links = crate::governance::changesets::on_workbook(&state, &id, Class::Interactive, |wb| wb.source_links()).await?;
        let (s, w) = (state.clone(), id.clone());
        let out = blocking(move || {
            let mut out = Vec::new();
            for link in links {
                let control = super::control(&s.auth.store, &w, &link.id)?;
                let conn = crate::governance::lake::get(&s.auth.store, &link.connection)?.filter(|c| c.space_id == space.id);
                let guarantee = crate::governance::connectors::guarantee(&link.kind).to_string();
                let refreshing = crate::governance::refreshes::progress(&w, &link.id);
                out.push(super::LinkedTable { refreshing, connection_name: conn.as_ref().map(|c| c.name.clone()), can_write: conn.as_ref().is_some_and(|c| c.has_write_credential), link, control, guarantee });
            }
            Ok(out)
        })
        .await?;
        Ok(Json(json!(out)))
    }

    /// `GET /api/workbooks/{id}/sources/connections`: the space's connections a table can be
    /// linked from (names, kinds and the write-back guarantee only; editors).
    pub async fn connections(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
        let space = allowed(&state, &p, &id, Cap::Edit).await?;
        let s = state.clone();
        let list = blocking(move || crate::governance::lake::list(&s.auth.store, &space.id)).await?;
        Ok(Json(json!(list
            .into_iter()
            .filter(|c| c.config.is_readable())
            .map(|c| {
                let kind = c.config.kind();
                json!({ "id": c.id, "name": c.name, "kind": kind, "can_write": c.has_write_credential, "guarantee": crate::governance::connectors::guarantee(&kind) })
            })
            .collect::<Vec<_>>())))
    }

    #[derive(Deserialize)]
    pub struct BrowseQuery {
        connection: String,
    }

    /// `GET /api/workbooks/{id}/sources/browse?connection=`: the tables and views the
    /// connection's read credential may select (editors, people).
    pub async fn browse(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Query(q): Query<BrowseQuery>) -> ApiResult<Json<Value>> {
        let space = allowed(&state, &p, &id, Cap::Edit).await?;
        person(&p, "browse a source")?;
        let s = state.clone();
        let (conn, secret) = blocking(move || {
            let c = super::connection_of(&s, &space.id, &q.connection)?;
            let secret = crate::governance::lake::secret(&s.auth.store, &c.id)?;
            Ok((c, secret))
        })
        .await?;
        if conn.config.is_files() {
            let subject = crate::governance::broker::subject_of(&p, None);
            return Ok(Json(json!(crate::governance::sourceread::list_files(&state, &conn, subject.as_deref()).await?)));
        }
        if !conn.config.is_postgres() {
            let subject = crate::governance::broker::subject_of(&p, None);
            return Ok(Json(json!(crate::governance::connectors::list(&state, &conn, subject.as_deref()).await?)));
        }
        let client = crate::governance::postgres::connect_read(&conn.config, secret.as_ref()).await?;
        Ok(Json(json!(crate::governance::postgres::list_tables(&client).await?)))
    }

    #[derive(Deserialize)]
    pub struct LinkBody {
        connection: String,
        schema: String,
        /// The table, view, cell range or file to read; empty with `query`.
        #[serde(default)]
        table: String,
        /// A query over the tables of `schema` (Postgres, ADBC), whose result is read instead.
        #[serde(default)]
        query: Option<String>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        updated_column: Option<String>,
        /// Key columns by source name (a spreadsheet range's key column, an unenforced
        /// warehouse key, a Salesforce external id); empty: the source's own key.
        #[serde(default)]
        key: Vec<String>,
    }

    /// Either a table or a query: the query, trimmed, when it is one.
    fn one_of(table: &str, query: Option<String>) -> anyhow::Result<Option<String>> {
        let query = query.map(|q| q.trim().to_string()).filter(|q| !q.is_empty());
        if query.is_some() != table.trim().is_empty() {
            anyhow::bail!(crate::auth::bad_request("give a table or a query"));
        }
        Ok(query)
    }

    #[derive(Deserialize)]
    pub struct PreviewBody {
        connection: String,
        schema: String,
        #[serde(default)]
        table: String,
        #[serde(default)]
        query: Option<String>,
    }

    /// `POST /api/workbooks/{id}/sources/preview {connection, schema, table | query}`: the
    /// first rows and the columns as they would come in; nothing is added (editors, people).
    pub async fn preview(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<PreviewBody>) -> ApiResult<Json<Value>> {
        let space = allowed(&state, &p, &id, Cap::Edit).await?;
        person(&p, "read a source")?;
        let query = one_of(&b.table, b.query)?;
        let (s, sp, cid) = (state.clone(), space.id.clone(), b.connection.clone());
        let conn = blocking(move || super::connection_of(&s, &sp, &cid)).await?;
        let subject = crate::governance::broker::subject_of(&p, None);
        let v = crate::governance::sourceread::preview(&state, &id, &conn, subject.as_deref(), &b.schema, &b.table, query.as_deref()).await?;
        state.auth.record(&p, "source_previewed", &space, &id, json!({ "connection": conn.id, "schema": b.schema, "table": b.table, "query": query, "rows": v.rows.len() }));
        Ok(Json(json!(v)))
    }

    /// `POST /api/workbooks/{id}/sources {connection, schema, table | query, name?,
    /// updated_column?, key?}`: link a source table (editors, people; a `read` receipt). For Google Sheets and
    /// Excel online, `schema` is the sheet and `table` the cell range with its header row.
    pub async fn link(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<LinkBody>) -> ApiResult<Json<Value>> {
        let space = allowed(&state, &p, &id, Cap::Edit).await?;
        person(&p, "link a source table")?;
        let query = one_of(&b.table, b.query)?;
        let req = super::LinkRequest { query, connection: b.connection, schema: b.schema, table: b.table, name: b.name, updated_column: b.updated_column, key: b.key };
        let v = super::link(&state, &space, &id, &p.actor(), req, crate::governance::broker::subject_of(&p, None)).await?;
        state.auth.record(&p, "source_linked", &space, &id, json!({ "table": v["table"]["name"], "link": v["link"]["id"], "source": format!("{}.{}", v["link"]["schema"].as_str().unwrap_or(""), v["link"]["source_table"].as_str().unwrap_or("")), "query": v["link"]["query"] }));
        Ok(Json(v))
    }

    #[derive(Deserialize, Default)]
    pub struct RefreshBody {
        #[serde(default)]
        full: bool,
    }

    /// `POST /api/workbooks/{id}/sources/{link}/refresh {full?}` (editors, people).
    pub async fn refresh(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, link)): Path<(String, String)>, body: Option<Json<RefreshBody>>) -> ApiResult<Json<Value>> {
        let space = allowed(&state, &p, &id, Cap::Edit).await?;
        person(&p, "refresh a linked table")?;
        let full = body.map(|b| b.full).unwrap_or(false);
        let v = crate::governance::refreshes::run(&state, &space.id, &id, &link, &p.actor(), false, full, crate::governance::broker::subject_of(&p, None)).await?;
        state.auth.record(&p, "source_refreshed", &space, &id, json!({ "link": link, "outcome": v["outcome"] }));
        Ok(Json(v))
    }

    #[derive(Deserialize)]
    pub struct WritebackBody {
        enabled: bool,
        /// `read_committed` (default) or `serializable`: how the rows a change only read are
        /// guarded in the source transaction.
        #[serde(default)]
        isolation: Option<String>,
    }

    /// `PUT /api/workbooks/{id}/sources/{link}/writeback {enabled, isolation?}`: turn
    /// write-back on or off (space owners, people only, recent sign-in; a `decision` receipt).
    /// Turning it on checks the source now: a table with the same columns and primary key,
    /// types the server writes, a write credential that signs in, and the marker table
    /// `alephgrid.applied` that the write user may insert into and the read user may read
    /// (without it, write-back stays off).
    pub async fn writeback(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, link)): Path<(String, String)>, Json(b): Json<WritebackBody>) -> ApiResult<Json<Value>> {
        let space = allowed(&state, &p, &id, Cap::View).await?;
        {
            let (s, pp, sp) = (state.clone(), p.clone(), space.id.clone());
            blocking(move || {
                s.auth.require_space(&pp, &sp, Cap::ManageSpace)?;
                person(&pp, "turn write-back on or off")?;
                s.auth.require_recent_auth(&pp, "turn write-back to a source on or off")
            })
            .await?;
        }
        let lid = link.clone();
        let (found, local_types) = crate::governance::changesets::on_workbook(&state, &id, Class::Interactive, move |wb| {
            let l = wb.source_link(&lid)?.ok_or_else(|| crate::auth::not_found("no such linked table"))?;
            let cols = wb.columns(&l.table)?;
            let types: Vec<String> = l.columns.iter().map(|c| cols.iter().find(|x| x.name == c.name).map(|x| x.sql_type.clone()).unwrap_or_else(|| "VARCHAR".into())).collect();
            Ok((l, types))
        })
        .await?;
        let isolation = match b.isolation.as_deref() {
            None | Some("") | Some("read_committed") => None,
            Some(super::SERIALIZABLE) => Some(super::SERIALIZABLE.to_string()),
            Some(other) => return Err(crate::auth::bad_request(format!("isolation is read_committed or serializable, not {other:?}")).into()),
        };
        let (s, sp, cid) = (state.clone(), space.id.clone(), found.connection.clone());
        let (conn, write, read) = blocking(move || {
            let c = super::connection_of(&s, &sp, &cid)?;
            let w = crate::governance::lake::write_secret(&s.auth.store, &c.id)?;
            let r = crate::governance::lake::secret(&s.auth.store, &c.id)?;
            Ok((c, w, r))
        })
        .await?;
        // The isolation of the source transaction is a Postgres setting; other targets keep
        // their own (connectors::guarantee).
        let isolation = if conn.config.is_postgres() { isolation } else { None };
        if b.enabled && conn.config.is_read_only() {
            return Err(crate::auth::bad_request("tables of this kind of connection are read only; nothing is written back").into());
        }
        if b.enabled && !conn.config.is_postgres() {
            if write.is_none() {
                return Err(crate::auth::conflict(format!("the connection {:?} has no write credential; a space owner sets one in Lake connections", conn.name)).into());
            }
            crate::governance::connectors::check_writeback(&state, &conn, &found, local_types.clone()).await?;
        } else if b.enabled {
            let user = match (&conn.config, &write) {
                (crate::governance::lake::LakeConfig::Postgres { write_user: Some(u), .. }, Some(_)) => u.clone(),
                _ => return Err(crate::auth::conflict(format!("the connection {:?} has no write credential; a space owner sets one in Lake connections", conn.name)).into()),
            };
            if !found.has_key() || found.view {
                return Err(crate::auth::bad_request(format!("{} has no primary key; changes are written back only to tables with one", found.qualified())).into());
            }
            let client = crate::governance::postgres::connect(&conn.config, &user, write.as_ref().and_then(|w| w.secret.as_deref()), true).await?;
            let now = crate::governance::postgres::describe(&client, &found.schema, &found.source_table).await?;
            super::same_shape(&found, &now)?;
            crate::governance::postgres::write_target(&found, &now, &local_types)?;
            // The marker table makes every write happen at most once and keeps the evidence
            // after the source forgets the transaction: required (docs/OPERATIONS.md).
            if let Some(why) = crate::governance::postgres::marker_problem(&client, "write user", &["INSERT", "SELECT"]).await? {
                return Err(crate::auth::conflict(why).into());
            }
            // The reconciler asks with the read credential.
            let reader = crate::governance::postgres::connect_read(&conn.config, read.as_ref()).await?;
            if let Some(why) = crate::governance::postgres::marker_problem(&reader, "read user", &["SELECT"]).await? {
                return Err(crate::auth::conflict(why).into());
            }
        }
        // Off: the workbook first, which refuses while changes wait to be sent.
        if !b.enabled {
            let (lid, by) = (found.id.clone(), p.actor());
            crate::governance::changesets::on_workbook(&state, &id, Class::Interactive, move |wb| wb.set_source_writeback(&lid, false, &by)).await?;
        }
        let (s, w, l, sp, c, by, on, iso) = (state.clone(), id.clone(), found.id.clone(), space.id.clone(), conn.id.clone(), p.actor(), b.enabled, isolation.clone());
        let control = blocking(move || {
            s.auth.store.txn(|x| {
                super::ensure(x, &w, &l, &sp, &c)?;
                x.execute(
                    "UPDATE source_links SET writeback = ?, writeback_by = ?, writeback_at = ?, isolation = ? WHERE workbook = ? AND link_id = ?",
                    duckdb::params![on, by, crate::auth::now_ms() as i64, iso, w, l],
                )?;
                Ok(())
            })?;
            super::control(&s.auth.store, &w, &l)
        })
        .await?;
        // On: from now on what people type in the table waits until they send it.
        if b.enabled {
            let (lid, by) = (found.id.clone(), p.actor());
            crate::governance::changesets::on_workbook(&state, &id, Class::Interactive, move |wb| wb.set_source_writeback(&lid, true, &by)).await?;
        }
        if let Some(h) = state.controller.handle(&id) {
            let (events, sheets) = (h.events.clone(), crate::governance::changesets::on_workbook(&state, &id, Class::Interactive, |wb| wb.revision()).await?);
            let _ = events.send(crate::ws::Event::TablesChanged { origin: 0, revision: sheets });
            let _ = events.send(crate::ws::Event::SourceChanged { link: found.id.clone(), table: found.table.clone() });
        }
        let source = format!("{}: {}", conn.name, found.qualified());
        state.auth.audit(&p, if b.enabled { "source_writeback_enabled" } else { "source_writeback_disabled" }, Some(&space.org_id), Some(&space.id), Some(&id), json!({ "link": found.id, "table": found.table, "source": source }));
        let guarantee = crate::governance::connectors::guarantee(&conn.config.kind());
        let mut v = json!({ "control": control, "source": source, "guarantee": guarantee });
        if let Some(r) = state.auth.receipt(
            "decision",
            Some(&space.id),
            Some(&id),
            &p.actor(),
            json!({ "action": if b.enabled { "writeback_enabled" } else { "writeback_disabled" }, "table": found.table, "link": found.id, "connection": conn.id, "source": found.qualified(), "kind": conn.config.kind(), "guarantee": guarantee,
                    "isolation": if conn.config.is_postgres() { Some(isolation.as_deref().unwrap_or("read_committed")) } else { None },
                    "marker": if b.enabled && conn.config.is_postgres() { Some("alephgrid.applied") } else { None } }),
        ) {
            v["receipt"] = json!({ "seq": r.seq, "hash": r.hash, "kid": r.kid });
        }
        Ok(Json(v))
    }

    #[derive(Deserialize)]
    pub struct ScheduleBody {
        /// Minutes between refreshes.
        #[serde(default)]
        every_minutes: Option<u64>,
        /// Or once a day at `HH:MM`, by the clocks of `time_zone` (`Europe/Berlin`). With
        /// neither, the table is refreshed on request only.
        #[serde(default)]
        daily_at: Option<String>,
        #[serde(default)]
        time_zone: Option<String>,
    }

    /// `PUT /api/workbooks/{id}/sources/{link}/schedule {every_minutes | daily_at, time_zone}`
    /// (editors, people). It runs as the person who set it.
    pub async fn schedule(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, link)): Path<(String, String)>, Json(b): Json<ScheduleBody>) -> ApiResult<Json<Value>> {
        let space = allowed(&state, &p, &id, Cap::Edit).await?;
        person(&p, "schedule refreshes")?;
        if b.every_minutes.is_some() && b.daily_at.is_some() {
            return Err(crate::auth::bad_request("give minutes or a time of day, not both").into());
        }
        if let Some(m) = b.every_minutes {
            if !(super::MIN_REFRESH_MINUTES..=super::MAX_REFRESH_MINUTES).contains(&m) {
                return Err(crate::auth::bad_request(format!("refresh every {} to {} minutes", super::MIN_REFRESH_MINUTES, super::MAX_REFRESH_MINUTES)).into());
            }
        }
        let zone = match &b.daily_at {
            Some(at) => {
                refreshes::time_of_day(at)?;
                Some(refreshes::time_zone(b.time_zone.as_deref().unwrap_or("UTC"))?.name().to_string())
            }
            None => None,
        };
        let lid = link.clone();
        let found = crate::governance::changesets::on_workbook(&state, &id, Class::Interactive, move |wb| wb.source_link(&lid)).await?.ok_or_else(|| crate::auth::not_found("no such linked table"))?;
        let on = b.every_minutes.is_some() || b.daily_at.is_some();
        let (s, w, sp, by, daily) = (state.clone(), id.clone(), space.id.clone(), p.actor(), b.daily_at.clone());
        let (z, table, l) = (zone.clone(), found.table.clone(), found.id.clone());
        let control = blocking(move || {
            s.auth.store.txn(|x| {
                super::ensure(x, &w, &found.id, &sp, &found.connection)?;
                x.execute(
                    "UPDATE source_links SET refresh_minutes = ?, daily_at = ?, time_zone = ?, schedule_by = ?, failures = 0, paused = NULL, space_id = ? WHERE workbook = ? AND link_id = ?",
                    duckdb::params![b.every_minutes.map(|m| m as i64), daily, z, on.then_some(by), sp, w, found.id],
                )?;
                Ok(())
            })?;
            refreshes::plan_next(&s.auth.store, &w, &found.id)?;
            super::control(&s.auth.store, &w, &found.id)
        })
        .await?;
        if let Some(h) = state.controller.handle(&id) {
            let _ = h.events.send(crate::ws::Event::SourceChanged { link: l, table });
        }
        state.auth.record(&p, "source_schedule_set", &space, &id, json!({ "link": link, "every_minutes": b.every_minutes, "daily_at": b.daily_at, "time_zone": zone }));
        Ok(Json(json!(control)))
    }

    /// `POST /api/workbooks/{id}/sources/{link}/cancel`: stop the refresh that runs now; nothing
    /// is changed (editors, people).
    pub async fn cancel(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, link)): Path<(String, String)>) -> ApiResult<Json<Value>> {
        let space = allowed(&state, &p, &id, Cap::Edit).await?;
        person(&p, "cancel a refresh")?;
        let cancelled = refreshes::cancel(&id, &link);
        if cancelled {
            state.auth.record(&p, "source_refresh_cancelled", &space, &id, json!({ "link": link }));
        }
        Ok(Json(json!({ "cancelled": cancelled })))
    }

    #[derive(Deserialize, Default)]
    #[serde(default)]
    pub struct SendBody {
        /// [`alephgrid_core::drafts::SourceDrafts::digest`] of what the person looked at.
        digest: String,
    }

    /// `POST /api/workbooks/{id}/sources/{link}/send {digest}`: send everything that waits for
    /// this table to its source, in one transaction there, all of it or nothing (people who may
    /// decide; never a token). `digest` names what the person reviewed; when something else
    /// waits by now, the answer is 409 and nothing is sent. Returns `status`: `sent`; `conflict` (rows changed at the source: nothing
    /// was written, and the table was refreshed); `waiting` (the space's rules ask for another
    /// person); `sign` (confirm the changeset with a passkey); `unknown`.
    pub async fn send(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, link)): Path<(String, String)>, body: Option<Json<SendBody>>) -> ApiResult<Json<Value>> {
        let space = allowed(&state, &p, &id, Cap::Decide).await?;
        person(&p, "send changes to a source")?;
        let digest = body.map(|b| b.0.digest).unwrap_or_default();
        if digest.is_empty() {
            return Err(crate::auth::bad_request("say what you reviewed: the digest of the changes that wait").into());
        }
        let (s, pp) = (state.clone(), p.clone());
        let signs = blocking(move || crate::auth::passkeys::has_passkey(&s, &pp)).await?;
        if !signs {
            let (s, pp) = (state.clone(), p.clone());
            blocking(move || s.auth.require_recent_auth(&pp, "send changes to a source")).await?;
        }
        let v = crate::governance::changesets::propose_source_edits(&state, &p, &space, &id, &link, &digest).await?;
        let cs = v["changeset"].as_str().unwrap_or("").to_string();
        if signs {
            return Ok(Json(json!({ "status": "sign", "changeset": cs, "digest": v["digest"] })));
        }
        let done = match crate::governance::changesets::decide(&state, &p, &id, &cs, true, None).await {
            Ok(d) => d,
            Err(e) if matches!(e.downcast_ref::<crate::auth::Denied>(), Some(crate::auth::Denied::Forbidden(_))) => {
                return Ok(Json(json!({ "status": "waiting", "changeset": cs, "reason": crate::http::sentence(&format!("{e:#}")) })));
            }
            Err(e) => {
                // Nothing was written: what was typed still waits, and the proposal goes.
                crate::governance::changesets::withdraw_source_edits(&state, &p, &id, &cs, &format!("{e:#}")).await;
                return Err(e.into());
            }
        };
        let status = match done["state"].as_str().unwrap_or("") {
            "applied" => "sent",
            "pending" => "waiting",
            "unknown" => "unknown",
            _ => "conflict",
        };
        if status == "conflict" {
            // Read the source again, so that each row that moved shows both values.
            if let Err(e) = refreshes::run(&state, &space.id, &id, &link, &p.actor(), false, true, crate::governance::broker::subject_of(&p, None)).await {
                tracing::warn!("refreshing {link} after a refused send: {e:#}");
            }
        }
        Ok(Json(json!({ "status": status, "changeset": cs, "reason": done["reason"], "effect": done["effect"], "writeback": done["writeback"], "receipt": done["receipt"] })))
    }

    /// The statements that make the marker table and let both users use it.
    fn marker_ddl(conn: &crate::governance::lake::LakeConnection) -> String {
        let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
        let mut out = crate::governance::postgres::MARKER_DDL.to_string();
        if let crate::governance::lake::LakeConfig::Postgres { user, write_user: Some(w), .. } = &conn.config {
            out.push_str(&format!(" GRANT USAGE ON SCHEMA alephgrid TO {r}, {w}; GRANT SELECT ON alephgrid.applied TO {r}; GRANT SELECT, INSERT ON alephgrid.applied TO {w};", r = q(user), w = q(w)));
        }
        out
    }

    async fn owned(state: &Shared, p: &Principal, id: &str, link: &str, what: &str) -> ApiResult<(crate::auth::Space, alephgrid_core::SourceLink, crate::governance::lake::LakeConnection)> {
        let space = allowed(state, p, id, Cap::View).await?;
        let (s, pp, sp, w) = (state.clone(), p.clone(), space.id.clone(), what.to_string());
        blocking(move || {
            s.auth.require_space(&pp, &sp, Cap::ManageSpace)?;
            person(&pp, &w)
        })
        .await?;
        let lid = link.to_string();
        let found = crate::governance::changesets::on_workbook(state, id, Class::Interactive, move |wb| wb.source_link(&lid)).await?.ok_or_else(|| crate::auth::not_found("no such linked table"))?;
        let (s, sp, cid) = (state.clone(), space.id.clone(), found.connection.clone());
        let conn = blocking(move || super::connection_of(&s, &sp, &cid)).await?;
        Ok((space, found, conn))
    }

    /// `GET /api/workbooks/{id}/sources/{link}/writeback`: what is missing before write-back can
    /// be turned on (space owners, people): `key`, `credential` or `marker` in `needs`, why, and
    /// the statements that make the marker table.
    pub async fn writeback_check(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, link)): Path<(String, String)>) -> ApiResult<Json<Value>> {
        let (space, found, conn) = owned(&state, &p, &id, &link, "turn write-back on or off").await?;
        if conn.config.is_read_only() {
            return Err(crate::auth::bad_request("tables of this kind of connection are read only; nothing is written back").into());
        }
        let guarantee = crate::governance::connectors::guarantee(&conn.config.kind());
        let base = json!({ "source": format!("{}: {}", conn.name, found.qualified()), "guarantee": guarantee, "space": space.id, "connection": conn.id, "kind": conn.config.kind() });
        let answer = |needs: Option<&str>, why: Option<String>, ddl: Option<String>| {
            let mut v = base.clone();
            v["needs"] = json!(needs);
            v["why"] = json!(why);
            v["ddl"] = json!(ddl);
            Ok(Json(v))
        };
        if !found.has_key() || found.view || found.query.is_some() {
            return answer(Some("key"), Some(format!("{} has no primary key, so its rows cannot be told apart at the source.", found.qualified())), None);
        }
        if !conn.has_write_credential {
            return answer(Some("credential"), None, None);
        }
        if let crate::governance::lake::LakeConfig::Postgres { write_user: Some(user), .. } = &conn.config {
            let (s, cid) = (state.clone(), conn.id.clone());
            let write = blocking(move || crate::governance::lake::write_secret(&s.auth.store, &cid)).await?;
            let client = crate::governance::postgres::connect(&conn.config, user, write.as_ref().and_then(|w| w.secret.as_deref()), true).await?;
            if let Some(why) = crate::governance::postgres::marker_problem(&client, "write user", &["INSERT", "SELECT"]).await? {
                return answer(Some("marker"), Some(why), Some(marker_ddl(&conn)));
            }
        }
        answer(None, None, None)
    }

    /// `POST /api/workbooks/{id}/sources/{link}/marker`: make the marker table with the write
    /// credential, as the person was shown (space owners, people, recent sign-in; audited).
    pub async fn marker(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, link)): Path<(String, String)>) -> ApiResult<Json<Value>> {
        let (space, _, conn) = owned(&state, &p, &id, &link, "make the marker table").await?;
        let (s, pp, cid) = (state.clone(), p.clone(), conn.id.clone());
        let write = blocking(move || {
            s.auth.require_recent_auth(&pp, "make a table at a source")?;
            crate::governance::lake::write_secret(&s.auth.store, &cid)
        })
        .await?;
        let crate::governance::lake::LakeConfig::Postgres { write_user: Some(user), .. } = &conn.config else {
            return Err(crate::auth::bad_request("only a Postgres source with a write credential uses a marker table").into());
        };
        let ddl = marker_ddl(&conn);
        crate::governance::postgres::make_marker(&conn.config, user, write.as_ref().and_then(|w| w.secret.as_deref()), &ddl).await?;
        state.auth.record(&p, "source_marker_created", &space, &id, json!({ "link": link, "connection": conn.id }));
        Ok(Json(json!({ "created": true })))
    }

    /// `DELETE /api/workbooks/{id}/sources/{link}/drift`: dismiss the flag that rows changed at
    /// the source outside the ledger, once a person looked into it (editors, people; audited).
    pub async fn dismiss_drift(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, link)): Path<(String, String)>) -> ApiResult<impl IntoResponse> {
        let space = allowed(&state, &p, &id, Cap::Edit).await?;
        person(&p, "dismiss a drift flag")?;
        let (s, w, l) = (state.clone(), id.clone(), link.clone());
        let found = blocking(move || {
            s.auth.store.txn(|c| {
                let n = c.execute("UPDATE source_links SET drift = NULL WHERE workbook = ? AND link_id = ? AND drift IS NOT NULL", duckdb::params![w, l])?;
                Ok(n > 0)
            })
        })
        .await?;
        if !found {
            return Err(crate::auth::not_found("no drift flag on this linked table").into());
        }
        state.auth.record(&p, "source_drift_dismissed", &space, &id, json!({ "link": link }));
        Ok(StatusCode::NO_CONTENT)
    }

    /// `DELETE /api/workbooks/{id}/sources/{link}`: forget the link; the table stays as it is
    /// (editors, people).
    pub async fn unlink(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, link)): Path<(String, String)>) -> ApiResult<impl IntoResponse> {
        let space = allowed(&state, &p, &id, Cap::Edit).await?;
        person(&p, "unlink a table")?;
        let (lid, actor) = (link.clone(), p.actor());
        let gone = crate::governance::changesets::on_workbook(&state, &id, Class::Interactive, move |wb| wb.unlink_source(&lid, &actor)).await?;
        if !gone {
            return Err(crate::auth::not_found("no such linked table").into());
        }
        let (s, w, l) = (state.clone(), id.clone(), link.clone());
        blocking(move || super::forget(&s.auth.store, &w, &l)).await?;
        state.auth.record(&p, "source_unlinked", &space, &id, json!({ "link": link }));
        Ok(StatusCode::NO_CONTENT)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn schedule_bounds() {
        const { assert!(super::MIN_REFRESH_MINUTES >= 5 && super::MAX_REFRESH_MINUTES == 10_080) };
    }
}
