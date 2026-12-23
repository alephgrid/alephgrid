//! Running refreshes of linked tables: one at a time per table, with progress, cancel and a
//! deadline, and on a schedule.
//!
//! A schedule is a number of minutes or a time of day in a named time zone. It runs as the
//! person who set it: their access is checked before every run, and a schedule whose person
//! lost it pauses. At most [`AT_ONCE`] scheduled refreshes run at once. A run that fails is
//! tried again after twice the time, up to a day; one that works resets that. Every run tells
//! the open windows how it went ([`crate::ws::Event::SourceRefresh`]). Nothing runs while the
//! server is not running.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use chrono::TimeZone;
use duckdb::params;
use tokio::sync::watch;

use super::sources::{control, LinkControl, MIN_REFRESH_MINUTES};
use crate::auth::{AuthMode, Cap, Principal};
use crate::state::Shared;
use crate::ws::Event;

/// Scheduled refreshes that run at the same time.
const AT_ONCE: usize = 2;
/// Longest wait after failures.
const DAY_MS: u64 = 24 * 3600 * 1000;
/// How long a claimed run is left alone by other nodes.
const LEASE_MS: u64 = 2 * 3600 * 1000;
/// Longest time a source may take to send a table.
const READ_DEADLINE: Duration = Duration::from_secs(1800);

// ------------------------------------------------------------------ one run

/// Who a refresh runs as, and how it is stopped.
#[derive(Clone)]
pub struct Run {
    /// The person, as receipts and the history name them.
    pub actor: String,
    pub scheduled: bool,
    /// For connections that read as the person.
    pub subject: Option<String>,
    cancel: watch::Receiver<bool>,
    rows: Arc<AtomicU64>,
}

struct Running {
    cancel: watch::Sender<bool>,
    rows: Arc<AtomicU64>,
}

type Key = (String, String);

fn running() -> &'static Mutex<HashMap<Key, Running>> {
    static R: OnceLock<Mutex<HashMap<Key, Running>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// Takes the run off the list when it ends, however it ends.
struct Going(Key);

impl Drop for Going {
    fn drop(&mut self) {
        running().lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
    }
}

tokio::task_local! {
    static ROWS: Arc<AtomicU64>;
}

/// A source sent this many rows so far (called by the readers).
pub(crate) fn note_rows(rows: u64) {
    let _ = ROWS.try_with(|r| r.store(rows, Ordering::Relaxed));
}

/// A person stopped the refresh.
#[derive(Debug, thiserror::Error)]
#[error("The refresh was cancelled. Nothing was changed.")]
pub struct Cancelled;

impl Run {
    /// Read from the source, unless it takes too long or a person cancels.
    pub(crate) async fn reading<T>(&self, state: &Shared, f: impl std::future::Future<Output = Result<T>>) -> Result<T> {
        let mut cancel = self.cancel.clone();
        let limit = READ_DEADLINE.min(state.config.job_timeout);
        tokio::select! {
            biased;
            _ = cancel.wait_for(|c| *c) => Err(anyhow!(Cancelled)),
            r = tokio::time::timeout(limit, ROWS.scope(self.rows.clone(), f)) => r.unwrap_or_else(|_| {
                Err(anyhow!(alephgrid_core::sources::SourceUnavailable(format!("the source took longer than {} minutes to send its rows", (limit.as_secs() / 60).max(1)))))
            }),
        }
    }

    /// Bring what was read into the workbook, as a bulk job a person can still cancel.
    pub(crate) async fn merging<T: Send + 'static>(&self, state: &Shared, workbook: &str, f: impl FnOnce(&mut alephgrid_core::Workbook) -> Result<T> + Send + 'static) -> Result<T> {
        let (s, w) = (state.clone(), workbook.to_string());
        let h = tokio::task::spawn_blocking(move || s.get(&w)).await??;
        let out = h.run(crate::http::http_job(crate::sched::Class::Bulk, state), Some(self.cancel.clone()), None, crate::state::Work::Write(Box::new(f))).await;
        if out.is_err() && *self.cancel.borrow() {
            return Err(anyhow!(Cancelled));
        }
        out
    }
}

fn tell(state: &Shared, workbook: &str, ev: Event) {
    // Only a workbook that is open has windows to tell.
    if let Some(h) = state.controller.handle(workbook) {
        let _ = h.events.send(ev);
    }
}

/// Refresh one linked table and tell the open windows. A second refresh of the same table
/// waits for nothing: it is refused while one runs.
#[allow(clippy::too_many_arguments)]
pub async fn run(state: &Shared, space: &str, workbook: &str, link: &str, actor: &str, scheduled: bool, full: bool, subject: Option<String>) -> Result<serde_json::Value> {
    let key = (workbook.to_string(), link.to_string());
    let (tx, cancel) = watch::channel(false);
    let rows = Arc::new(AtomicU64::new(0));
    {
        let mut all = running().lock().unwrap_or_else(|e| e.into_inner());
        if all.contains_key(&key) {
            bail!(crate::auth::conflict("this Table is being refreshed already"));
        }
        all.insert(key.clone(), Running { cancel: tx, rows: rows.clone() });
    }
    let _going = Going(key);
    let event = |phase: &str, rows: Option<u64>, changed: Option<[u64; 3]>, error: Option<String>| Event::SourceRefresh { link: link.to_string(), phase: phase.to_string(), scheduled, rows, changed, error };
    tell(state, workbook, event("started", None, None, None));
    let run = Run { actor: actor.to_string(), scheduled, subject, cancel, rows: rows.clone() };
    let work = super::sources::refresh(state, space, workbook, link, &run, full);
    tokio::pin!(work);
    let mut tick = tokio::time::interval(Duration::from_millis(700));
    let mut told = 0;
    let out = loop {
        tokio::select! {
            r = &mut work => break r,
            _ = tick.tick() => {
                let n = rows.load(Ordering::Relaxed);
                if n > told {
                    told = n;
                    tell(state, workbook, event("reading", Some(n), None, None));
                }
            }
        }
    };
    let ev = match &out {
        Ok(v) => {
            let n = |k: &str| v["outcome"][k].as_u64().unwrap_or(0);
            let changed = [n("inserted"), n("updated"), n("deleted")];
            event(if changed == [0, 0, 0] { "unchanged" } else { "changed" }, v["rows_read"].as_u64(), Some(changed), None)
        }
        Err(e) if e.downcast_ref::<Cancelled>().is_some() => event("cancelled", None, None, None),
        Err(e) => event("failed", None, None, Some(crate::http::sentence(&format!("{e:#}")))),
    };
    tell(state, workbook, ev);
    out
}

/// Stop a running refresh; false when none runs.
pub fn cancel(workbook: &str, link: &str) -> bool {
    let all = running().lock().unwrap_or_else(|e| e.into_inner());
    all.get(&(workbook.to_string(), link.to_string())).map(|r| r.cancel.send(true).is_ok()).unwrap_or(false)
}

/// Rows a running refresh has read (`None`: none runs).
pub fn progress(workbook: &str, link: &str) -> Option<u64> {
    let all = running().lock().unwrap_or_else(|e| e.into_inner());
    all.get(&(workbook.to_string(), link.to_string())).map(|r| r.rows.load(Ordering::Relaxed))
}

// ------------------------------------------------------------------ when

/// `HH:MM` as minutes since midnight.
pub fn time_of_day(text: &str) -> Result<u32> {
    let bad = || crate::auth::bad_request("give the time as HH:MM, from 00:00 to 23:59");
    let (h, m) = text.split_once(':').ok_or_else(bad)?;
    if h.len() != 2 || m.len() != 2 || !text.bytes().all(|b| b.is_ascii_digit() || b == b':') {
        return Err(bad());
    }
    let (h, m): (u32, u32) = (h.parse().map_err(|_| bad())?, m.parse().map_err(|_| bad())?);
    if h > 23 || m > 59 {
        return Err(bad());
    }
    Ok(h * 60 + m)
}

pub fn time_zone(name: &str) -> Result<chrono_tz::Tz> {
    name.parse().map_err(|_| crate::auth::bad_request(format!("{name:?} is not a time zone; give one like Europe/Berlin")))
}

/// The next time after `now` that clocks in `zone` show `minutes` past midnight. A time that a
/// clock change skips runs an hour later; one it repeats runs the first time.
fn next_daily(minutes: u32, zone: chrono_tz::Tz, now: u64) -> Option<u64> {
    let local = chrono::DateTime::from_timestamp_millis(now as i64)?.with_timezone(&zone);
    let mut day = local.date_naive();
    for _ in 0..3 {
        let at = day.and_hms_opt(minutes / 60, minutes % 60, 0)?;
        let found = zone.from_local_datetime(&at).earliest().or_else(|| zone.from_local_datetime(&(at + chrono::Duration::hours(1))).earliest())?;
        let ms = found.timestamp_millis() as u64;
        if ms > now {
            return Some(ms);
        }
        day = day.succ_opt()?;
    }
    None
}

/// When a link runs next, after `failures` failed runs in a row.
pub fn next_run(c: &LinkControl, now: u64) -> Option<u64> {
    if c.paused.is_some() {
        return None;
    }
    let base = match (&c.daily_at, c.refresh_minutes) {
        (Some(at), _) => {
            let daily = next_daily(time_of_day(at).ok()?, time_zone(c.time_zone.as_deref().unwrap_or("UTC")).ok()?, now)?;
            if c.failures == 0 || !c.reconcile {
                return Some(daily);
            }
            MIN_REFRESH_MINUTES * 60_000
        }
        (None, Some(m)) => m * 60_000,
        (None, None) if c.reconcile => MIN_REFRESH_MINUTES * 60_000,
        (None, None) => return None,
    };
    let wait = base.saturating_mul(1 << c.failures.min(20)).min(DAY_MS.max(base));
    Some(now + wait)
}

/// The person a schedule runs as, with the access they have now.
fn person(state: &Shared, by: Option<&str>) -> Result<Principal> {
    let lost = || crate::auth::forbidden("run this schedule: the person who set it has no access any more. Set the schedule again");
    let by = by.ok_or_else(|| crate::auth::forbidden("run this schedule: it does not say who set it. Set the schedule again"))?;
    if by == Principal::Local.actor() {
        return if state.auth.mode() == AuthMode::Local { Ok(Principal::Local) } else { Err(lost()) };
    }
    let user = by.strip_prefix("user:").map(|id| state.auth.store.user(id)).transpose()?.flatten().filter(|u| !u.disabled).ok_or_else(lost)?;
    Ok(Principal::User { user: Arc::new(user), session: String::new(), expires_at: 0 })
}

// ------------------------------------------------------------------ the scheduler

struct Due {
    workbook: String,
    link: String,
    space: String,
    next: Option<u64>,
}

fn due(store: &crate::auth::Store, now: u64) -> Result<Vec<Due>> {
    store.txn(|c| {
        let mut s = c.prepare(
            "SELECT workbook, link_id, space_id, next_refresh_at FROM source_links
             WHERE paused IS NULL AND (refresh_minutes IS NOT NULL OR daily_at IS NOT NULL OR reconcile) AND coalesce(next_refresh_at, 0) <= ?
             ORDER BY coalesce(next_refresh_at, 0) LIMIT 50",
        )?;
        let r = s.query_map(params![now as i64], |r| Ok(Due { workbook: r.get(0)?, link: r.get(1)?, space: r.get(2)?, next: r.get::<_, Option<i64>>(3)?.map(|m| m.max(0) as u64) }))?;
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

/// Set the next run from what the link's row says now.
pub(crate) fn plan_next(store: &crate::auth::Store, workbook: &str, link: &str) -> Result<()> {
    let next = next_run(&control(store, workbook, link)?, crate::auth::now_ms());
    store.txn(|c| {
        c.execute("UPDATE source_links SET next_refresh_at = ? WHERE workbook = ? AND link_id = ?", params![next.map(|n| n as i64), workbook, link])?;
        Ok(())
    })
}

/// Take a workbook's schedules away: it is in the trash or gone.
pub fn drop_schedules(store: &crate::auth::Store, workbook: &str) -> Result<()> {
    store.txn(|c| {
        c.execute(
            "UPDATE source_links SET refresh_minutes = NULL, daily_at = NULL, time_zone = NULL, schedule_by = NULL, next_refresh_at = NULL, paused = NULL, failures = 0, reconcile = false WHERE workbook = ?",
            params![workbook],
        )?;
        Ok(())
    })
}

/// Run scheduled refreshes until shutdown: every few seconds, each due link (and each link a
/// write-back left to reconcile) is claimed in the control database, so two nodes never run
/// the same one, and refreshed as a bulk job on its workbook. A node that does not hold the
/// workbook gives the claim back.
pub fn start(state: &Shared) -> tokio::task::JoinHandle<()> {
    let s = state.clone();
    tokio::spawn(async move {
        let slots = Arc::new(tokio::sync::Semaphore::new(AT_ONCE));
        let stopping = |s: &Shared| s.shutting_down.load(Ordering::SeqCst);
        loop {
            for _ in 0..6 {
                if stopping(&s) {
                    return;
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            // Write-backs a crash left open are settled first (writeback.rs).
            super::writeback::settle(&s).await;
            let st = s.clone();
            let Ok(Ok(list)) = tokio::task::spawn_blocking(move || due(&st.auth.store, crate::auth::now_ms())).await else { continue };
            for d in list {
                let Ok(slot) = slots.clone().acquire_owned().await else { return };
                if stopping(&s) {
                    return;
                }
                let s = s.clone();
                tokio::spawn(async move {
                    scheduled(&s, d).await;
                    drop(slot);
                });
            }
        }
    })
}

async fn scheduled(s: &Shared, d: Due) {
    let lease = crate::auth::now_ms() + LEASE_MS;
    enum Go {
        No,
        As(Principal),
        Pause(String),
    }
    let (st, w, l, space, was) = (s.clone(), d.workbook.clone(), d.link.clone(), d.space.clone(), d.next);
    let go = tokio::task::spawn_blocking(move || -> Result<Go> {
        if st.workbook_is_gone(&w) {
            drop_schedules(&st.auth.store, &w)?;
            return Ok(Go::No);
        }
        if !claim(&st.auth.store, &w, &l, was, lease)? {
            return Ok(Go::No);
        }
        let c = control(&st.auth.store, &w, &l)?;
        if c.refresh_minutes.is_none() && c.daily_at.is_none() {
            // Only catching up with a write-back: the server's own work, for the person who
            // turned write-back on, while they may still change this workbook.
            let may = person(&st, c.writeback_by.as_deref()).and_then(|p| st.require_workbook(&p, &w, Cap::Edit).map(|(sp, _)| (p, sp)));
            return Ok(match may {
                Ok((p, sp)) if sp.id == space => Go::As(p),
                Ok(_) => Go::Pause("The workbook is in another space now. Turn write-back on again.".into()),
                Err(_) => Go::Pause("The person who turned write-back on has no access any more. Turn write-back on again.".into()),
            });
        }
        // The space the workbook is in now, and what the person may do there now.
        let may = person(&st, c.schedule_by.as_deref()).and_then(|p| st.require_workbook(&p, &w, Cap::Edit).map(|(sp, _)| (p, sp)));
        Ok(match may {
            Ok((p, sp)) if sp.id == space => Go::As(p),
            Ok(_) => Go::Pause("The workbook is in another space now. Set the schedule again.".into()),
            Err(_) => Go::Pause("The person who set this schedule has no access any more. Set the schedule again.".into()),
        })
    })
    .await;
    let p = match go {
        Ok(Ok(Go::As(p))) => p,
        Ok(Ok(Go::Pause(why))) => {
            let (st, w, l, y) = (s.clone(), d.workbook.clone(), d.link.clone(), why.clone());
            let _ = tokio::task::spawn_blocking(move || {
                st.auth.store.txn(|c| {
                    c.execute(
                        "UPDATE source_links SET paused = ?, last_error = ?, last_run_at = ?, next_refresh_at = NULL WHERE workbook = ? AND link_id = ?",
                        params![y, y, crate::auth::now_ms() as i64, w, l],
                    )?;
                    Ok(())
                })
            })
            .await;
            tracing::warn!("the refresh schedule of linked table {} in workbook {} is paused: {why}", d.link, d.workbook);
            tell(s, &d.workbook, Event::SourceRefresh { link: d.link.clone(), phase: "failed".into(), scheduled: true, rows: None, changed: None, error: Some(why) });
            return;
        }
        Ok(Ok(Go::No)) => return,
        Ok(Err(e)) => return tracing::warn!("starting a scheduled refresh of {}: {e:#}", d.link),
        Err(e) => return tracing::warn!("starting a scheduled refresh of {}: {e}", d.link),
    };
    let subject = super::broker::subject_of(&p, None);
    match run(s, &d.space, &d.workbook, &d.link, &p.actor(), true, false, subject).await {
        Ok(_) => {}
        Err(e) if e.chain().any(|c| c.downcast_ref::<crate::runtime::RuntimeFailure>().is_some_and(|f| f.kind == crate::runtime::FailureKind::OwnedElsewhere)) => {
            let (st, w, l) = (s.clone(), d.workbook.clone(), d.link.clone());
            let _ = tokio::task::spawn_blocking(move || claim(&st.auth.store, &w, &l, Some(lease), crate::auth::now_ms())).await;
        }
        Err(e) => tracing::warn!("scheduled refresh of linked table {} in workbook {}: {e:#}", d.link, d.workbook),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> u64 {
        chrono::DateTime::parse_from_rfc3339(text).unwrap().timestamp_millis() as u64
    }

    #[test]
    fn a_daily_time_follows_the_clocks_of_its_zone() {
        let c = |zone: &str, t: &str| LinkControl { daily_at: Some(t.into()), time_zone: Some(zone.into()), ..Default::default() };
        assert_eq!(next_run(&c("Asia/Kolkata", "09:00"), at("2026-12-23T03:00:00Z")), Some(at("2026-12-23T03:30:00Z")));
        assert_eq!(next_run(&c("Asia/Kolkata", "09:00"), at("2026-12-23T03:30:00Z")), Some(at("2026-12-24T03:30:00Z")));
        // Berlin: summer time starts on 28 March 2027 at 02:00.
        assert_eq!(next_run(&c("Europe/Berlin", "09:00"), at("2027-03-27T09:00:00Z")), Some(at("2027-03-28T07:00:00Z")));
        assert_eq!(next_run(&c("Europe/Berlin", "02:30"), at("2027-03-27T09:00:00Z")), Some(at("2027-03-28T01:30:00Z")), "a skipped time runs an hour later");
    }

    #[test]
    fn failures_double_the_wait_up_to_a_day() {
        let c = |m: u64, failures: u64| next_run(&LinkControl { refresh_minutes: Some(m), failures, ..Default::default() }, 0).unwrap() / 60_000;
        assert_eq!((c(15, 0), c(15, 1), c(15, 3), c(15, 30)), (15, 30, 120, 1440));
        assert_eq!(c(10_080, 5), 10_080, "never sooner than the schedule");
        assert_eq!(next_run(&LinkControl::default(), 0), None);
        assert_eq!(next_run(&LinkControl { refresh_minutes: Some(5), paused: Some("x".into()), ..Default::default() }, 0), None);
        assert_eq!(next_run(&LinkControl { reconcile: true, failures: 1, ..Default::default() }, 0), Some(10 * 60_000));
    }

    #[test]
    fn times_and_zones_are_checked() {
        assert_eq!(time_of_day("09:05").unwrap(), 545);
        for bad in ["9:05", "24:00", "09:60", "0900", "-1:00", "09:5x"] {
            assert!(time_of_day(bad).is_err(), "{bad}");
        }
        assert!(time_zone("Asia/Kolkata").is_ok() && time_zone("Mars/Base").is_err());
    }
}
