//! Linked tables on the server (docs/GOVERNED_SCALE_PLAN.md track E).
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
//!   before-image; then the workbook commits ([`apply`]). The source transaction id goes into
//!   the `change` receipt. The write credential is opened only on this path; agents and the
//!   web never see it, and a changeset written back cannot be reverted here (the source would
//!   keep it).
//!
//! Governance facts that must agree across a cluster live in the control database
//! (`source_links`: write-back on or off, the schedule, the last refresh and its error;
//! `source_writebacks`: every write-back with its source transaction id and outcome). What
//! travels with the workbook lives in the workbook.

use anyhow::{bail, Context, Result};
use duckdb::{params, OptionalExt};
use serde::Serialize;
use serde_json::{json, Value};

use alephgrid_core::sources::{NeedsFullRefresh, NewLink, RefreshFacts, SourceCommitted, WritebackRows};
use alephgrid_core::{ChangeOp, Changeset, Committed, SourceLink, Workbook};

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
    /// Why the last refresh failed, if it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_error: Option<String>,
    /// The source took a change the workbook could not record: the next refresh catches up.
    pub reconcile: bool,
}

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
    })
}

const CONTROL_COLS: &str = "writeback, writeback_by, writeback_at, refresh_minutes, next_refresh_at, last_refresh_at, last_full_at, last_error, reconcile";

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
                "UPDATE source_links SET last_refresh_at = ?, last_full_at = CASE WHEN ? THEN ? ELSE last_full_at END, last_error = NULL, reconcile = false WHERE workbook = ? AND link_id = ?",
                params![now, full, now, workbook, link],
            )?;
        } else {
            c.execute("UPDATE source_links SET last_error = ? WHERE workbook = ? AND link_id = ?", params![error, workbook, link])?;
        }
        Ok(())
    })
}

/// The write-back recorded for a changeset, if it was written to its source.
pub fn writeback_record(store: &crate::auth::Store, workbook: &str, changeset: &str) -> Result<Option<Value>> {
    store.txn(|c| {
        Ok(c.query_row(
            "SELECT source_table, source_txid, inserted, updated, deleted, method, status, detail, at_ms, connection_id FROM source_writebacks WHERE workbook = ? AND changeset = ? ORDER BY at_ms DESC LIMIT 1",
            params![workbook, changeset],
            |r| {
                Ok(json!({ "table": r.get::<_, String>(0)?, "transaction": r.get::<_, Option<String>>(1)?, "inserted": r.get::<_, i64>(2)?, "updated": r.get::<_, i64>(3)?,
                           "deleted": r.get::<_, i64>(4)?, "method": r.get::<_, String>(5)?, "status": r.get::<_, String>(6)?, "detail": r.get::<_, Option<String>>(7)?,
                           "at_ms": r.get::<_, i64>(8)?, "connection": r.get::<_, String>(9)? }))
            },
        )
        .optional()?)
    })
}

#[allow(clippy::too_many_arguments)]
fn record_writeback(store: &crate::auth::Store, workbook: &str, changeset: &str, link: &SourceLink, out: &Value, status: &str, detail: Option<&str>) -> Result<()> {
    let n = |k: &str| out[k].as_i64().unwrap_or(0);
    store.txn(|c| {
        c.execute(
            "INSERT INTO source_writebacks (workbook, changeset, link_id, connection_id, source_table, source_txid, inserted, updated, deleted, method, status, detail, at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                workbook,
                changeset,
                link.id,
                link.connection,
                link.qualified(),
                out["transaction"].as_str(),
                n("inserted"),
                n("updated"),
                n("deleted"),
                out["method"].as_str().unwrap_or(""),
                status,
                detail,
                crate::auth::now_ms() as i64
            ],
        )?;
        if status == "unreconciled" {
            c.execute("UPDATE source_links SET reconcile = true, next_refresh_at = ? WHERE workbook = ? AND link_id = ?", params![crate::auth::now_ms() as i64, workbook, link.id])?;
        }
        Ok(())
    })
}

// ------------------------------------------------------------------ connections

/// The connection of a link, if it still exists in the workbook's space.
fn connection_of(state: &Shared, space: &str, id: &str) -> Result<LakeConnection> {
    lake::get(&state.auth.store, id)?.filter(|c| c.space_id == space && c.config.is_postgres()).ok_or_else(|| crate::auth::not_found("the link's connection is gone (revoked, or in another space)"))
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
fn scratch(state: &Shared, workbook: &str) -> Result<std::path::PathBuf> {
    Ok(state.scratch_dir(crate::state::UPLOADS, workbook)?.join("source.parquet"))
}

fn drop_scratch(file: &std::path::Path) {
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
}

/// Link `schema.table` of a Postgres connection into the workbook as a new table.
pub async fn link(state: &Shared, space: &crate::auth::Space, workbook: &str, actor: &str, req: LinkRequest) -> Result<Value> {
    let (s, sp, cid) = (state.clone(), space.id.clone(), req.connection.clone());
    let (conn, secret) = tokio::task::spawn_blocking(move || -> Result<_> {
        let c = connection_of(&s, &sp, &cid)?;
        let secret = lake::secret(&s.auth.store, &c.id)?;
        Ok((c, secret))
    })
    .await
    ??;
    let mut client = postgres::connect_read(&conn.config, secret.as_ref()).await?;
    let table = postgres::describe(&client, &req.schema, &req.table).await?;
    let updated = req.updated_column.as_deref().filter(|c| !c.is_empty()).map(|c| updated_column_ok(&table, c)).transpose()?;
    let file = scratch(state, workbook)?;
    let read = postgres::read_table(&mut client, &table, &Since::All, updated, &file).await;
    let read = match read {
        Ok(r) => r,
        Err(e) => {
            drop_scratch(&file);
            return Err(e);
        }
    };
    let name = req.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| req.table.clone());
    let (w, a, f, cid, kind_view) = (workbook.to_string(), actor.to_string(), file.clone(), conn.id.clone(), table.view);
    let (schema, source_table, columns) = (table.schema.clone(), table.table.clone(), link_columns(&table));
    let (snapshot, high, rows, updated_name) = (read.snapshot.clone(), read.high_water.clone(), read.source_rows, req.updated_column.clone().filter(|c| !c.is_empty()));
    let done = super::changesets::on_workbook(state, workbook, Class::Bulk, move |wb| {
        let nl = NewLink {
            connection: &cid,
            kind: "postgres",
            schema: &schema,
            source_table: &source_table,
            view: kind_view,
            columns: &columns,
            updated_column: updated_name.as_deref(),
            snapshot: Some(&snapshot),
            high_water: high.as_deref(),
            source_rows: rows,
        };
        let (info, link) = wb.link_source(&f, &name, nl, &a)?;
        Ok((info, link, wb.revision()?))
    })
    .await;
    drop_scratch(&file);
    let (info, link, revision) = done.with_context(|| format!("linking {}.{} (nothing was changed)", req.schema, req.table))?;
    {
        let (s, w2, l, sp, c) = (state.clone(), w.clone(), link.id.clone(), space.id.clone(), conn.id.clone());
        tokio::task::spawn_blocking(move || s.auth.store.txn(|x| ensure(x, &w2, &l, &sp, &c))).await??;
        let (s, w2, l) = (state.clone(), w.clone(), link.id.clone());
        let _ = tokio::task::spawn_blocking(move || record_refresh(&s.auth.store, &w2, &l, true, None)).await;
    }
    if let Ok(h) = state.get(workbook) {
        let _ = h.events.send(crate::ws::Event::TablesChanged { origin: 0, revision });
    }
    let source_ref = json!({ "connection": conn.id, "kind": "postgres", "source": link.qualified(), "snapshot": link.snapshot, "rows": link.source_rows,
                             "key": link.columns.iter().filter(|c| c.key).map(|c| c.source.clone()).collect::<Vec<_>>() });
    let receipt = state.auth.receipt(
        "read",
        Some(&space.id),
        Some(workbook),
        actor,
        json!({ "action": "source_linked", "table": info.name, "link": link.id, "source_ref": source_ref, "revision": revision,
                "replay": "a Postgres read is pinned by its snapshot marker and row count; the source has no time travel" }),
    );
    let mut v = json!({ "table": info, "link": link });
    if let Some(r) = receipt {
        v["receipt"] = json!({ "seq": r.seq, "hash": r.hash, "kid": r.kid });
    }
    Ok(v)
}

/// Read a linked table again and merge it in. `full`: read every row even when changed rows
/// could be read alone. `actor`: the person, or `schedule`.
pub async fn refresh(state: &Shared, space: &str, workbook: &str, link_id: &str, actor: &str, full: bool) -> Result<Value> {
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
    let outcome = refresh_inner(state, workbook, &link, &conn, secret.as_ref(), &ctl, actor, full).await;
    let (s, w2, l2) = (state.clone(), w.clone(), link.id.clone());
    match outcome {
        Ok((v, was_full)) => {
            let _ = tokio::task::spawn_blocking(move || record_refresh(&s.auth.store, &w2, &l2, was_full, None)).await;
            Ok(v)
        }
        Err(e) => {
            let msg = crate::http::sentence(&format!("{e:#}"));
            let _ = tokio::task::spawn_blocking(move || record_refresh(&s.auth.store, &w2, &l2, false, Some(&msg))).await;
            Err(e)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn refresh_inner(state: &Shared, workbook: &str, link: &SourceLink, conn: &LakeConnection, secret: Option<&lake::LakeSecret>, ctl: &LinkControl, actor: &str, full: bool) -> Result<(Value, bool)> {
    let _ = read_user(conn)?;
    let mut client = postgres::connect_read(&conn.config, secret).await?;
    let table = postgres::describe(&client, &link.schema, &link.source_table).await?;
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
        let read = match postgres::read_table(&mut client, &table, &since, updated, &file).await {
            Ok(r) => r,
            Err(e) => {
                drop_scratch(&file);
                return Err(e);
            }
        };
        let mode = if since == Since::All { "full" } else { "incremental" };
        let (lid, f, a, m) = (link.id.clone(), file.clone(), actor.to_string(), mode.to_string());
        let (snap, high, rows) = (read.snapshot.clone(), read.high_water.clone(), read.source_rows);
        let merged = super::changesets::on_workbook(state, workbook, Class::Bulk, move |wb| {
            let out = wb.refresh_source(&lid, &f, RefreshFacts { mode: &m, snapshot: Some(&snap), high_water: high.as_deref(), source_rows: rows }, &a)?;
            Ok((out, wb.revision()?))
        })
        .await;
        drop_scratch(&file);
        match merged {
            Ok((out, revision)) => {
                let changed = out.inserted + out.updated + out.deleted > 0;
                if changed {
                    if let Ok(h) = state.get(workbook) {
                        let _ = h.events.send(crate::ws::Event::TablesChanged { origin: 0, revision });
                    }
                }
                let space = conn.space_id.clone();
                let body = json!({ "action": "source_refreshed", "table": out.table, "link": link.id, "mode": mode, "inserted": out.inserted, "updated": out.updated, "deleted": out.deleted,
                                   "source_ref": { "connection": conn.id, "kind": "postgres", "source": link.qualified(), "snapshot": read.snapshot, "rows": read.source_rows, "read": read.rows },
                                   "revision": revision, "replay": "a Postgres read is pinned by its snapshot marker and row count; the source has no time travel" });
                let mut v = json!({ "outcome": out, "snapshot": read.snapshot, "rows_read": read.rows, "source_rows": read.source_rows });
                // Every read a person asked for, and every read that changed rows, is receipted.
                if changed || actor != "schedule" {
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

/// Apply a changeset (inside the workbook's write job): written back to its source first when
/// its target writes back, else the ordinary apply. `rt`: the server's runtime, to talk to the
/// source from this blocking job.
#[allow(clippy::type_complexity)]
pub fn apply(state: &Shared, rt: &tokio::runtime::Handle, workbook: &str, wb: &mut Workbook, id: &str, actor: &str) -> Result<std::result::Result<(Changeset, Committed, Option<Value>), String>> {
    let cs = wb.changeset(id)?.ok_or_else(|| crate::auth::not_found("no such changeset"))?;
    let Some(w) = (if cs.state == "pending" { writeback_for(state, workbook, wb, &cs.op)? } else { None }) else {
        return Ok(wb.apply_changeset(id, actor)?.map(|(c, k)| (c, k, None)));
    };
    let user = match &w.connection.config {
        LakeConfig::Postgres { write_user: Some(u), .. } => u.clone(),
        _ => bail!(crate::auth::conflict("the connection has no write user")),
    };
    // The write credential, opened for this apply only.
    let secret = lake::write_secret(&state.auth.store, &w.connection.id)?.ok_or_else(|| crate::auth::conflict("the connection has no write credential"))?;
    let local_types: Vec<String> = {
        let cols = wb.columns(&w.link.table)?;
        w.link.columns.iter().map(|c| cols.iter().find(|x| x.name == c.name).map(|x| x.sql_type.clone()).unwrap_or_else(|| "VARCHAR".into())).collect()
    };
    let spec = w.link.writeback_spec(WRITEBACK_MAX_ROWS);
    // The digest of the rows the proposal's preview collected: what the person reviewed.
    let reviewed: Option<String> =
        state.auth.store.proposal(id).ok().flatten().filter(|p| p.workbook == workbook).and_then(|p| p.payload["source_digest"].as_str().filter(|d| !d.is_empty()).map(str::to_string));
    let (table, handle) = (w.link.qualified(), rt.clone());
    let mut target = postgres::PostgresTarget::new(w.connection.config.clone(), user, secret.secret.clone(), w.link.clone(), local_types);
    let commit = Box::new(move |rows: &WritebackRows| -> Result<Value> {
        use super::targets::ChangeTarget;
        let done = handle.block_on(target.apply(rows, reviewed.as_deref()))?;
        Ok(done.to_value(&table))
    });
    match wb.apply_changeset_writeback(id, actor, spec, commit) {
        Ok(Ok((c, k, out))) => {
            if let Err(e) = record_writeback(&state.auth.store, workbook, id, &w.link, &out, "applied", None) {
                tracing::error!("recording the write-back of changeset {id} to {}: {e:#}", w.link.qualified());
            }
            let mut out = out;
            out["source"] = json!(w.writes_to());
            out["connection"] = json!(w.connection.id);
            Ok(Ok((c, k, Some(out))))
        }
        Ok(Err(reason)) => Ok(Err(reason)),
        Err(e) => {
            if let Some(sc) = e.chain().find_map(|c| c.downcast_ref::<SourceCommitted>()) {
                // Loud: the source has the change, the workbook does not.
                tracing::error!(
                    workbook,
                    changeset = id,
                    source = %w.link.qualified(),
                    transaction = sc.source["transaction"].as_str().unwrap_or(""),
                    "write-back committed at the source but the workbook could not record it: {}; the next refresh reconciles",
                    sc.error
                );
                let _ = record_writeback(&state.auth.store, workbook, id, &w.link, &sc.source, "unreconciled", Some(&sc.error));
                let detail = json!({ "changeset": id, "source": w.link.qualified(), "transaction": sc.source["transaction"], "error": sc.error });
                let _ = state.auth.store.audit(&crate::auth::store::Audit { actor: actor, action: "writeback_unreconciled", org_id: None, space_id: Some(&w.connection.space_id), workbook: Some(workbook), denied: false, detail: detail.clone() });
                state.auth.receipt("change", Some(&w.connection.space_id), Some(workbook), actor, json!({ "changeset": id, "state": "failed", "writeback": "unreconciled", "source": sc.source, "error": sc.error,
                    "replay": "the source committed this change; the workbook did not. The next refresh brings the source's rows in." }));
            }
            Err(e)
        }
    }
}

/// What the review page says about where a change goes: "This writes to <source> on
/// approval", or that it changes only the workbook's copy of a linked table.
pub fn review_view(state: &Shared, workbook: &str, link: Option<&SourceLink>, cs: &Changeset) -> Result<Value> {
    let recorded = writeback_record(&state.auth.store, workbook, &cs.id)?;
    let Some(link) = link else {
        return Ok(recorded.map(|r| json!({ "written": r })).unwrap_or(Value::Null));
    };
    let ctl = control(&state.auth.store, workbook, &link.id)?;
    let space = state.workbook_space(workbook)?;
    let conn = lake::get(&state.auth.store, &link.connection)?.filter(|c| c.space_id == space);
    let source = format!("{}: {}", conn.as_ref().map(|c| c.name.as_str()).unwrap_or("a revoked connection"), link.qualified());
    let mut v = json!({ "source": source, "table": link.table, "writes": ctl.writeback, "link": link.id });
    v["note"] = json!(match (cs.state.as_str(), ctl.writeback, &recorded) {
        (_, _, Some(r)) if r["status"] == "applied" => format!("Written to {source} in source transaction {}.", r["transaction"].as_str().unwrap_or("?")),
        (_, _, Some(r)) if r["status"] == "unreconciled" => format!("Written to {source} in source transaction {}, but the workbook could not record it; the next refresh brings it in.", r["transaction"].as_str().unwrap_or("?")),
        ("pending", true, _) => format!("This writes to {source} on approval."),
        ("pending", false, _) => format!("This changes the workbook's copy of {source} only; the next refresh replaces it with the source's rows."),
        _ => String::new(),
    });
    if let Some(r) = recorded {
        v["written"] = r;
    }
    Ok(v)
}

/// A changeset written to its source is not reverted here: the source would keep the change.
pub fn refuse_revert(state: &Shared, workbook: &str, changeset: &str) -> Result<()> {
    if let Some(r) = writeback_record(&state.auth.store, workbook, changeset)? {
        if r["status"] == "applied" {
            bail!(crate::auth::conflict(format!(
                "this change was written to {} in source transaction {}; reverting it here would not take it back there. Propose the opposite change instead",
                r["table"].as_str().unwrap_or("its source"),
                r["transaction"].as_str().unwrap_or("?")
            )));
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ the schedule

/// Run scheduled refreshes until shutdown: every 30 seconds, each due link (and each link a
/// write-back left to reconcile) is claimed in the control database, so two nodes never run
/// the same one, and refreshed as a bulk job on its workbook. A node that does not hold the
/// workbook gives the claim back.
pub fn start_schedule(state: &Shared) -> tokio::task::JoinHandle<()> {
    let s = state.clone();
    tokio::spawn(async move {
        loop {
            for _ in 0..6 {
                if s.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
            let st = s.clone();
            let due = match tokio::task::spawn_blocking(move || due(&st.auth.store, crate::auth::now_ms())).await {
                Ok(Ok(d)) => d,
                _ => continue,
            };
            for d in due {
                if s.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                let next = crate::auth::now_ms() + d.minutes.unwrap_or(MIN_REFRESH_MINUTES) * 60_000;
                let (st, w, l, was) = (s.clone(), d.workbook.clone(), d.link.clone(), d.next);
                let claimed = tokio::task::spawn_blocking(move || claim(&st.auth.store, &w, &l, was, next)).await.ok().and_then(|r| r.ok()).unwrap_or(false);
                if !claimed {
                    continue;
                }
                match refresh(&s, &d.space, &d.workbook, &d.link, "schedule", false).await {
                    Ok(_) => {}
                    Err(e) if e.chain().any(|c| c.downcast_ref::<crate::runtime::RuntimeFailure>().is_some_and(|f| f.kind == crate::runtime::FailureKind::OwnedElsewhere)) => {
                        let (st, w, l) = (s.clone(), d.workbook.clone(), d.link.clone());
                        let _ = tokio::task::spawn_blocking(move || claim(&st.auth.store, &w, &l, Some(next), crate::auth::now_ms())).await;
                    }
                    Err(e) => tracing::warn!("scheduled refresh of linked table {} in workbook {}: {e:#}", d.link, d.workbook),
                }
            }
        }
    })
}

struct Due {
    workbook: String,
    link: String,
    space: String,
    minutes: Option<u64>,
    next: Option<u64>,
}

fn due(store: &crate::auth::Store, now: u64) -> Result<Vec<Due>> {
    store.txn(|c| {
        let mut s = c.prepare(
            "SELECT workbook, link_id, space_id, refresh_minutes, next_refresh_at FROM source_links
             WHERE (refresh_minutes IS NOT NULL AND coalesce(next_refresh_at, 0) <= ?) OR reconcile ORDER BY coalesce(next_refresh_at, 0) LIMIT 50",
        )?;
        let r = s.query_map(params![now as i64], |r| {
            Ok(Due { workbook: r.get(0)?, link: r.get(1)?, space: r.get(2)?, minutes: r.get::<_, Option<i64>>(3)?.map(|m| m.max(0) as u64), next: r.get::<_, Option<i64>>(4)?.map(|m| m.max(0) as u64) })
        })?;
        Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
    })
}

/// Move a link's next refresh from `was` to `next`, only if no other node moved it first.
fn claim(store: &crate::auth::Store, workbook: &str, link: &str, was: Option<u64>, next: u64) -> Result<bool> {
    store.txn(|c| {
        let n = c.execute(
            "UPDATE source_links SET next_refresh_at = ? WHERE workbook = ? AND link_id = ? AND coalesce(next_refresh_at, -1) = ?",
            params![next as i64, workbook, link, was.map(|w| w as i64).unwrap_or(-1)],
        )?;
        Ok(n == 1)
    })
}

// ------------------------------------------------------------------ HTTP

pub mod routes {
    use axum::extract::{Path, Query, State};
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::{Extension, Json};
    use serde::Deserialize;
    use serde_json::{json, Value};

    use crate::auth::{Cap, Principal};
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
                out.push(super::LinkedTable { connection_name: conn.as_ref().map(|c| c.name.clone()), can_write: conn.as_ref().is_some_and(|c| c.has_write_credential), link, control });
            }
            Ok(out)
        })
        .await?;
        Ok(Json(json!(out)))
    }

    /// `GET /api/workbooks/{id}/sources/connections`: the space's Postgres connections a table
    /// can be linked from (names only; editors).
    pub async fn connections(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
        let space = allowed(&state, &p, &id, Cap::Edit).await?;
        let s = state.clone();
        let list = blocking(move || Ok(crate::governance::lake::list(&s.auth.store, &space.id)?)).await?;
        Ok(Json(json!(list.into_iter().filter(|c| c.config.is_postgres()).map(|c| json!({ "id": c.id, "name": c.name, "can_write": c.has_write_credential })).collect::<Vec<_>>())))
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
        let client = crate::governance::postgres::connect_read(&conn.config, secret.as_ref()).await?;
        Ok(Json(json!(crate::governance::postgres::list_tables(&client).await?)))
    }

    #[derive(Deserialize)]
    pub struct LinkBody {
        connection: String,
        schema: String,
        table: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        updated_column: Option<String>,
    }

    /// `POST /api/workbooks/{id}/sources {connection, schema, table, name?, updated_column?}`:
    /// link a source table (editors, people; a `read` receipt).
    pub async fn link(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<LinkBody>) -> ApiResult<Json<Value>> {
        let space = allowed(&state, &p, &id, Cap::Edit).await?;
        person(&p, "link a source table")?;
        let req = super::LinkRequest { connection: b.connection, schema: b.schema, table: b.table, name: b.name, updated_column: b.updated_column };
        let v = super::link(&state, &space, &id, &p.actor(), req).await?;
        state.auth.record(&p, "source_linked", &space, &id, json!({ "table": v["table"]["name"], "link": v["link"]["id"], "source": format!("{}.{}", v["link"]["schema"].as_str().unwrap_or(""), v["link"]["source_table"].as_str().unwrap_or("")) }));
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
        let v = super::refresh(&state, &space.id, &id, &link, &p.actor(), full).await?;
        state.auth.record(&p, "source_refreshed", &space, &id, json!({ "link": link, "outcome": v["outcome"] }));
        Ok(Json(v))
    }

    #[derive(Deserialize)]
    pub struct WritebackBody {
        enabled: bool,
    }

    /// `PUT /api/workbooks/{id}/sources/{link}/writeback {enabled}`: turn write-back on or
    /// off (space owners, people only, recent sign-in; a `decision` receipt). Turning it on
    /// checks the source now: a table with the same columns and primary key, types the server
    /// writes, and a write credential that signs in.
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
        let (s, sp, cid) = (state.clone(), space.id.clone(), found.connection.clone());
        let (conn, write) = blocking(move || {
            let c = super::connection_of(&s, &sp, &cid)?;
            let w = crate::governance::lake::write_secret(&s.auth.store, &c.id)?;
            Ok((c, w))
        })
        .await?;
        if b.enabled {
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
        }
        let (s, w, l, sp, c, by, on) = (state.clone(), id.clone(), found.id.clone(), space.id.clone(), conn.id.clone(), p.actor(), b.enabled);
        let control = blocking(move || {
            s.auth.store.txn(|x| {
                super::ensure(x, &w, &l, &sp, &c)?;
                x.execute(
                    "UPDATE source_links SET writeback = ?, writeback_by = ?, writeback_at = ? WHERE workbook = ? AND link_id = ?",
                    duckdb::params![on, by, crate::auth::now_ms() as i64, w, l],
                )?;
                Ok(())
            })?;
            super::control(&s.auth.store, &w, &l)
        })
        .await?;
        let source = format!("{}: {}", conn.name, found.qualified());
        state.auth.audit(&p, if b.enabled { "source_writeback_enabled" } else { "source_writeback_disabled" }, Some(&space.org_id), Some(&space.id), Some(&id), json!({ "link": found.id, "table": found.table, "source": source }));
        let mut v = json!({ "control": control, "source": source });
        if let Some(r) = state.auth.receipt(
            "decision",
            Some(&space.id),
            Some(&id),
            &p.actor(),
            json!({ "action": if b.enabled { "writeback_enabled" } else { "writeback_disabled" }, "table": found.table, "link": found.id, "connection": conn.id, "source": found.qualified() }),
        ) {
            v["receipt"] = json!({ "seq": r.seq, "hash": r.hash, "kid": r.kid });
        }
        Ok(Json(v))
    }

    #[derive(Deserialize)]
    pub struct ScheduleBody {
        /// Minutes between refreshes; `null` stops the schedule.
        #[serde(default)]
        every_minutes: Option<u64>,
    }

    /// `PUT /api/workbooks/{id}/sources/{link}/schedule {every_minutes}` (editors, people).
    pub async fn schedule(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, link)): Path<(String, String)>, Json(b): Json<ScheduleBody>) -> ApiResult<Json<Value>> {
        let space = allowed(&state, &p, &id, Cap::Edit).await?;
        person(&p, "schedule refreshes")?;
        if let Some(m) = b.every_minutes {
            if !(super::MIN_REFRESH_MINUTES..=super::MAX_REFRESH_MINUTES).contains(&m) {
                return Err(crate::auth::bad_request(format!("refresh every {} to {} minutes", super::MIN_REFRESH_MINUTES, super::MAX_REFRESH_MINUTES)).into());
            }
        }
        let lid = link.clone();
        let found = crate::governance::changesets::on_workbook(&state, &id, Class::Interactive, move |wb| wb.source_link(&lid)).await?.ok_or_else(|| crate::auth::not_found("no such linked table"))?;
        let (s, w, sp) = (state.clone(), id.clone(), space.id.clone());
        let control = blocking(move || {
            s.auth.store.txn(|x| {
                super::ensure(x, &w, &found.id, &sp, &found.connection)?;
                let next = b.every_minutes.map(|m| (crate::auth::now_ms() + m * 60_000) as i64);
                x.execute("UPDATE source_links SET refresh_minutes = ?, next_refresh_at = ? WHERE workbook = ? AND link_id = ?", duckdb::params![b.every_minutes.map(|m| m as i64), next, w, found.id])?;
                Ok(())
            })?;
            super::control(&s.auth.store, &w, &found.id)
        })
        .await?;
        state.auth.record(&p, "source_schedule_set", &space, &id, json!({ "link": link, "every_minutes": b.every_minutes }));
        Ok(Json(json!(control)))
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
        assert!(super::MIN_REFRESH_MINUTES >= 5 && super::MAX_REFRESH_MINUTES == 10_080);
    }
}
