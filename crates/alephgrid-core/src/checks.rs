//! Tie-out checks: named, read-only queries that must hold after every changeset
//! (docs/GOVERNED_SCALE_PLAN.md B1).
//!
//! A check returns at least one row with a boolean column `ok` and, optionally, a `message`
//! column (for example: the sum of `amount` equals the control total). It passes when every
//! row says `ok`. Checks live in the workbook (`_rf_checks`, storage format 11), so they travel
//! with its backups and history.
//!
//! A changeset runs every check inside its own transaction, after the change and before the
//! commit ([`crate::Workbook::capture_change`]): at proposal the results are stored with the
//! effect for the reviewer and the agent; at apply every check must pass or nothing commits.
//! Checks go through the same SQL policy as people's queries, take no parameters and stop at
//! [`CHECK_TIME`]. Their cost is the aggregate the owner wrote; DuckDB runs it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use duckdb::{params, OptionalExt};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sql::ident;
use crate::sqlpolicy::NotAllowed;
use crate::storage;
use crate::workbook::Workbook;

/// Checks one workbook may keep.
pub const MAX_CHECKS: usize = 25;
/// How long one check may run before it is stopped (and fails).
pub const CHECK_TIME: Duration = Duration::from_secs(10);

/// A named check as stored.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct Check {
    pub id: String,
    pub name: String,
    /// A read-only query returning a boolean column `ok` and, optionally, `message`.
    pub sql: String,
    #[serde(default)]
    pub description: String,
    /// Who last saved it.
    pub author: String,
    #[ts(type = "number")]
    pub updated_at: u64,
}

/// The outcome of one check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct CheckResult {
    pub name: String,
    pub ok: bool,
    /// The check's own message (of the first failing row, else of the first row).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Why the check could not run (an error, the time limit); it then fails.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn refuse(msg: impl Into<String>) -> anyhow::Error {
    anyhow!(NotAllowed(msg.into()))
}

fn check_row(r: &duckdb::Row) -> duckdb::Result<Check> {
    Ok(Check { id: r.get(0)?, name: r.get(1)?, sql: r.get(2)?, description: r.get(3)?, author: r.get(4)?, updated_at: r.get::<_, i64>(5)? as u64 })
}

/// Run `f` with the connection's statement interrupted after `limit`. Returns whether the
/// limit stopped it.
fn with_deadline<T>(conn: &duckdb::Connection, limit: Duration, f: impl FnOnce() -> T) -> (T, bool) {
    let handle = conn.interrupt_handle();
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let fired = Arc::new(AtomicBool::new(false));
    let flag = fired.clone();
    let timer = std::thread::spawn(move || {
        if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = wait.recv_timeout(limit) {
            flag.store(true, Ordering::SeqCst);
            handle.interrupt();
        }
    });
    let out = f();
    let _ = done.send(());
    let _ = timer.join();
    (out, fired.load(Ordering::SeqCst))
}

impl Workbook {
    /// The workbook's checks, by name.
    pub fn checks(&self) -> Result<Vec<Check>> {
        let mut s = self.conn.prepare("SELECT id, name, sql, description, author, updated_at FROM _rf_checks ORDER BY lower(name), id")?;
        let r = s.query_map([], check_row)?;
        Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
    }

    /// The shape a check must have: it passes the SQL policy, takes no parameters and returns
    /// a boolean `ok` column. Returns whether it has a `message` column.
    fn check_shape(&self, sql: &str) -> Result<(crate::reads::Expanded, bool)> {
        let db = self.db();
        let checked = db.check(sql)?;
        if !checked.params.is_empty() {
            bail!(refuse("a check takes no parameters; write the values into its query"));
        }
        let q = db.expand_query(&checked)?;
        let cols = db.describe_query(&q, &[])?;
        let ok = cols.iter().find(|c| c.name.eq_ignore_ascii_case("ok")).ok_or_else(|| refuse("a check returns a column named ok (true when the check holds)"))?;
        if !ok.sql_type.eq_ignore_ascii_case("BOOLEAN") {
            bail!(refuse(format!("the ok column of a check is true or false, not {}", ok.sql_type)));
        }
        Ok((q, cols.iter().any(|c| c.name.eq_ignore_ascii_case("message"))))
    }

    /// Add a check (`id` None) or change one. Refused when its query does not have the shape
    /// of a check, or another check has the name.
    pub fn save_check(&mut self, id: Option<&str>, name: &str, sql: &str, description: &str, author: &str) -> Result<Check> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 100 {
            bail!(refuse("give the check a name of 1 to 100 characters"));
        }
        if sql.len() > 20_000 {
            bail!(refuse("keep a check's query under 20,000 characters"));
        }
        if description.chars().count() > 2_000 {
            bail!(refuse("keep a check's description under 2,000 characters"));
        }
        self.check_shape(sql)?;
        let existing = self.checks()?;
        if existing.iter().any(|c| c.name.eq_ignore_ascii_case(name) && Some(c.id.as_str()) != id) {
            bail!(refuse(format!("there is already a check named {name:?}")));
        }
        if let Some(id) = id {
            if !existing.iter().any(|c| c.id == id) {
                bail!("check {id} not found");
            }
        } else if existing.len() >= MAX_CHECKS {
            bail!(refuse(format!("a workbook keeps at most {MAX_CHECKS} checks")));
        }
        let new_id = match id {
            Some(i) => i.to_string(),
            None => self.conn.query_row("SELECT substr(replace(CAST(gen_random_uuid() AS VARCHAR), '-', ''), 1, 12)", [], |r| r.get::<_, String>(0))?,
        };
        let now = storage::now_ms() as i64;
        let (sql, description) = (sql.trim().to_string(), description.trim().to_string());
        self.mutating("save_check", None, |wb| {
            if id.is_some() {
                wb.conn.execute("UPDATE _rf_checks SET name = ?, sql = ?, description = ?, author = ?, updated_at = ? WHERE id = ?", params![name, sql, description, author, now, new_id])?;
            } else {
                wb.conn.execute(
                    "INSERT INTO _rf_checks (id, name, sql, description, author, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
                    params![new_id, name, sql, description, author, now, now],
                )?;
            }
            Ok(())
        })?;
        self.checks()?.into_iter().find(|c| c.id == new_id).ok_or_else(|| anyhow!("check {new_id} vanished"))
    }

    /// Remove a check; false when there is none with this id.
    pub fn delete_check(&mut self, id: &str) -> Result<bool> {
        let found: Option<String> = self.conn.query_row("SELECT id FROM _rf_checks WHERE id = ?", params![id], |r| r.get(0)).optional()?;
        if found.is_none() {
            return Ok(false);
        }
        self.mutating("delete_check", None, |wb| {
            wb.conn.execute("DELETE FROM _rf_checks WHERE id = ?", params![id])?;
            Ok(())
        })?;
        Ok(true)
    }

    /// Run every check on the committed data (what the checks say now). Each runs on its own,
    /// so one that errs does not stop the others.
    pub fn run_checks(&self) -> Result<Vec<CheckResult>> {
        let checks = self.checks()?;
        Ok(self.eval_all(&checks, false))
    }

    /// Run `checks` in the change's transaction. A check that errs or times out fails; the
    /// checks after it are not run, because the engine takes the whole transaction back after
    /// an error.
    pub(crate) fn eval_checks(&self, checks: &[Check]) -> Vec<CheckResult> {
        self.eval_all(checks, true)
    }

    fn eval_all(&self, checks: &[Check], stop_on_error: bool) -> Vec<CheckResult> {
        let mut out = Vec::with_capacity(checks.len());
        let mut stopped = false;
        for c in checks {
            if stopped {
                out.push(CheckResult { name: c.name.clone(), ok: false, message: None, error: Some("not run: an earlier check could not run".into()) });
                continue;
            }
            let (ran, timed_out) = with_deadline(&self.conn, CHECK_TIME, || self.eval_check(&c.sql));
            match ran {
                Ok((ok, message)) => out.push(CheckResult { name: c.name.clone(), ok, message, error: None }),
                Err(e) => {
                    stopped = stop_on_error;
                    let error = if timed_out { format!("stopped after {} seconds", CHECK_TIME.as_secs()) } else { format!("{e:#}") };
                    out.push(CheckResult { name: c.name.clone(), ok: false, message: None, error: Some(error) });
                }
            }
        }
        out
    }

    fn eval_check(&self, sql: &str) -> Result<(bool, Option<String>)> {
        let (q, has_message) = self.check_shape(sql)?;
        let ok = format!("coalesce(c.{}, false)", ident("ok"));
        let msg = if has_message { format!("CAST(c.{} AS VARCHAR)", ident("message")) } else { "CAST(NULL AS VARCHAR)".to_string() };
        let (rows, all, failing, first): (i64, bool, Option<String>, Option<String>) = self.conn.query_row(
            &format!("SELECT count(*), coalesce(bool_and({ok}), false), first({msg}) FILTER (WHERE NOT {ok}), first({msg}) FROM (\n{}\n) c", q.sql),
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        if rows == 0 {
            return Ok((false, Some("the check returned no rows".into())));
        }
        Ok((all, if all { first } else { failing.or(first) }))
    }
}
