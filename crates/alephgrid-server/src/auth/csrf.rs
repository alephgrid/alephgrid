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

/// Why a request was refused, or `Ok`.
pub fn check(headers: &HeaderMap, method: &Method, public_url: Option<&str>) -> Result<(), &'static str> {
    let upgrade = headers.get(header::UPGRADE).is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"));
    let changes = !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    if !(changes || upgrade) {
        return Ok(());
    }
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    if let Some(o) = origin {
        if !own_origin(o, host, public_url) {
            return Err("requests from other sites are refused");
        }
    }
    let by_cookie = headers.get(header::AUTHORIZATION).is_none() && headers.get(super::local::HEADER).is_none() && super::cookie(headers, super::SESSION_COOKIE).is_some_and(|c| !c.is_empty());
    if by_cookie {
        if origin.is_none() {
            let same = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) == Some("same-origin");
            if upgrade || !same {
                return Err("a change made with a session cookie must come from this server's pages");
            }
        }
        if changes && headers.get(HEADER).is_none() {
            return Err("a change made with a session cookie needs the X-Alephgrid-CSRF header (reload the page)");
        }
    }
    Ok(())
}

/// Whether `origin` is this server: exactly `public_url`, or `http(s)://<Host header>` with
/// the scheme `public_url` names (http when there is none).
pub fn own_origin(origin: &str, host: &str, public_url: Option<&str>) -> bool {
    if origin.eq_ignore_ascii_case("null") {
        return false;
    }
    if let Some(u) = public_url {
        if origin.eq_ignore_ascii_case(u.trim_end_matches('/')) {
            return true;
        }
    }
    let scheme = match public_url {
        Some(u) if u.starts_with("https://") => "https",
        _ => "http",
    };
    !host.is_empty() && origin.eq_ignore_ascii_case(&format!("{scheme}://{host}"))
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
