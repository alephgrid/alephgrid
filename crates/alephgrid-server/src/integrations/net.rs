//! Outbound requests to addresses a space owner configured (approval channels, receipt feeds,
//! identity providers' keys), checked like lake endpoints: https on a plain host, and every
//! address the host resolves to public (not this machine, a private network, a link-local or
//! cloud metadata address) unless the operator started the server with
//! `--allow-private-integration-endpoints`. The checked address is pinned for the request, so
//! a name that resolves again to another address cannot redirect it. No proxy, no redirects,
//! a timeout and a cap on what is read back.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{anyhow, bail, Result};

/// `--allow-private-integration-endpoints`.
pub static ALLOW_PRIVATE: AtomicBool = AtomicBool::new(false);

/// Largest response body read from an integration.
pub const MAX_BODY: usize = 256 * 1024;

/// A checked destination: the URL, its host and the address it was checked at.
#[derive(Debug, Clone)]
pub struct Target {
    pub url: String,
    pub host: String,
    pub addr: SocketAddr,
}

fn bad(m: String) -> anyhow::Error {
    crate::auth::bad_request(m)
}

/// The host and port of an http(s) URL, refusing user info and odd forms.
pub fn host_port(what: &str, url: &str) -> Result<(String, u16, bool)> {
    let (rest, https) = match (url.strip_prefix("https://"), url.strip_prefix("http://")) {
        (Some(r), _) => (r, true),
        (None, Some(r)) => (r, false),
        _ => bail!(bad(format!("{what} must be an https URL"))),
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.contains(char::is_whitespace) {
        bail!(bad(format!("{what} has no plain host")));
    }
    let default = if https { 443 } else { 80 };
    let (host, port) = match authority.strip_prefix('[') {
        Some(v6) => {
            let (h, after) = v6.split_once(']').ok_or_else(|| bad(format!("{what} has a malformed host")))?;
            (h.to_string(), after.strip_prefix(':').map(|p| p.parse::<u16>()).transpose().map_err(|_| bad(format!("{what} has a malformed port")))?.unwrap_or(default))
        }
        None => match authority.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse().map_err(|_| bad(format!("{what} has a malformed port")))?),
            None => (authority.to_string(), default),
        },
    };
    Ok((host.to_ascii_lowercase(), port, https))
}

/// Check `url` (an owner's or the operator's) and resolve it once. Looking a name up says
/// something about the server's network: a handler checks the caller's role first.
pub async fn check(what: &str, url: &str) -> Result<Target> {
    let allow = ALLOW_PRIVATE.load(Ordering::Relaxed);
    let (host, port, https) = host_port(what, url)?;
    if !https && !allow {
        bail!(bad(format!("{what} must use https; plain http needs --allow-private-integration-endpoints")));
    }
    let addrs: Vec<SocketAddr> = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => tokio::net::lookup_host((host.as_str(), port)).await.map_err(|e| bad(format!("{what} host {host} does not resolve: {e}")))?.collect(),
    };
    let addr = *addrs.first().ok_or_else(|| bad(format!("{what} host {host} does not resolve")))?;
    if !allow {
        // The address is not named: what an internal name resolves to is not for the caller.
        if addrs.iter().any(|a| crate::auth::oauth::forbidden_ip(a.ip())) {
            bail!(bad(format!("{what} host {host} is a private, loopback or link-local address; an operator allows these with --allow-private-integration-endpoints")));
        }
    }
    Ok(Target { url: url.to_string(), host, addr })
}

/// A client for one checked target: the address pinned, no proxy, no redirects.
pub fn client(t: &Target, timeout: Duration) -> Result<reqwest::Client> {
    let mut b = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(timeout).connect_timeout(timeout.min(Duration::from_secs(5)));
    if t.host.parse::<std::net::IpAddr>().is_err() {
        b = b.resolve(&t.host, t.addr);
    }
    Ok(b.build()?)
}

/// Read at most [`MAX_BODY`] bytes of a response.
pub async fn capped(mut r: reqwest::Response) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = r.chunk().await? {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_BODY {
            bail!("the response is larger than {} KiB", MAX_BODY / 1024);
        }
    }
    Ok(body)
}

/// A failed request in words, without its URL: a webhook's URL is its secret.
fn unreachable(what: &str, e: reqwest::Error) -> anyhow::Error {
    anyhow!("{what} unreachable: {:#}", anyhow::Error::new(e.without_url()))
}

/// POST `body` (JSON) to a checked URL with extra headers; the status and the body read back.
pub async fn post_json(what: &str, url: &str, headers: &[(String, String)], body: &[u8], timeout: Duration) -> Result<(u16, Vec<u8>)> {
    let t = check(what, url).await?;
    let mut req = client(&t, timeout)?.post(&t.url).header("content-type", "application/json").body(body.to_vec());
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let res = req.send().await.map_err(|e| unreachable(what, e))?;
    let status = res.status().as_u16();
    Ok((status, capped(res).await.unwrap_or_default()))
}

/// GET JSON from a checked URL.
pub async fn get_json(what: &str, url: &str, timeout: Duration) -> Result<serde_json::Value> {
    let t = check(what, url).await?;
    let res = client(&t, timeout)?.get(&t.url).header("accept", "application/json").send().await.map_err(|e| unreachable(what, e))?;
    if !res.status().is_success() {
        bail!("{what} answered {}", res.status());
    }
    Ok(serde_json::from_slice(&capped(res).await?)?)
}

/// The operator's own endpoints (server flags): https anywhere, plain http only on this machine
/// unless private endpoints are allowed.
pub fn check_operator_url(flag: &str, url: &str) -> Result<()> {
    let (host, _, https) = host_port(flag, url)?;
    let loopback = matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1");
    if !https && !loopback && !ALLOW_PRIVATE.load(Ordering::Relaxed) {
        bail!("{flag} must be an https URL (plain http only on this machine, or with --allow-private-integration-endpoints)");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_and_ports_are_parsed_strictly() {
        assert_eq!(host_port("x", "https://hooks.example.com/a").unwrap(), ("hooks.example.com".into(), 443, true));
        assert_eq!(host_port("x", "http://[::1]:8080/a").unwrap(), ("::1".into(), 8080, false));
        assert!(host_port("x", "https://user@evil.example/").is_err());
        assert!(host_port("x", "ftp://a.example/").is_err());
        assert!(host_port("x", "https:///nohost").is_err());
    }

    #[tokio::test]
    async fn a_failed_request_does_not_quote_the_url() {
        // A port nothing listens on.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let t = Target { url: format!("http://127.0.0.1:{port}/services/T0/B0/s3cret"), host: "127.0.0.1".into(), addr: ([127, 0, 0, 1], port).into() };
        let e = client(&t, Duration::from_secs(2)).unwrap().post(&t.url).send().await.unwrap_err();
        assert!(e.to_string().contains("s3cret"), "reqwest quotes it: {e}");
        let said = format!("{:#}", unreachable("Slack", e));
        assert!(said.starts_with("Slack unreachable") && !said.contains("s3cret"), "{said}");
    }

    #[tokio::test]
    async fn a_refused_address_is_not_named() {
        if ALLOW_PRIVATE.load(Ordering::Relaxed) {
            return;
        }
        let e = check("the URL", "https://localhost/x").await.unwrap_err().to_string();
        assert!(e.contains("private, loopback or link-local") && !e.contains("127.0.0.1") && !e.contains("::1"), "{e}");
    }

    #[test]
    fn operator_urls_need_https_off_this_machine() {
        assert!(check_operator_url("--x", "https://collector.example:4318").is_ok());
        assert!(check_operator_url("--x", "http://localhost:4318").is_ok());
        if !ALLOW_PRIVATE.load(Ordering::Relaxed) {
            assert!(check_operator_url("--x", "http://collector:4318").is_err());
        }
    }
}
