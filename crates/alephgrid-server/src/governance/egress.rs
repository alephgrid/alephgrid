//! The reader process's way out. DuckDB's extensions connect by host name on their own, so an
//! address checked before a job says nothing about where they go: a name can answer
//! differently the second time, a server can redirect, and an Iceberg catalog can name another
//! storage host. So the reader gets a proxy (`HTTPS_PROXY`), run here for one job: it takes
//! `CONNECT host:port`, looks the name up once, checks every address, and connects to an
//! address it checked. TLS stays between the reader and the far end. Plain http is refused.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use anyhow::{Context, Result};
use base64::Engine;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// How long the reader may take to ask, and a far end to accept.
const WAIT: Duration = Duration::from_secs(10);
/// The longest request head taken.
const MAX_HEAD: usize = 16 << 10;

/// Runs until dropped; its open connections end with it.
pub struct Egress {
    url: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Egress {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Egress {
    /// Listen on this machine for one job; `may` decides about an address.
    pub async fn start(may: fn(IpAddr) -> bool) -> Result<Egress> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.context("starting the reader's proxy")?;
        // Other programs on this machine can reach the port, so it asks for a password.
        let password = crate::auth::secret();
        let url = format!("http://reader:{password}@{}", listener.local_addr()?);
        let expected = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("reader:{password}")));
        let task = tokio::spawn(async move {
            let mut open = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    c = listener.accept() => match c {
                        Ok((client, _)) => {
                            let expected = expected.clone();
                            open.spawn(async move {
                                let _ = serve(client, &expected, may).await;
                            });
                        }
                        Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                    },
                    Some(_) = open.join_next() => {}
                }
            }
        });
        Ok(Egress { url, task })
    }

    /// The environment that sends the reader's connections here. `direct` hosts are not proxied.
    pub fn env(&self, direct: Option<&str>) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> = ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"].iter().map(|k| (k.to_string(), self.url.clone())).collect();
        if let Some(d) = direct {
            env.extend(["NO_PROXY", "no_proxy"].iter().map(|k| (k.to_string(), d.to_string())));
        }
        env
    }
}

async fn refuse(client: &mut TcpStream, status: &str) -> Result<()> {
    client.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await?;
    Ok(())
}

async fn serve(mut client: TcpStream, expected: &str, may: fn(IpAddr) -> bool) -> Result<()> {
    let mut head = Vec::new();
    // Byte by byte, so nothing after the head is taken from the tunnel.
    let read = async {
        while !head.ends_with(b"\r\n\r\n") && head.len() < MAX_HEAD {
            head.push(client.read_u8().await?);
        }
        std::io::Result::Ok(())
    };
    tokio::time::timeout(WAIT, read).await??;
    let head = String::from_utf8_lossy(&head).into_owned();
    let mut lines = head.split("\r\n");
    let mut request = lines.next().unwrap_or("").split(' ');
    let (method, target) = (request.next().unwrap_or(""), request.next().unwrap_or(""));
    let authorized = lines.filter_map(|l| l.split_once(':')).any(|(k, v)| k.eq_ignore_ascii_case("proxy-authorization") && v.trim() == expected);
    if !authorized {
        return refuse(&mut client, "407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"reader\"").await;
    }
    if method != "CONNECT" {
        return refuse(&mut client, "403 Forbidden").await;
    }
    let addrs = checked(target, may).await;
    if addrs.is_empty() {
        return refuse(&mut client, "403 Forbidden").await;
    }
    let Ok(Ok(mut far)) = tokio::time::timeout(WAIT, TcpStream::connect(&addrs[..])).await else {
        return refuse(&mut client, "502 Bad Gateway").await;
    };
    client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await?;
    tokio::io::copy_bidirectional(&mut client, &mut far).await?;
    Ok(())
}

/// Every address of `target` (`host:port`), or none when it does not resolve or when one of
/// them may not be reached.
async fn checked(target: &str, may: fn(IpAddr) -> bool) -> Vec<SocketAddr> {
    let Ok(Ok(found)) = tokio::time::timeout(WAIT, tokio::net::lookup_host(target)).await else { return Vec::new() };
    let addrs: Vec<SocketAddr> = found.collect();
    if addrs.iter().all(|a| may(a.ip())) {
        return addrs;
    }
    tracing::warn!("a lake reader was refused a connection to {target}: it is a private, loopback or link-local address");
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn ask(e: &Egress, request: &str) -> (TcpStream, String) {
        let at = e.url.rsplit_once('@').unwrap().1;
        let mut c = TcpStream::connect(at).await.unwrap();
        c.write_all(request.as_bytes()).await.unwrap();
        let mut b = vec![0u8; 1024];
        let n = c.read(&mut b).await.unwrap();
        (c, String::from_utf8_lossy(&b[..n]).into_owned())
    }

    fn auth(e: &Egress) -> String {
        let login = e.url.strip_prefix("http://").unwrap().rsplit_once('@').unwrap().0;
        format!("Proxy-Authorization: Basic {}\r\n", base64::engine::general_purpose::STANDARD.encode(login))
    }

    #[tokio::test]
    async fn only_checked_addresses_are_reached() {
        let far = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = far.local_addr().unwrap().port();
        // As a server runs it: a private address behind any name or spelling is refused.
        let e = Egress::start(super::super::lake::public_address).await.unwrap();
        for host in ["127.0.0.1", "localhost", "[::1]", "[::ffff:127.0.0.1]", "169.254.169.254", "10.0.0.1"] {
            let (_, r) = ask(&e, &format!("CONNECT {host}:{port} HTTP/1.1\r\n{}\r\n", auth(&e))).await;
            assert!(r.starts_with("HTTP/1.1 403"), "{host}: {r}");
        }
        assert!(tokio::time::timeout(Duration::from_millis(100), far.accept()).await.is_err(), "nothing connected");
    }

    #[tokio::test]
    async fn a_tunnel_needs_the_password_and_connect() {
        let far = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = far.local_addr().unwrap().port();
        let e = Egress::start(|_| true).await.unwrap();
        let (_, r) = ask(&e, &format!("CONNECT 127.0.0.1:{port} HTTP/1.1\r\n\r\n")).await;
        assert!(r.starts_with("HTTP/1.1 407"), "{r}");
        let (_, r) = ask(&e, &format!("GET http://127.0.0.1:{port}/ HTTP/1.1\r\n{}\r\n", auth(&e))).await;
        assert!(r.starts_with("HTTP/1.1 403"), "plain http: {r}");
        let (mut c, r) = ask(&e, &format!("CONNECT 127.0.0.1:{port} HTTP/1.1\r\n{}\r\n", auth(&e))).await;
        assert!(r.starts_with("HTTP/1.1 200"), "{r}");
        let (mut s, _) = far.accept().await.unwrap();
        c.write_all(b"ping").await.unwrap();
        let mut b = [0u8; 4];
        s.read_exact(&mut b).await.unwrap();
        assert_eq!(&b, b"ping");
        // The job is over: so are its connections.
        drop(e);
        assert_eq!(tokio::time::timeout(Duration::from_secs(5), s.read(&mut b)).await.unwrap().unwrap_or(0), 0);
    }
}
