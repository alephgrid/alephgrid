//! Integrations with the systems around agents (docs/INTEGRATIONS.md): gateways that call a
//! hook before a tool runs, identity providers that issue agent identities, observability
//! (OpenTelemetry), approval channels, and backup and recovery tools that read receipts.
//!
//! Every outbound address here comes from the operator (server flags) or a space owner, never
//! from an agent; owner addresses are checked like lake endpoints ([`net`]).

pub mod adapters;
pub mod approvals;
pub mod authz;
pub mod feed;
pub mod hooks;
pub mod httpsig;
pub mod issuers;
pub mod mentions;
pub mod net;
pub mod otel;
pub mod smtp;
pub mod wrap;

use std::sync::OnceLock;

/// Tables of this module in the control database (run after the store's own schema).
pub const DDL: &str = "
CREATE TABLE IF NOT EXISTS gateway_hooks(
    id VARCHAR PRIMARY KEY, space_id VARCHAR NOT NULL, name VARCHAR NOT NULL, adapter VARCHAR NOT NULL, auth VARCHAR NOT NULL,
    secret_hash VARCHAR, secret_sealed VARCHAR, cert_sha256 VARCHAR, connection_id VARCHAR NOT NULL, rules VARCHAR NOT NULL,
    created_by VARCHAR NOT NULL, created_at BIGINT NOT NULL, revoked_at BIGINT, last_used BIGINT);
CREATE TABLE IF NOT EXISTS receipt_feeds(
    id VARCHAR PRIMARY KEY, name VARCHAR NOT NULL, space_id VARCHAR, url VARCHAR, delivered_seq BIGINT NOT NULL DEFAULT 0,
    token_hash VARCHAR NOT NULL, secret_sealed VARCHAR, created_by VARCHAR NOT NULL, created_at BIGINT NOT NULL, revoked_at BIGINT,
    last_attempt BIGINT, last_error VARCHAR, failures BIGINT NOT NULL DEFAULT 0, next_attempt BIGINT, last_pulled BIGINT,
    lease_until BIGINT, lease_node VARCHAR);
CREATE TABLE IF NOT EXISTS comment_notices(
    person VARCHAR NOT NULL, workbook VARCHAR NOT NULL, sheet BIGINT NOT NULL, row_ix BIGINT NOT NULL, col_ix BIGINT NOT NULL,
    comment VARCHAR NOT NULL, author VARCHAR NOT NULL, assigned BOOLEAN NOT NULL, told_at BIGINT NOT NULL, seen BOOLEAN NOT NULL DEFAULT false);
ALTER TABLE oauth_tokens ADD COLUMN IF NOT EXISTS authorization_details VARCHAR;
CREATE TABLE IF NOT EXISTS trusted_issuers(
    id VARCHAR PRIMARY KEY, space_id VARCHAR NOT NULL, name VARCHAR NOT NULL, issuer VARCHAR NOT NULL, audience VARCHAR NOT NULL,
    jwks_uri VARCHAR NOT NULL, created_by VARCHAR NOT NULL, created_at BIGINT NOT NULL, revoked_at BIGINT);
CREATE TABLE IF NOT EXISTS issuer_mappings(
    id VARCHAR PRIMARY KEY, issuer_id VARCHAR NOT NULL, position BIGINT NOT NULL, claims VARCHAR NOT NULL, connection_id VARCHAR NOT NULL,
    created_by VARCHAR NOT NULL, created_at BIGINT NOT NULL, revoked_at BIGINT);
ALTER TABLE oauth_tokens ADD COLUMN IF NOT EXISTS subject VARCHAR;
CREATE TABLE IF NOT EXISTS approval_channels(
    space_id VARCHAR PRIMARY KEY, slack_sealed VARCHAR, slack_host VARCHAR, teams_sealed VARCHAR, teams_host VARCHAR,
    email BOOLEAN NOT NULL DEFAULT false, push BOOLEAN NOT NULL DEFAULT false, on_decided BOOLEAN NOT NULL DEFAULT false,
    updated_by VARCHAR NOT NULL, updated_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS approval_requests(
    id VARCHAR PRIMARY KEY, secret_hash VARCHAR NOT NULL, connection_id VARCHAR NOT NULL, space_id VARCHAR NOT NULL, workbook VARCHAR NOT NULL,
    changeset VARCHAR NOT NULL, approver VARCHAR NOT NULL, binding_message VARCHAR, status VARCHAR NOT NULL, created_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL, last_poll BIGINT, decided_at BIGINT);
";

/// What the operator configured for integrations (server flags).
#[derive(Debug, Clone, Default)]
pub struct Settings {
    /// Let owners name hosts on private networks or this machine (`--allow-private-integration-endpoints`).
    pub allow_private_endpoints: bool,
    /// The header a TLS-terminating proxy puts a verified client certificate in (RFC 9440
    /// `Client-Cert`), for hooks that authenticate with mutual TLS (`--hook-client-cert-header`).
    pub client_cert_header: Option<String>,
    /// Where spans go (`--otlp-endpoint`); none: no spans.
    pub otlp: Option<otel::OtlpConfig>,
    /// The mail relay for approval notices (`--smtp-host` and friends); none: no email.
    pub smtp: Option<smtp::SmtpConfig>,
}

/// The settings of the server this process runs (set once at start; tests may leave it unset).
static SETTINGS: OnceLock<Settings> = OnceLock::new();

/// Record the operator's settings (first call wins).
pub fn configure(settings: &Settings) {
    net::ALLOW_PRIVATE.store(settings.allow_private_endpoints, std::sync::atomic::Ordering::Relaxed);
    let _ = SETTINGS.set(settings.clone());
}

pub fn settings() -> Settings {
    SETTINGS.get().cloned().unwrap_or_default()
}

/// Called after every receipt is appended to the ledger. Cheap: never blocks on the network.
pub fn receipt_appended(r: &crate::governance::ledger::Receipt) {
    otel::receipt_span(r);
    feed::wake().notify_waiters();
}

/// Start what runs in the background for integrations (call once, inside the runtime).
pub fn start(state: &crate::state::Shared) -> Vec<tokio::task::JoinHandle<()>> {
    let mut tasks = vec![feed::start(state)];
    if let Some(cfg) = settings().otlp {
        if let Some(t) = otel::start(cfg) {
            tasks.push(t);
        }
    }
    tasks
}

/// HMAC-SHA256 of `data` under `key`, hex.
pub fn hmac_hex(key: &[u8], data: &[u8]) -> String {
    use hmac::{Hmac, Mac};
    let mut m = <Hmac<sha2::Sha256> as Mac>::new_from_slice(key).expect("HMAC takes any key length");
    m.update(data);
    alephgrid_auth::hex(&m.finalize().into_bytes())
}

/// HMAC-SHA256 of `data` under `key`, raw bytes.
pub fn hmac_raw(key: &[u8], data: &[u8]) -> Vec<u8> {
    use hmac::{Hmac, Mac};
    let mut m = <Hmac<sha2::Sha256> as Mac>::new_from_slice(key).expect("HMAC takes any key length");
    m.update(data);
    m.finalize().into_bytes().to_vec()
}

/// Text from people or agents as one plain line of at most `max` characters (no control
/// characters), for messages and logs.
pub fn one_line(s: &str, max: usize) -> String {
    let t: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > max {
        format!("{}…", t.chars().take(max.saturating_sub(1)).collect::<String>())
    } else {
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc_4231_case_2() {
        assert_eq!(hmac_hex(b"Jefe", b"what do ya want for nothing?"), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    }

    #[test]
    fn one_line_strips_control_characters_and_shortens() {
        assert_eq!(one_line("a\nb\t c", 10), "a b c");
        assert_eq!(one_line("abcdefghij", 5), "abcd…");
    }
}
