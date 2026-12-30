//! Log lines for requests refused because of the address they came from or asked for.
//!
//! A server behind a proxy whose `--public-url` is missing or wrong refuses its own people, and
//! the reply cannot say why: it may be another site's page that reads it. So the log says it.
//!
//! `Origin` and `Host` are written by whoever sends the request. An address is logged only if it
//! is a plain scheme, host and port, each one once in [`QUIET`], and at most [`MOST`] different
//! ones in that time.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// An address that was logged is not logged again for this long.
const QUIET: Duration = Duration::from_secs(10 * 60);
/// Different addresses logged, and remembered, within [`QUIET`].
const MOST: usize = 32;
/// Longest host with its port that is logged (a DNS name has at most 253 characters).
const LONGEST: usize = 262;

/// Fields that hold an address. The diagnostics bundle shows none (diagnostics.rs).
pub const ADDRESS_FIELDS: [&str; 3] = ["origin", "host", "accepted"];

static ORIGINS: LazyLock<Mutex<Said>> = LazyLock::new(Default::default);
/// Apart from [`ORIGINS`]: scanners that ask for made-up hosts must not use up its lines.
static HOSTS: LazyLock<Mutex<Said>> = LazyLock::new(Default::default);

/// A request came from the page of `origin`, which is none of `accepted`.
pub fn origin(origin: &str, accepted: &[String]) {
    let shown = plain_origin(origin);
    let accepted = accepted.iter().map(|a| plain_origin(a)).collect::<Vec<_>>().join(", ");
    match say(&ORIGINS, &shown) {
        Say::It => tracing::warn!(
            origin = %shown,
            accepted = %accepted,
            "refused a request from another origin. People must open this server at an accepted address; --public-url (ALEPHGRID_PUBLIC_URL) sets it"
        ),
        Say::More => tracing::warn!("refused requests from more origins than are listed here; the next ones are listed in a few minutes"),
        Say::Nothing => {}
    }
}

/// A request asked for the host name `host`, which is none of `accepted`.
pub fn host(host: &str, accepted: &[String]) {
    let shown = plain_host(host);
    match say(&HOSTS, &shown) {
        Say::It => tracing::warn!(
            host = %shown,
            accepted = %accepted.join(", "),
            "refused a request for another host name. People must open this server under an accepted name; --public-url (ALEPHGRID_PUBLIC_URL) adds one"
        ),
        Say::More => tracing::warn!("refused requests for more host names than are listed here; the next ones are listed in a few minutes"),
        Say::Nothing => {}
    }
}

fn say(said: &Mutex<Said>, address: &str) -> Say {
    said.lock().unwrap_or_else(|e| e.into_inner()).next(address, Instant::now())
}

#[derive(Debug, PartialEq)]
enum Say {
    /// Log this address.
    It,
    /// Log once that there are more addresses than are listed.
    More,
    Nothing,
}

/// What was logged lately.
#[derive(Default)]
struct Said {
    at: HashMap<String, Instant>,
    more: Option<Instant>,
}

impl Said {
    fn next(&mut self, address: &str, now: Instant) -> Say {
        let lately = |t: &Instant| now.saturating_duration_since(*t) < QUIET;
        self.at.retain(|_, t| lately(t));
        if self.at.contains_key(address) {
            return Say::Nothing;
        }
        if self.at.len() < MOST {
            self.at.insert(address.to_string(), now);
            return Say::It;
        }
        if self.more.as_ref().is_some_and(lately) {
            return Say::Nothing;
        }
        self.more = Some(now);
        Say::More
    }
}

/// `origin` as it may be logged.
fn plain_origin(origin: &str) -> String {
    let scheme_ok = |s: &str| !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b));
    match origin.split_once("://") {
        Some((scheme, host)) if scheme_ok(scheme) && host_ok(host) => origin.to_ascii_lowercase(),
        None if origin.eq_ignore_ascii_case("null") => "null".into(),
        _ => "(not a plain address)".into(),
    }
}

/// A `Host` header as it may be logged.
fn plain_host(host: &str) -> String {
    match host {
        "" => "(none)".into(),
        h if host_ok(h) => h.to_ascii_lowercase(),
        _ => "(not a plain host name)".into(),
    }
}

fn host_ok(host: &str) -> bool {
    !host.is_empty() && host.len() <= LONGEST && host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_:[]".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::layer::SubscriberExt;

    #[test]
    fn only_plain_addresses_are_logged() {
        assert_eq!(plain_origin("https://Grid.example.com"), "https://grid.example.com");
        assert_eq!(plain_origin("http://[::1]:7878"), "http://[::1]:7878");
        assert_eq!(plain_origin("NULL"), "null");
        for bad in [
            "",
            "https://",
            "grid.example.com",
            "https://a\nWARN forged",
            "https://a\u{1b}[31m",
            "https://a b",
            "https://user:pass@a",
            "https://a/?token=x",
            &format!("https://{}", "a".repeat(LONGEST + 1)),
        ] {
            assert_eq!(plain_origin(bad), "(not a plain address)", "{bad:?}");
        }
        assert_eq!(plain_host("Grid.example.com:443"), "grid.example.com:443");
        assert_eq!(plain_host(""), "(none)");
        assert_eq!(plain_host("a\r\nb"), "(not a plain host name)");
        assert_eq!(plain_host(&"a".repeat(LONGEST + 1)), "(not a plain host name)");
    }

    #[test]
    fn each_address_once_in_a_while_and_not_too_many() {
        let start = Instant::now();
        let mut said = Said::default();
        assert_eq!(said.next("https://a", start), Say::It);
        assert_eq!(said.next("https://a", start + QUIET - Duration::from_secs(1)), Say::Nothing);
        assert_eq!(said.next("https://a", start + QUIET), Say::It);
        // A site that makes up addresses fills the list and no more.
        let later = start + QUIET * 3;
        let lines: Vec<Say> = (0..10_000).map(|i| said.next(&format!("https://a{i}"), later)).collect();
        assert_eq!(lines.iter().filter(|s| **s == Say::It).count(), MOST);
        assert_eq!(lines.iter().filter(|s| **s == Say::More).count(), 1);
        assert_eq!(said.at.len(), MOST);
        assert_eq!(said.next("https://b", later + QUIET), Say::It, "and it starts again");
        assert_eq!(said.at.len(), 1);
    }

    #[derive(Clone, Default)]
    struct Out(std::sync::Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Out {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_line_is_shown_at_the_default_levels_and_names_the_option() {
        let out = Out::default();
        let to = out.clone();
        let log = tracing_subscriber::registry()
            .with(tracing_subscriber::EnvFilter::new(crate::diagnostics::DEFAULT_LEVELS))
            .with(tracing_subscriber::fmt::layer().with_ansi(false).with_writer(move || to.clone()));
        tracing::subscriber::with_default(log, || {
            for _ in 0..3 {
                origin("https://refused-origin.example.com", &["http://refused-origin.example.com".into()]);
                host("refused-host.example.com", &["localhost".into(), "127.0.0.1".into()]);
            }
        });
        let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "one line for each: {text}");
        for part in ["WARN", "origin=https://refused-origin.example.com", "accepted=http://refused-origin.example.com", "--public-url", "ALEPHGRID_PUBLIC_URL"] {
            assert!(lines[0].contains(part), "{part}: {text}");
        }
        for part in ["WARN", "host=refused-host.example.com", "accepted=localhost, 127.0.0.1", "--public-url", "ALEPHGRID_PUBLIC_URL"] {
            assert!(lines[1].contains(part), "{part}: {text}");
        }
    }
}
