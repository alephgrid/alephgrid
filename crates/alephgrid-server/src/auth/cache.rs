//! The verified token cache (docs/decisions/0001-auth-election.md S5; backlog EA.5.6).
//!
//! Checking an agent token costs a database read and a keyed hash. Agents call often, so a
//! token that verified is remembered for at most [`TTL`], keyed by its keyed hash (the cache
//! never holds a token). Each entry is stamped with the access epoch ([`super::Auth::generation`]):
//! every revocation, suspension, role change or disable calls [`super::Auth::bump`], and an
//! entry from an older epoch is never used. What a person may do now (`agent_authority`) is
//! still checked on every call; the cache only answers "which connection is this token".

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long a verified token is trusted without reading the store again.
pub const TTL: Duration = Duration::from_secs(30);
/// Entries kept at most; the oldest half is dropped when full.
const CAPACITY: usize = 4096;

#[derive(Clone)]
struct Entry<T> {
    connection: T,
    epoch: u64,
    at: Instant,
    /// When the token itself expires (milliseconds since the epoch).
    expires_at: u64,
}

/// Verified tokens; `T` is what a token stands for (an agent connection).
pub struct TokenCache<T> {
    entries: Mutex<HashMap<String, Entry<T>>>,
    hits: std::sync::atomic::AtomicU64,
    misses: std::sync::atomic::AtomicU64,
}

impl<T> Default for TokenCache<T> {
    fn default() -> Self {
        TokenCache { entries: Mutex::new(HashMap::new()), hits: Default::default(), misses: Default::default() }
    }
}

impl<T: Clone> TokenCache<T> {
    /// The connection a token's keyed hash verified as, if that is still current.
    pub fn get(&self, key: &str, epoch: u64) -> Option<T> {
        use std::sync::atomic::Ordering::Relaxed;
        let mut map = self.entries.lock().unwrap();
        let hit = match map.get(key) {
            Some(e) if e.epoch == epoch && e.at.elapsed() < TTL && e.expires_at > super::now_ms() => Some(e.connection.clone()),
            Some(_) => {
                map.remove(key);
                None
            }
            None => None,
        };
        if hit.is_some() { &self.hits } else { &self.misses }.fetch_add(1, Relaxed);
        hit
    }

    /// Remember that the token with this keyed hash verified as `connection` at `epoch`.
    pub fn put(&self, key: String, connection: T, epoch: u64, expires_at: u64) {
        let mut map = self.entries.lock().unwrap();
        if map.len() >= CAPACITY {
            let mut ages: Vec<(Instant, String)> = map.iter().map(|(k, e)| (e.at, k.clone())).collect();
            ages.sort();
            for (_, k) in ages.into_iter().take(CAPACITY / 2) {
                map.remove(&k);
            }
        }
        map.insert(key, Entry { connection, epoch, at: Instant::now(), expires_at });
    }

    /// Forget everything (key rotation).
    pub fn clear(&self) {
        self.entries.lock().unwrap().clear();
    }

    /// `(hits, misses)` since start, for `/metrics`.
    pub fn stats(&self) -> (u64, u64) {
        use std::sync::atomic::Ordering::Relaxed;
        (self.hits.load(Relaxed), self.misses.load(Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_epochs_miss() {
        let c: TokenCache<String> = TokenCache::default();
        let far = super::super::now_ms() + 60_000;
        c.put("k".into(), "conn".into(), 3, far);
        assert_eq!(c.get("k", 3).as_deref(), Some("conn"));
        assert_eq!(c.get("k", 4), None);
        // The stale entry was dropped, even for the old epoch.
        assert_eq!(c.get("k", 3), None);
    }

    #[test]
    fn expired_tokens_miss() {
        let c: TokenCache<String> = TokenCache::default();
        c.put("k".into(), "conn".into(), 1, super::super::now_ms().saturating_sub(1));
        assert_eq!(c.get("k", 1), None);
    }
}
