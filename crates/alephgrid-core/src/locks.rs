//! Period locks: a table's rows dated on or before a day that no change may touch
//! (docs/GOVERNED_SCALE_PLAN.md B2).
//!
//! A lock is `(table, date column, through)`, kept in the workbook (`_rf_period_locks`,
//! storage format 11). Every table change that keeps undo copies (cell edits, added and
//! deleted rows, SQL changes, so every changeset too, and undo itself) counts, inside its
//! transaction, the rows it touches whose date is on or before a lock: before the change (the
//! rows it targets) and after it (the rows it changed or added). Any count above zero refuses
//! the change with [`NotAllowed`] and a plain reason. Counting runs over the rows the change
//! touches, never the whole table.
//!
//! Locking records a proof: the number of locked rows and a digest over them, which the server
//! writes into a receipt. [`Workbook::verify_period_lock`] recomputes both later and says
//! whether the locked rows changed (through a path locks do not cover, or a column change).
//!
//! Paths that keep no undo copies are covered too:
//!
//! * finding and replacing in a table (its apply is an SQL change; taking it back is checked
//!   against the rows it restores), and refreshing a materialized or linked table: the locked
//!   rows' values before and after must be equal (a refresh gives rows new ids, so the
//!   comparison is by values), else the refresh is refused and nothing changes;
//! * transforms write a new table and never change their source; one may not replace a table
//!   with locked rows;
//! * schema changes: while a lock holds rows of a table, its stored columns cannot be added,
//!   removed or retyped and the table cannot be dropped. Renaming a column or the table is
//!   allowed: the lock follows the new names.
//!
//! The proof of a lock set from this version on (`v2:` in front of the digest) hashes each
//! locked row's values in column order, without the row id or column names, so a rename or a
//! refresh that keeps the values keeps the proof. Older locks keep their first proof.

use anyhow::{anyhow, bail, Result};
use duckdb::{params, OptionalExt};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sql::{ident, lit};
use crate::sqlpolicy::NotAllowed;
use crate::storage::{self, ORD};
use crate::workbook::Workbook;

/// Locks one workbook may keep.
pub const MAX_LOCKS: usize = 50;

/// A period lock as stored.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct PeriodLock {
    pub id: String,
    pub table: String,
    pub date_column: String,
    /// The last locked day (`YYYY-MM-DD`): rows dated on or before it are locked.
    pub through: String,
    /// Locked rows when the lock was set.
    #[ts(type = "number")]
    pub rows: u64,
    /// SHA-256 over the locked rows when the lock was set (the proof).
    pub digest: String,
    #[serde(default)]
    pub note: String,
    pub author: String,
    #[ts(type = "number")]
    pub created_at: u64,
}

/// A lock's proof recomputed now.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct LockVerification {
    pub lock: PeriodLock,
    /// The locked rows are exactly as they were when the lock was set.
    pub intact: bool,
    #[ts(type = "number")]
    pub rows_now: u64,
    pub digest_now: String,
}

fn refuse(msg: impl Into<String>) -> anyhow::Error {
    anyhow!(NotAllowed(msg.into()))
}

fn lock_row(r: &duckdb::Row) -> duckdb::Result<PeriodLock> {
    Ok(PeriodLock {
        id: r.get(0)?,
        table: r.get(1)?,
        date_column: r.get(2)?,
        through: r.get(3)?,
        rows: r.get::<_, i64>(4)? as u64,
        digest: r.get(5)?,
        note: r.get(6)?,
        author: r.get(7)?,
        created_at: r.get::<_, i64>(8)? as u64,
    })
}

const LOCK_COLS: &str = "id, table_name, date_column, CAST(through AS VARCHAR), rows, digest, note, author, created_at";

/// The condition a row of the locked period meets.
fn locked(lock: &PeriodLock) -> String {
    format!("TRY_CAST({} AS DATE) <= CAST({} AS DATE)", ident(&lock.date_column), lit(&lock.through))
}

/// Prefix of a values-only proof.
const V2: &str = "v2:";

/// The values of each locked row in a table's stored column order, without its id or names.
fn values_select(conn: &duckdb::Connection, table: &str, lock: &PeriodLock) -> Result<String> {
    let mut s = conn.prepare(
        "SELECT column_name FROM duckdb_columns() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = ? AND column_name NOT IN ('_rf_id', '_rf_ord') ORDER BY column_index",
    )?;
    let cols: Vec<String> = s.query_map(params![table], |r| r.get::<_, String>(0))?.collect::<duckdb::Result<Vec<_>>>()?;
    let row = if cols.is_empty() { "row(NULL)".to_string() } else { format!("row({})", cols.iter().map(|c| ident(c)).collect::<Vec<_>>().join(", ")) };
    Ok(format!("SELECT md5(CAST({row} AS VARCHAR)) AS h FROM main.{} WHERE {}", ident(table), locked(lock)))
}

/// What the locks of one table hold now, by values: (lock id, rows, digest).
pub(crate) type LockState = Vec<(String, u64, String)>;

impl Workbook {
    /// Every period lock, by table and day.
    pub fn period_locks(&self) -> Result<Vec<PeriodLock>> {
        let mut s = self.conn.prepare(&format!("SELECT {LOCK_COLS} FROM _rf_period_locks ORDER BY lower(table_name), through, id"))?;
        let r = s.query_map([], lock_row)?;
        Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
    }

    fn locks_of(&self, table: &str) -> Result<Vec<PeriodLock>> {
        let mut s = self.conn.prepare(&format!("SELECT {LOCK_COLS} FROM _rf_period_locks WHERE lower(table_name) = lower(?) ORDER BY through DESC"))?;
        let r = s.query_map(params![table], lock_row)?;
        Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
    }

    /// The number of locked rows and their digest: by values for `v2:` proofs, else (older
    /// locks) over every stored column but the order key.
    fn lock_proof(&self, lock: &PeriodLock) -> Result<(u64, String)> {
        if lock.digest.is_empty() || lock.digest.starts_with(V2) {
            let (n, d) = self.values_proof(lock)?;
            return Ok((n, format!("{V2}{d}")));
        }
        let sql = format!(
            "SELECT count(*), coalesce(sha256(string_agg(h, ',' ORDER BY h)), '') FROM (SELECT md5(CAST(x AS VARCHAR)) AS h FROM (SELECT * EXCLUDE ({ORD}) FROM main.{} WHERE {}) x)",
            ident(&lock.table),
            locked(lock)
        );
        let (n, d): (i64, String) = self.conn.query_row(&sql, [], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok((n as u64, d))
    }

    /// The locked rows' count and a digest of their values only.
    fn values_proof(&self, lock: &PeriodLock) -> Result<(u64, String)> {
        let q = values_select(&self.conn, &lock.table, lock)?;
        let (n, d): (i64, String) = self.conn.query_row(&format!("SELECT count(*), coalesce(sha256(string_agg(h, ',' ORDER BY h)), '') FROM ({q})"), [], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok((n as u64, d))
    }

    /// What the locks of `table` hold now, by values (empty without locks). Taken before a
    /// path that keeps no undo copies; [`Self::refuse_locked_values_changed`] compares after.
    pub(crate) fn lock_state(&self, table: &str) -> Result<LockState> {
        let mut out = Vec::new();
        for lock in self.locks_of(table)? {
            if self.date_column_gone(table, &lock)? {
                bail!(refuse(format!(
                    "{table:?} has a period lock through {} on column {:?}, which no longer exists; a person who decides on changes must remove or replace the lock first",
                    lock.through, lock.date_column
                )));
            }
            let (n, d) = self.values_proof(&lock)?;
            out.push((lock.id.clone(), n, d));
        }
        Ok(out)
    }

    /// Refuse when the locked rows of `table` no longer hold the values they held in `before`.
    pub(crate) fn refuse_locked_values_changed(&self, table: &str, before: &LockState, what: &str) -> Result<()> {
        for lock in self.locks_of(table)? {
            let Some((_, n0, d0)) = before.iter().find(|(id, _, _)| *id == lock.id) else { continue };
            let (n1, d1) = self.values_proof(&lock)?;
            if (n1, &d1) != (*n0, d0) {
                bail!(refuse(format!(
                    "{what} would change rows of {table:?} dated on or before {} ({:?}; {n0} locked rows before, {n1} after), and that period is locked; nothing was changed. Ask a person who decides on changes to remove the lock first.",
                    lock.through, lock.date_column
                )));
            }
        }
        Ok(())
    }

    /// Refuse a schema change of `table` while a lock holds rows of it (`what` says which).
    pub(crate) fn refuse_schema_change(&self, table: &str, what: &str) -> Result<()> {
        for lock in self.locks_of(table)? {
            if self.date_column_gone(table, &lock)? {
                continue;
            }
            let n: i64 = self.conn.query_row(&format!("SELECT count(*) FROM main.{} WHERE {}", ident(table), locked(&lock)), [], |r| r.get(0))?;
            if n > 0 {
                bail!(refuse(format!(
                    "{table:?} has {n} row{} locked through {} ({:?}), so its columns cannot be {what} while the lock holds; renaming a column is allowed. Ask a person who decides on changes to remove the lock first.",
                    if n == 1 { "" } else { "s" },
                    lock.through,
                    lock.date_column
                )));
            }
        }
        Ok(())
    }

    fn date_column_gone(&self, table: &str, lock: &PeriodLock) -> Result<bool> {
        let present: i64 = self.conn.query_row(
            "SELECT count(*) FROM duckdb_columns() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = ? AND column_name = ?",
            params![table, lock.date_column],
            |r| r.get(0),
        )?;
        Ok(present == 0)
    }

    /// Locks follow a renamed table.
    pub(crate) fn locks_follow_table(&self, from: &str, to: &str) -> Result<()> {
        self.conn.execute("UPDATE _rf_period_locks SET table_name = ? WHERE lower(table_name) = lower(?)", params![to, from])?;
        Ok(())
    }

    /// Locks follow a renamed date column.
    pub(crate) fn locks_follow_column(&self, table: &str, from: &str, to: &str) -> Result<()> {
        self.conn.execute("UPDATE _rf_period_locks SET date_column = ? WHERE lower(table_name) = lower(?) AND date_column = ?", params![to, table, from])?;
        Ok(())
    }

    /// Lock `table`'s rows whose `date_column` is on or before `through` (a day). Returns the
    /// lock with its proof.
    pub fn lock_period(&mut self, table: &str, date_column: &str, through: &str, note: &str, author: &str) -> Result<PeriodLock> {
        let table = storage::user_tables(&self.conn)?
            .into_iter()
            .find(|t| t.eq_ignore_ascii_case(table.trim()))
            .ok_or_else(|| refuse(format!("there is no table named {:?} in this workbook", table.trim())))?;
        let (column, ty): (String, String) = self
            .conn
            .query_row(
                "SELECT column_name, data_type FROM duckdb_columns() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = ? AND lower(column_name) = lower(?) AND column_name NOT IN ('_rf_id', '_rf_ord')",
                params![table, date_column.trim()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| refuse(format!("{table:?} has no stored column {:?} (formula columns cannot hold a lock)", date_column.trim())))?;
        let t = ty.to_ascii_uppercase();
        if !(t == "DATE" || t.starts_with("TIMESTAMP") && !t.contains("TIME ZONE") || t == "VARCHAR") {
            bail!(refuse(format!("a lock needs a date column; {column:?} is {ty}")));
        }
        let day: Option<String> = self.conn.query_row("SELECT CAST(TRY_CAST(? AS DATE) AS VARCHAR)", params![through.trim()], |r| r.get(0))?;
        let through = day.ok_or_else(|| refuse(format!("{:?} is not a day; write it as YYYY-MM-DD", through.trim())))?;
        if note.chars().count() > 1_000 {
            bail!(refuse("keep a lock's note under 1,000 characters"));
        }
        if self.period_locks()?.len() >= MAX_LOCKS {
            bail!(refuse(format!("a workbook keeps at most {MAX_LOCKS} period locks")));
        }
        let id: String = self.conn.query_row("SELECT substr(replace(CAST(gen_random_uuid() AS VARCHAR), '-', ''), 1, 12)", [], |r| r.get(0))?;
        // An empty digest asks for the values-only proof (`v2:`).
        let mut lock = PeriodLock { id, table, date_column: column, through, rows: 0, digest: String::new(), note: note.trim().to_string(), author: author.to_string(), created_at: storage::now_ms() };
        self.mutating("lock_period", None, |wb| {
            let (rows, digest) = wb.lock_proof(&lock)?;
            lock.rows = rows;
            lock.digest = digest;
            wb.conn.execute(
                "INSERT INTO _rf_period_locks (id, table_name, date_column, through, rows, digest, note, author, created_at) VALUES (?, ?, ?, CAST(? AS DATE), ?, ?, ?, ?, ?)",
                params![lock.id, lock.table, lock.date_column, lock.through, lock.rows as i64, lock.digest, lock.note, lock.author, lock.created_at as i64],
            )?;
            Ok(())
        })?;
        Ok(lock)
    }

    /// Remove a lock; the lock as it was, or None when there is none with this id.
    pub fn unlock_period(&mut self, id: &str) -> Result<Option<PeriodLock>> {
        let Some(lock) = self.period_locks()?.into_iter().find(|l| l.id == id) else { return Ok(None) };
        self.mutating("unlock_period", None, |wb| {
            wb.conn.execute("DELETE FROM _rf_period_locks WHERE id = ?", params![id])?;
            Ok(())
        })?;
        Ok(Some(lock))
    }

    /// Recompute a lock's proof and compare it with the one recorded when it was set.
    pub fn verify_period_lock(&self, id: &str) -> Result<Option<LockVerification>> {
        let Some(lock) = self.period_locks()?.into_iter().find(|l| l.id == id) else { return Ok(None) };
        let (rows_now, digest_now) = self.db().snapshot(|| self.lock_proof(&lock))?;
        Ok(Some(LockVerification { intact: rows_now == lock.rows && digest_now == lock.digest, rows_now, digest_now, lock }))
    }

    /// Refuse a change of `table` that touches locked rows: `rows` is a SELECT of the rows it
    /// touches with the table's columns (the rows it targets before it runs, or the rows it
    /// changed or added after). Nothing to do for a table without locks.
    pub(crate) fn refuse_locked(&self, table: &str, rows: &str) -> Result<()> {
        for lock in self.locks_of(table)? {
            let present: i64 = self.conn.query_row(
                "SELECT count(*) FROM duckdb_columns() WHERE database_name = current_database() AND schema_name = 'main' AND table_name = ? AND column_name = ?",
                params![table, lock.date_column],
                |r| r.get(0),
            )?;
            if present == 0 {
                bail!(refuse(format!(
                    "{table:?} has a period lock through {} on column {:?}, which no longer exists; a person who decides on changes must remove or replace the lock first",
                    lock.through, lock.date_column
                )));
            }
            let n: i64 = self.conn.query_row(&format!("SELECT count(*) FROM ({rows}) r WHERE {}", locked(&lock)), [], |r| r.get(0))?;
            if n > 0 {
                bail!(refuse(format!(
                    "this change touches {n} row{} of {table:?} dated on or before {} ({:?}), and that period is locked. Change only later rows, or ask a person who decides on changes to remove the lock.",
                    if n == 1 { "" } else { "s" },
                    lock.through,
                    lock.date_column
                )));
            }
        }
        Ok(())
    }
}
