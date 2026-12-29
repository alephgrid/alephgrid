//! Browser request forgery rules (docs/AUTH_ARCHITECTURE.md §12.9, backlog EA.2.6).
//!
//! Whether a request may change something (any method but GET, HEAD and OPTIONS) or open a
//! WebSocket is decided by how it authenticates:
//!
//! * a bearer token or a local session header is not sent by browsers on their own, so a
//!   forged cross-site request cannot carry it;
//! * a session cookie is sent on its own, so a cookie-authenticated change must come from
//!   this server's pages: its `Origin` is exactly ours (scheme, host and port), or, with no
//!   `Origin`, `Sec-Fetch-Site: same-origin`; and it carries the `X-Alephgrid-CSRF` header,
//!   which a cross-site form cannot set without a CORS preflight we never grant.
//!
//! Any `Origin` that is not ours is refused, `null` (sandboxed frames, file pages) included.

use axum::http::{header, HeaderMap, Method};

/// Header every change made with the session cookie carries.
pub const HEADER: &str = "x-alephgrid-csrf";

/// Why a request was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// Its `Origin` is not this server: the one it named, and those accepted for its `Host`.
    OtherOrigin { origin: String, accepted: Vec<String> },
    /// The session cookie came with nothing that says which page sent it.
    UnknownPage,
    /// The session cookie came without [`HEADER`].
    NoHeader,
}

impl Refused {
    /// What the sender is told. Another site's page may be the one that reads it, so it is the
    /// same for everyone and names no address: those go to the log (`refused.rs`).
    pub fn message(&self) -> &'static str {
        match self {
            Refused::OtherOrigin { .. } => "requests from other sites are refused. If this is your own server, its log says which address it expects",
            Refused::UnknownPage => "a change made with a session cookie must come from this server's pages",
            Refused::NoHeader => "a change made with a session cookie needs the X-Alephgrid-CSRF header (reload the page)",
        }
    }
}

/// Why a request was refused, or `Ok`.
pub fn check(headers: &HeaderMap, method: &Method, public_url: Option<&str>) -> Result<(), Refused> {
    let upgrade = headers.get(header::UPGRADE).is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"));
    let changes = !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    if !(changes || upgrade) {
        return Ok(());
    }
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    if let Some(o) = origin {
        if !own_origin(o, host, public_url) {
            return Err(Refused::OtherOrigin { origin: o.to_string(), accepted: accepted_origins(host, public_url) });
        }
    }
    let by_cookie = headers.get(header::AUTHORIZATION).is_none() && headers.get(super::local::HEADER).is_none() && super::session_secret(headers).is_some();
    if by_cookie {
        if origin.is_none() {
            let same = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) == Some("same-origin");
            if upgrade || !same {
                return Err(Refused::UnknownPage);
            }
        }
        if changes && headers.get(HEADER).is_none() {
            return Err(Refused::NoHeader);
        }
    }
    Ok(())
}

/// Whether `origin` is this server: one of [`accepted_origins`].
pub fn own_origin(origin: &str, host: &str, public_url: Option<&str>) -> bool {
    if origin.eq_ignore_ascii_case("null") {
        return false;
    }
    accepted_origins(host, public_url).iter().any(|a| origin.eq_ignore_ascii_case(a))
}

/// The origins of this server's own pages: exactly `public_url`, and `http(s)://<Host header>`
/// with the scheme `public_url` names (http when there is none).
fn accepted_origins(host: &str, public_url: Option<&str>) -> Vec<String> {
    let mut accepted: Vec<String> = public_url.iter().map(|u| u.trim_end_matches('/').to_string()).collect();
    let scheme = match public_url {
        Some(u) if u.starts_with("https://") => "https",
        _ => "http",
    };
    let by_host = format!("{scheme}://{host}");
    if !host.is_empty() && !accepted.iter().any(|a| a.eq_ignore_ascii_case(&by_host)) {
        accepted.push(by_host);
    }
    accepted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.append(axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(), v.parse().unwrap());
        }
        m
    }

    #[test]
    fn origins_match_exactly() {
        assert!(own_origin("http://127.0.0.1:7878", "127.0.0.1:7878", None));
        assert!(!own_origin("https://127.0.0.1:7878", "127.0.0.1:7878", None), "scheme counts");
        assert!(!own_origin("null", "127.0.0.1:7878", None));
        assert!(!own_origin("http://evil.example", "127.0.0.1:7878", None));
        assert!(own_origin("https://grid.example.com", "grid.example.com", Some("https://grid.example.com")));
        assert!(!own_origin("http://grid.example.com", "grid.example.com", Some("https://grid.example.com")));
    }

    #[test]
    fn a_refused_origin_is_told_to_the_log_and_not_to_the_sender() {
        // An HTTPS proxy in front of a server without --public-url, and with http:// in it.
        let sign_in = h(&[("host", "grid.example.com"), ("origin", "https://grid.example.com")]);
        for public_url in [None, Some("http://grid.example.com")] {
            let refused = check(&sign_in, &Method::POST, public_url).unwrap_err();
            assert_eq!(refused, Refused::OtherOrigin { origin: "https://grid.example.com".into(), accepted: vec!["http://grid.example.com".into()] });
            assert!(!refused.message().contains("grid.example.com"));
        }
        assert!(check(&sign_in, &Method::POST, Some("https://grid.example.com")).is_ok());
        // The setup page opened on the machine itself while the public address is https.
        let here = h(&[("host", "127.0.0.1:7878"), ("origin", "http://127.0.0.1:7878")]);
        let Err(Refused::OtherOrigin { accepted, .. }) = check(&here, &Method::POST, Some("https://grid.example.com")) else { panic!("accepted") };
        assert_eq!(accepted, ["https://grid.example.com", "https://127.0.0.1:7878"]);
    }

    #[test]
    fn cookie_changes_need_our_pages_and_the_header() {
        let post = Method::POST;
        let cookie = ("cookie", "alephgrid_session=abc");
        let host = ("host", "127.0.0.1:7878");
        let ours = ("origin", "http://127.0.0.1:7878");
        assert!(check(&h(&[cookie, host, ours]), &post, None).is_err(), "no CSRF header");
        assert!(check(&h(&[cookie, host, ours, (HEADER, "1")]), &post, None).is_ok());
        assert!(check(&h(&[cookie, host, ("origin", "http://evil.example"), (HEADER, "1")]), &post, None).is_err());
        assert!(check(&h(&[cookie, host, ("origin", "null"), (HEADER, "1")]), &post, None).is_err());
        assert!(check(&h(&[cookie, host, (HEADER, "1")]), &post, None).is_err(), "no Origin, no Sec-Fetch-Site");
        assert!(check(&h(&[cookie, host, (HEADER, "1"), ("sec-fetch-site", "same-origin")]), &post, None).is_ok());
        assert!(check(&h(&[cookie, host]), &Method::GET, None).is_ok(), "reads are not changes");
        assert!(check(&h(&[("authorization", "Bearer agt_x"), host]), &post, None).is_ok(), "tokens are not sent by browsers on their own");
        assert!(check(&h(&[cookie, host, ("upgrade", "websocket")]), &Method::GET, None).is_err(), "a cookie WebSocket needs our Origin");
        assert!(check(&h(&[cookie, host, ours, ("upgrade", "websocket")]), &Method::GET, None).is_ok());
    }
}
