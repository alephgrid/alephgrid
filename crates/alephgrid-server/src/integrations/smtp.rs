//! A small SMTP submission client for approval notices: plain-text messages to people of the
//! space, through the relay the operator configured (`--smtp-host` and friends). TLS is
//! required (STARTTLS on 587, or TLS from the start on 465) unless the relay is on this
//! machine; the server's certificate is checked against the system's roots. `AUTH PLAIN` is
//! sent only inside TLS. Nothing an agent writes reaches a header except a sanitized subject.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

/// How the connection to the relay is protected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtpTls {
    /// Plain first, then `STARTTLS` (port 587). The relay must offer it.
    StartTls,
    /// TLS from the first byte (port 465).
    Tls,
    /// No TLS: only for a relay on this machine.
    None,
}

impl SmtpTls {
    pub fn parse(s: &str) -> Option<SmtpTls> {
        Some(match s {
            "starttls" => SmtpTls::StartTls,
            "tls" => SmtpTls::Tls,
            "none" => SmtpTls::None,
            _ => return None,
        })
    }
}

/// The relay (server flags).
#[derive(Clone)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub tls: SmtpTls,
    pub user: Option<String>,
    pub password: Option<String>,
    /// The sender address (`--smtp-from`).
    pub from: String,
}

impl std::fmt::Debug for SmtpConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpConfig").field("host", &self.host).field("port", &self.port).field("tls", &self.tls).field("user", &self.user).field("from", &self.from).finish_non_exhaustive()
    }
}

impl SmtpConfig {
    /// Refuse settings that would send mail or credentials in the clear off this machine.
    pub fn check(&self) -> Result<()> {
        let loopback = matches!(self.host.as_str(), "localhost" | "127.0.0.1" | "::1");
        if self.tls == SmtpTls::None && !loopback {
            bail!("--smtp-tls none is only for a relay on this machine; use starttls or tls");
        }
        valid_address(&self.from).context("--smtp-from")?;
        Ok(())
    }
}

/// An address safe to put in an SMTP command and a header.
pub fn valid_address(a: &str) -> Result<()> {
    let ok = !a.is_empty() && a.len() <= 254 && a.contains('@') && !a.chars().any(|c| c.is_control() || c.is_whitespace() || matches!(c, '<' | '>' | ',' | ';' | '"' | '\\'));
    if !ok {
        bail!("{a:?} is not a plain email address");
    }
    Ok(())
}

const TIMEOUT: Duration = Duration::from_secs(20);

fn tls_config() -> Result<Arc<rustls::ClientConfig>> {
    let mut roots = rustls::RootCertStore::empty();
    for cert in rustls_native_certs::load_native_certs().certs {
        let _ = roots.add(cert);
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Ok(Arc::new(rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions()?.with_root_certificates(roots).with_no_client_auth()))
}

/// Read one reply (all its lines); its code and text.
async fn reply<S: AsyncRead + Unpin>(r: &mut BufReader<S>) -> Result<(u16, String)> {
    let mut text = String::new();
    loop {
        let mut line = String::new();
        let n = tokio::time::timeout(TIMEOUT, r.read_line(&mut line)).await.map_err(|_| anyhow!("the mail relay did not answer in time"))??;
        if n == 0 {
            bail!("the mail relay closed the connection");
        }
        if line.len() < 4 {
            bail!("the mail relay sent an unreadable reply");
        }
        let code: u16 = line[..3].parse().map_err(|_| anyhow!("the mail relay sent an unreadable reply"))?;
        text.push_str(line[4..].trim_end());
        text.push('\n');
        if line.as_bytes()[3] == b' ' {
            return Ok((code, text));
        }
        if text.len() > 64 * 1024 {
            bail!("the mail relay's reply is too long");
        }
    }
}

async fn command<S: AsyncRead + AsyncWrite + Unpin>(r: &mut BufReader<S>, line: &str, want: u16) -> Result<String> {
    tokio::time::timeout(TIMEOUT, async {
        r.get_mut().write_all(line.as_bytes()).await?;
        r.get_mut().write_all(b"\r\n").await?;
        r.get_mut().flush().await
    })
    .await
    .map_err(|_| anyhow!("the mail relay did not take the command in time"))??;
    let (code, text) = reply(r).await?;
    if code != want {
        let verb = line.split_whitespace().next().unwrap_or("");
        bail!("the mail relay refused {verb}: {code} {}", super::one_line(&text, 200));
    }
    Ok(text)
}

/// The message on the wire: CRLF line ends, lines starting with a dot doubled.
pub fn dot_stuffed(message: &str) -> String {
    let mut out = String::with_capacity(message.len() + 16);
    for line in message.replace("\r\n", "\n").split('\n') {
        if line.starts_with('.') {
            out.push('.');
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out
}

/// A header value: ASCII as is, anything else as an RFC 2047 encoded word.
fn header_text(s: &str) -> String {
    let s = super::one_line(s, 180);
    if s.is_ascii() {
        s
    } else {
        format!("=?UTF-8?B?{}?=", base64::engine::general_purpose::STANDARD.encode(s.as_bytes()))
    }
}

/// An RFC 5322 date for `secs` since the epoch (UTC).
pub fn rfc5322_date(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    let weekday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][(days.rem_euclid(7)) as usize];
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(m - 1) as usize];
    format!("{weekday}, {d:02} {month} {y} {:02}:{:02}:{:02} +0000", rem / 3600, (rem % 3600) / 60, rem % 60)
}

/// The full message (headers and a base64 text body).
pub fn message(from: &str, to: &str, subject: &str, body: &str) -> String {
    let now = crate::auth::now_ms() / 1000;
    let domain = from.rsplit('@').next().unwrap_or("localhost");
    let encoded = base64::engine::general_purpose::STANDARD.encode(body.as_bytes());
    let wrapped: Vec<&str> = encoded.as_bytes().chunks(76).map(|c| std::str::from_utf8(c).unwrap_or("")).collect();
    format!(
        "From: Alephgrid <{from}>\nTo: <{to}>\nSubject: {}\nDate: {}\nMessage-ID: <{}@{domain}>\nMIME-Version: 1.0\nContent-Type: text/plain; charset=utf-8\nContent-Transfer-Encoding: base64\nAuto-Submitted: auto-generated\n\n{}\n",
        header_text(subject),
        rfc5322_date(now),
        crate::auth::random_id(),
        wrapped.join("\n")
    )
}

async fn session<S: AsyncRead + AsyncWrite + Unpin>(r: &mut BufReader<S>, cfg: &SmtpConfig, tls: bool, to: &str, data: &str) -> Result<()> {
    let caps = command(r, "EHLO alephgrid", 250).await?;
    if let (Some(user), Some(pass)) = (&cfg.user, &cfg.password) {
        if !tls {
            bail!("the mail relay credentials are sent only over TLS");
        }
        if !caps.lines().any(|l| l.to_ascii_uppercase().starts_with("AUTH") && l.to_ascii_uppercase().contains("PLAIN")) {
            bail!("the mail relay does not offer AUTH PLAIN");
        }
        let token = base64::engine::general_purpose::STANDARD.encode(format!("\0{user}\0{pass}"));
        command(r, &format!("AUTH PLAIN {token}"), 235).await.map_err(|_| anyhow!("the mail relay refused the credentials"))?;
    }
    command(r, &format!("MAIL FROM:<{}>", cfg.from), 250).await?;
    command(r, &format!("RCPT TO:<{to}>"), 250).await?;
    command(r, "DATA", 354).await?;
    let stuffed = dot_stuffed(data);
    tokio::time::timeout(TIMEOUT, async {
        r.get_mut().write_all(stuffed.as_bytes()).await?;
        r.get_mut().write_all(b".\r\n").await?;
        r.get_mut().flush().await
    })
    .await
    .map_err(|_| anyhow!("the mail relay did not take the message in time"))??;
    let (code, text) = reply(r).await?;
    if code != 250 {
        bail!("the mail relay refused the message: {code} {}", super::one_line(&text, 200));
    }
    let _ = command(r, "QUIT", 221).await;
    Ok(())
}

/// Send one message to one person.
pub async fn send(cfg: &SmtpConfig, to: &str, subject: &str, body: &str) -> Result<()> {
    valid_address(to)?;
    let data = message(&cfg.from, to, subject, body);
    let tcp = tokio::time::timeout(TIMEOUT, tokio::net::TcpStream::connect((cfg.host.as_str(), cfg.port))).await.map_err(|_| anyhow!("the mail relay did not answer in time"))??;
    let name = rustls_pki_types::ServerName::try_from(cfg.host.clone()).map_err(|_| anyhow!("{} is not a host name TLS can check", cfg.host))?;
    match cfg.tls {
        SmtpTls::Tls => {
            let tls = tokio_rustls::TlsConnector::from(tls_config()?).connect(name, tcp).await.context("TLS with the mail relay")?;
            let mut r = BufReader::new(tls);
            let (code, _) = reply(&mut r).await?;
            if code != 220 {
                bail!("the mail relay greeted with {code}");
            }
            session(&mut r, cfg, true, to, &data).await
        }
        SmtpTls::StartTls => {
            let mut r = BufReader::new(tcp);
            let (code, _) = reply(&mut r).await?;
            if code != 220 {
                bail!("the mail relay greeted with {code}");
            }
            let caps = command(&mut r, "EHLO alephgrid", 250).await?;
            if !caps.lines().any(|l| l.trim().eq_ignore_ascii_case("STARTTLS")) {
                bail!("the mail relay does not offer STARTTLS");
            }
            command(&mut r, "STARTTLS", 220).await?;
            let tcp = r.into_inner();
            let tls = tokio_rustls::TlsConnector::from(tls_config()?).connect(name, tcp).await.context("TLS with the mail relay")?;
            session(&mut BufReader::new(tls), cfg, true, to, &data).await
        }
        SmtpTls::None => {
            let mut r = BufReader::new(tcp);
            let (code, _) = reply(&mut r).await?;
            if code != 220 {
                bail!("the mail relay greeted with {code}");
            }
            session(&mut r, cfg, false, to, &data).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_starting_with_a_dot_are_doubled() {
        assert_eq!(dot_stuffed("a\n.b\n..c"), "a\r\n..b\r\n...c\r\n");
    }

    #[test]
    fn dates_are_rfc_5322() {
        assert_eq!(rfc5322_date(0), "Thu, 01 Jan 1970 00:00:00 +0000");
        assert_eq!(rfc5322_date(1_796_558_400), "Sun, 06 Dec 2026 12:00:00 +0000");
    }

    #[test]
    fn addresses_cannot_carry_commands() {
        assert!(valid_address("a@b.example").is_ok());
        assert!(valid_address("a@b.example>\r\nRCPT TO:<x@y").is_err());
        assert!(valid_address("no-at-sign").is_err());
    }

    #[test]
    fn subjects_are_encoded_when_not_ascii() {
        let m = message("bot@x.example", "p@x.example", "Approve “this”\r\nBcc: evil@x", "body");
        assert!(m.contains("Subject: =?UTF-8?B?"));
        assert!(!m.contains("\nBcc:"));
    }
}
