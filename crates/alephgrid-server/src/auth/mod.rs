//! Identity and authorization (phase 7). See docs/TEAMS.md.
//!
//! * An **organization** has members (`admin` or `member`) and owns **spaces**; a space
//!   holds workbooks (each `workbook.json` names its space).
//! * A space grants roles (`owner`, `editor`, `auditor`, `viewer`) to users and to
//!   identity-provider groups. An `auditor` reads like a viewer and may also export the
//!   space's evidence (receipts, changesets, decisions); it never changes or decides
//!   anything. Organization admins are owners of every space of their organization; the
//!   instance admin (made at setup) is an admin of every organization. Only members of the
//!   organization receive a space's roles, directly or through a group.
//! * A request acts as a [`Principal`]: the local user (`--auth local`, loopback only), a
//!   signed-in user (cookie session) or a service token (`Authorization: Bearer`, one
//!   space, read-only). Every HTTP route and WebSocket operation names the [`Cap`] it needs;
//!   [`Auth::require_space`] decides.
//! * Only people change data or decide on what agents propose. A service token reads; the
//!   `--legacy-writing-tokens` flag lets tokens made as `editor` before this rule keep
//!   writing for one release, each change recorded as unreviewed automation.
//! * Objects a principal cannot see are reported as not found, never as forbidden, so an id
//!   from another space reveals nothing.

pub mod cache;
pub mod csrf;
pub mod dpop;
pub mod keyclient;
pub mod keys;
pub mod local;
pub mod oauth;
pub mod oidc;
pub mod passkeys;
pub mod providers;
pub mod realm;
pub mod refused;
pub mod routes;
pub mod scim;
pub mod sharelinks;
pub mod store;
pub mod tickets;

use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use axum::http::HeaderMap;
use base64::Engine;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use store::{MemberKind, Org, Space, Store, User};

/// Name of the session cookie over http.
pub const SESSION_COOKIE: &str = "alephgrid_session";
/// Name of the session cookie when `--public-url` is https: `__Host-` makes browsers refuse it
/// from a sibling subdomain or with a `Domain` or a path other than `/`.
pub const SECURE_SESSION_COOKIE: &str = "__Host-alephgrid_session";

/// The session cookie a request carries; `__Host-` wins when both arrive.
pub fn session_secret(headers: &HeaderMap) -> Option<&str> {
    cookie(headers, SECURE_SESSION_COOKIE).or_else(|| cookie(headers, SESSION_COOKIE)).filter(|s| !s.is_empty())
}
/// Prefix of service-token secrets.
pub const TOKEN_PREFIX: &str = "agt_";
/// Longest a service token may live.
pub const MAX_TOKEN_DAYS: u64 = 366;
/// Failed sign-ins per email within [`LOCKOUT`] before further attempts are refused.
pub const MAX_FAILURES: u32 = 5;
pub const LOCKOUT: Duration = Duration::from_secs(15 * 60);
pub const MIN_PASSWORD: usize = 10;
/// Headers some proxies set to assert an identity. Alephgrid never trusts them and refuses
/// requests that carry them, so a deployment cannot believe it is protected by them.
pub const IDENTITY_HEADERS: &[&str] =
    &["x-forwarded-user", "x-forwarded-email", "x-forwarded-preferred-username", "x-remote-user", "remote-user", "x-auth-request-user", "x-auth-request-email", "x-webauth-user"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SpaceRole {
    Viewer,
    /// Reads like a viewer and adds comments. What a shared link gives; a space may grant it too.
    Commenter,
    /// Reads like a viewer and exports evidence (receipts, changesets, decisions, history).
    /// Never edits, decides, publishes, creates agents or changes settings. It ranks below
    /// `editor`: a person with both an auditor and an editor grant is an editor.
    Auditor,
    Editor,
    Owner,
}

impl SpaceRole {
    pub fn as_str(self) -> &'static str {
        match self {
            SpaceRole::Viewer => "viewer",
            SpaceRole::Commenter => "commenter",
            SpaceRole::Auditor => "auditor",
            SpaceRole::Editor => "editor",
            SpaceRole::Owner => "owner",
        }
    }

    pub fn parse(s: &str) -> Option<SpaceRole> {
        match s {
            "viewer" => Some(SpaceRole::Viewer),
            "commenter" => Some(SpaceRole::Commenter),
            "auditor" => Some(SpaceRole::Auditor),
            "editor" => Some(SpaceRole::Editor),
            "owner" => Some(SpaceRole::Owner),
            _ => None,
        }
    }

    /// Whether this role may do `cap`. Evidence is for owners and auditors only: an editor
    /// outranks an auditor but does not audit.
    pub fn allows(self, cap: Cap) -> bool {
        match cap {
            Cap::Audit => matches!(self, SpaceRole::Auditor | SpaceRole::Owner),
            Cap::Comment => matches!(self, SpaceRole::Commenter | SpaceRole::Editor | SpaceRole::Owner),
            _ => self >= cap.least_role(),
        }
    }

    /// Whether the role only reads (viewer, auditor).
    pub fn read_only(self) -> bool {
        self < SpaceRole::Editor
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum OrgRole {
    Member,
    Admin,
}

impl OrgRole {
    pub fn as_str(self) -> &'static str {
        match self {
            OrgRole::Member => "member",
            OrgRole::Admin => "admin",
        }
    }

    pub fn parse(s: &str) -> Option<OrgRole> {
        match s {
            "member" => Some(OrgRole::Member),
            "admin" => Some(OrgRole::Admin),
            _ => None,
        }
    }
}

/// What a request does to a space or one of its workbooks. Each HTTP route and WebSocket
/// operation names one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Cap {
    /// See the space, open its workbooks and read them.
    View,
    /// Run read-only SQL (still subject to `--disable-sql` and the SQL policy).
    Query,
    /// Download data (table, query and XLSX exports).
    Export,
    /// Add comments to a workbook.
    Comment,
    /// Change workbook contents: cells, tables, sheets, saved queries and views, imports.
    Edit,
    /// Publish workbook function versions and change their pins.
    Publish,
    /// Create, duplicate, rename, star or move workbooks into this space.
    CreateWorkbook,
    /// Move workbooks to the trash and restore them.
    DeleteWorkbook,
    /// Remove trashed workbooks for good.
    Purge,
    /// Grant and remove roles, create service tokens.
    ManageMembers,
    /// Rename or delete the space.
    ManageSpace,
    /// Choose a workbook's compute profile (7.15); dedicated profiles also need an
    /// organization admin.
    ChooseCompute,
    /// Approve or reject what agents propose (the space's `decide_role`, owner by default).
    /// Only people hold it: tokens are refused whatever their role.
    Decide,
    /// Export evidence: receipts with the keys to verify them, changesets, decisions and
    /// history over a period (owners and auditors).
    Audit,
}

impl Cap {
    pub fn least_role(self) -> SpaceRole {
        match self {
            Cap::View | Cap::Query | Cap::Export => SpaceRole::Viewer,
            Cap::Edit | Cap::Publish | Cap::CreateWorkbook | Cap::DeleteWorkbook => SpaceRole::Editor,
            Cap::Purge | Cap::ManageMembers | Cap::ManageSpace | Cap::ChooseCompute | Cap::Decide => SpaceRole::Owner,
            Cap::Comment => SpaceRole::Commenter,
            // Not by rank: see [`SpaceRole::allows`].
            Cap::Audit => SpaceRole::Auditor,
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Cap::View => "view this space",
            Cap::Query => "run SQL in this space",
            Cap::Export => "download data from this space",
            Cap::Comment => "comment in this space",
            Cap::Edit => "change workbooks in this space",
            Cap::Publish => "publish functions in this space",
            Cap::CreateWorkbook => "add or change workbooks in this space",
            Cap::DeleteWorkbook => "delete workbooks in this space",
            Cap::Purge => "permanently remove workbooks of this space",
            Cap::ManageMembers => "manage this space's members",
            Cap::ManageSpace => "rename or delete this space",
            Cap::ChooseCompute => "choose compute profiles in this space",
            Cap::Decide => "decide on agent proposals in this space",
            Cap::Audit => "export evidence from this space",
        }
    }
}

/// How the server authenticates requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    /// No sign-in: one local user with every right. Only for a server bound to loopback.
    Local,
    /// Users sign in (password or OIDC); roles apply.
    Accounts,
}

/// Why a request was refused.
#[derive(Debug, thiserror::Error)]
pub enum Denied {
    #[error("sign in to continue")]
    Unauthenticated,
    #[error("you do not have permission to {0}")]
    Forbidden(String),
    /// Refused, with the message as written (sign-in and invitation failures).
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    BadRequest(String),
    /// Refused for now: something else is running, or it ran moments ago (HTTP 409).
    #[error("{0}")]
    Conflict(String),
    /// The sign-in is too old for this action: re-authenticate (`POST /api/auth/reauth`, or sign
    /// in again with single sign-on) and retry.
    #[error("confirm it is you: sign in again to {0}")]
    StepUp(String),
}

impl Denied {
    pub fn code(&self) -> &'static str {
        match self {
            Denied::Unauthenticated => "unauthenticated",
            Denied::Forbidden(_) | Denied::Refused(_) => "forbidden",
            Denied::NotFound(_) => "not_found",
            Denied::BadRequest(_) => "bad_request",
            Denied::Conflict(_) => "conflict",
            Denied::StepUp(_) => "step_up_required",
        }
    }
}

pub fn forbidden(what: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Denied::Forbidden(what.into()))
}

pub fn refused(message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Denied::Refused(message.into()))
}

pub fn not_found(what: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Denied::NotFound(what.into()))
}

pub fn bad_request(message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Denied::BadRequest(message.into()))
}

pub fn conflict(message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Denied::Conflict(message.into()))
}

/// Who is making a request.
#[derive(Debug, Clone)]
pub enum Principal {
    /// `--auth local`: the person at this machine, holding the local session (see
    /// [`local`]).
    Local,
    /// `--auth local` without the local session: another program on this machine, or a page
    /// that was not opened by the server. It reads; it never changes anything or decides.
    LocalReader,
    User { user: Arc<User>, session: String, expires_at: u64 },
    Token { id: String, name: String, space: String, role: SpaceRole, expires_at: u64 },
    /// Whoever holds a link to one workbook (see [`sharelinks`]), signed in (`user`) or not. It
    /// has no role in any space.
    Link { id: String, workbook: String, role: SpaceRole, user: Option<String>, expires_at: u64 },
}

impl Principal {
    /// How the audit log names this principal.
    pub fn actor(&self) -> String {
        match self {
            Principal::Local => "local".into(),
            Principal::LocalReader => "local:reader".into(),
            Principal::User { user, .. } => format!("user:{}", user.id),
            Principal::Token { id, .. } => format!("token:{id}"),
            Principal::Link { user: Some(user), .. } => format!("user:{user}"),
            Principal::Link { id, .. } => format!("link:{id}"),
        }
    }

    pub fn user_id(&self) -> Option<&str> {
        match self {
            Principal::User { user, .. } => Some(&user.id),
            _ => None,
        }
    }

    pub fn is_instance_admin(&self) -> bool {
        match self {
            Principal::Local => true,
            Principal::LocalReader => false,
            Principal::User { user, .. } => user.instance_admin,
            Principal::Token { .. } | Principal::Link { .. } => false,
        }
    }

    /// When this principal's credential stops being valid (ms), if ever.
    /// Whether a person is behind this principal (the local user or a signed-in user), as
    /// opposed to a token. Only people decide on what agents propose.
    pub fn is_person(&self) -> bool {
        matches!(self, Principal::Local | Principal::User { .. })
    }

    pub fn expires_at(&self) -> Option<u64> {
        match self {
            Principal::Local | Principal::LocalReader => None,
            Principal::User { expires_at, .. } | Principal::Token { expires_at, .. } | Principal::Link { expires_at, .. } => Some(*expires_at),
        }
    }
}

/// Settings for sessions and sign-in.
#[derive(Debug, Clone)]
pub struct AuthConfig {
    pub mode: AuthMode,
    /// Externally visible base URL (`https://grid.example.com`), without a trailing slash.
    /// Required for OIDC; makes cookies `Secure` when it is https, and fixes the origins
    /// and hosts accepted.
    pub public_url: Option<String>,
    pub session_ttl: Duration,
    /// A session unused this long ends (`--session-idle-minutes`, 120).
    pub session_idle: Duration,
    /// Deciding on agent proposals needs a sign-in at most this old (`--step-up-minutes`, 60;
    /// zero turns the check off).
    pub step_up: Duration,
    pub oidc: Option<oidc::OidcConfig>,
    /// Create this instance admin at first start instead of printing a setup code.
    pub bootstrap: Option<(String, String)>,
    /// Host names (without port) requests may address; `None` accepts any. Protects a
    /// loopback server from DNS rebinding.
    pub allowed_hosts: Option<Vec<String>>,
    /// `--unsafe-trust-loopback`: in `--auth local`, treat every request as the local user,
    /// without the local session (the behaviour before 0.5.0; scripted browsers in tests).
    pub trust_loopback: bool,
    /// Where the master key is (`--master-key-file`, `ALEPHGRID_MASTER_KEY`, or
    /// `.control/keys/master.key`). Every stored secret is hashed under a key derived from it.
    pub master_key: alephgrid_auth::KeySource,
    /// Let service tokens made as `editor` keep their role, for one release
    /// (`--legacy-writing-tokens`). Off: every service token is read-only.
    pub legacy_writing_tokens: bool,
    /// Accept static agent tokens (`agc_`) at `/mcp` from any peer
    /// (`--allow-static-agent-tokens-remote`). Off: only from a loopback peer with no
    /// forwarding header; remote clients use OAuth (docs/decisions/0001-auth-election.md Q5).
    pub allow_static_agent_tokens_remote: bool,
}

/// Names of this machine's loopback interface.
pub fn loopback_hosts() -> Vec<String> {
    vec!["localhost".into(), "127.0.0.1".into(), "[::1]".into()]
}

impl Default for AuthConfig {
    fn default() -> Self {
        AuthConfig {
            mode: AuthMode::Local,
            public_url: None,
            session_ttl: Duration::from_secs(12 * 3600),
            session_idle: Duration::from_secs(120 * 60),
            step_up: Duration::from_secs(60 * 60),
            oidc: None,
            bootstrap: None,
            allowed_hosts: Some(loopback_hosts()),
            master_key: alephgrid_auth::KeySource::Default,
            trust_loopback: false,
            legacy_writing_tokens: false,
            allow_static_agent_tokens_remote: false,
        }
    }
}

pub struct Auth {
    pub config: AuthConfig,
    pub store: Arc<Store>,
    /// Records of workbook changes, imports and exports waiting for the audit writer.
    audit_tx: Mutex<std::sync::mpsc::Sender<AuditMessage>>,
    audit_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// Bumped by every change to identities, roles, sessions, tokens or a workbook's
    /// space; open connections recheck their access when it moves.
    generation: tokio::sync::watch::Sender<u64>,
    /// Bounds how many password checks run at once.
    hashing: Gate,
    /// One-time code that creates the instance admin while no user exists.
    setup_code: Mutex<Option<String>>,
    /// The identity provider people sign in through, if any: from the command line, or saved
    /// by an instance admin (`/api/admin/sso`, EA.14.2), which replaces it at once.
    oidc: std::sync::RwLock<Option<Arc<oidc::Oidc>>>,
    /// The local session (`--auth local`); set by the server at start.
    pub local: Option<local::LocalAuth>,
    /// The receipt ledger's signing key; set by the server at start.
    pub ledger: Option<crate::governance::ledger::Ledger>,
    /// The workload identity key for on-behalf-of lake reads; set by the server at start.
    pub wid: Option<crate::governance::broker::Wid>,
    /// Agent tokens that verified recently (EA.5.6), valid only at the current epoch.
    /// Verified agent tokens: the connection and the DPoP key a token is bound to, if any.
    pub tokens: cache::TokenCache<(store::AgentConnection, Option<String>)>,
    /// The ticket key (EA.14.4); set by the server at start.
    pub tickets: Option<tickets::Tickets>,
    /// Changes of access made on this node (not those a cluster peer reported).
    local_bumps: std::sync::atomic::AtomicU64,
}

/// 32 random bytes, URL-safe base64.
pub fn secret() -> String {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("the operating system's random source");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

/// A short random id (16 hex characters).
pub fn random_id() -> String {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).expect("the operating system's random source");
    crate::runtime::hex(&b)
}

/// The bearer token of a request, if it has an `Authorization` header. The scheme is matched
/// without regard to case (RFC 9110); any other scheme is refused rather than ignored, so a
/// request never falls back to a session cookie it may not have meant to send.
/// The `Authorization` scheme and credential: `Bearer` or `DPoP` (RFC 9449 §7.1).
pub fn bearer_or_dpop(headers: &HeaderMap) -> Result<Option<(bool, &str)>> {
    let Some(v) = headers.get(axum::http::header::AUTHORIZATION) else { return Ok(None) };
    let v = v.to_str().map_err(|_| Denied::Unauthenticated)?;
    match v.trim_start().split_once(' ') {
        Some((scheme, token)) if scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty() => Ok(Some((false, token.trim()))),
        Some((scheme, token)) if scheme.eq_ignore_ascii_case("dpop") && !token.trim().is_empty() => Ok(Some((true, token.trim()))),
        _ => bail!(Denied::Unauthenticated),
    }
}

pub fn bearer(headers: &HeaderMap) -> Result<Option<&str>> {
    let Some(v) = headers.get(axum::http::header::AUTHORIZATION) else { return Ok(None) };
    let v = v.to_str().map_err(|_| Denied::Unauthenticated)?;
    match v.trim_start().split_once(' ') {
        Some((scheme, token)) if scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty() => Ok(Some(token.trim())),
        _ => bail!(Denied::Unauthenticated),
    }
}

/// Plain SHA-256 (hex), only for values kept in memory (OAuth codes); stored secrets use
/// [`Store::hash`].
pub fn hash_plain(s: &str) -> String {
    alephgrid_auth::hex(&<sha2::Sha256 as sha2::Digest>::digest(s.as_bytes()))
}

/// Constant-time equality of two hashes.
pub(crate) fn same(a: &str, b: &str) -> bool {
    alephgrid_auth::ct_eq(a, b)
}

pub fn hash_password(password: &str) -> Result<String> {
    use argon2::password_hash::{PasswordHasher, SaltString};
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|e| anyhow!("random source: {e}"))?;
    let salt = SaltString::encode_b64(&salt).map_err(|e| anyhow!("{e}"))?;
    Ok(argon2::Argon2::default().hash_password(password.as_bytes(), &salt).map_err(|e| anyhow!("{e}"))?.to_string())
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    use argon2::password_hash::{PasswordHash, PasswordVerifier};
    PasswordHash::new(hash).is_ok_and(|h| argon2::Argon2::default().verify_password(password.as_bytes(), &h).is_ok())
}

/// A hash to verify against when the email is unknown, so both cases take as long.
fn decoy_hash() -> &'static str {
    static H: OnceLock<String> = OnceLock::new();
    H.get_or_init(|| hash_password("decoy password, never matches").unwrap_or_default())
}

/// Set a password user's password with the server stopped (`alephgrid --reset-password`), for
/// an instance admin who lost theirs: there is no other way back in without one. Ends the
/// user's sessions and records `password_reset` in the audit log. Refuses while a server holds
/// the data directory, for an unknown email and for a single-sign-on-only account.
pub fn reset_password_offline(data_dir: &std::path::Path, key: &alephgrid_auth::KeySource, email: &str, password: &str) -> Result<store::User> {
    let control = data_dir.join(".control");
    let db = control.join("control.duckdb");
    if !db.exists() {
        bail!("{} holds no Alephgrid accounts", data_dir.display());
    }
    let lock = std::fs::File::create(control.join("controller.lock"))?;
    if lock.try_lock().is_err() {
        bail!("an Alephgrid server is using {}; stop it first", data_dir.display());
    }
    check_password_rules(password)?;
    let store = Store::open_keyed(&db, &[], key)?;
    let user = store.user_by_email(email)?.ok_or_else(|| anyhow!("no user has the email {email}"))?;
    if user.password_hash.is_none() {
        bail!("{email} signs in with single sign-on only; it has no password to reset");
    }
    store.set_password(&user.id, &hash_password(password)?)?;
    store.delete_sessions_except(&user.id, "")?;
    store.audit(&store::Audit {
        actor: "cli",
        action: "password_reset",
        org_id: None,
        space_id: None,
        workbook: None,
        denied: false,
        detail: serde_json::json!({ "user": user.id }),
    })?;
    Ok(user)
}

pub fn check_password_rules(password: &str) -> Result<()> {
    if password.chars().count() < MIN_PASSWORD {
        bail!(Denied::BadRequest(format!("use a password of at least {MIN_PASSWORD} characters")));
    }
    Ok(())
}

pub fn normalize_email(email: &str) -> Result<String> {
    let e = email.trim().to_lowercase();
    let valid = e.len() <= 254 && e.split_once('@').is_some_and(|(a, d)| !a.is_empty() && d.contains('.') && !d.starts_with('.') && !d.ends_with('.')) && !e.chars().any(char::is_whitespace);
    if !valid {
        bail!(Denied::BadRequest(format!("{email:?} is not an email address")));
    }
    Ok(e)
}

/// On a refused sign-in that leaves no audit event: anyone can send any number of them, and
/// the log is never pruned. The failures before a lockout and its first refusal are recorded.
#[derive(Debug, thiserror::Error)]
#[error("sign-in refused")]
pub struct NotAudited;

/// A counting gate for blocking threads: at most `n` holders at once.
struct Gate {
    free: Mutex<usize>,
    cv: Condvar,
}

struct GateGuard<'a>(&'a Gate);

impl Gate {
    fn new(n: usize) -> Gate {
        Gate { free: Mutex::new(n), cv: Condvar::new() }
    }

    fn acquire(&self) -> GateGuard<'_> {
        let mut free = self.free.lock().unwrap();
        while *free == 0 {
            free = self.cv.wait(free).unwrap();
        }
        *free -= 1;
        GateGuard(self)
    }
}

impl Drop for GateGuard<'_> {
    fn drop(&mut self) {
        *self.0.free.lock().unwrap() += 1;
        self.0.cv.notify_one();
    }
}

/// The value of cookie `name` in a request.
pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get_all(axum::http::header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|kv| {
        let (k, v) = kv.trim().split_once('=')?;
        (k == name).then_some(v)
    })
}

pub fn now_ms() -> u64 {
    alephgrid_core::storage::now_ms()
}

impl Auth {
    /// The identity provider people sign in through, if any.
    pub fn oidc(&self) -> Option<Arc<oidc::Oidc>> {
        self.oidc.read().unwrap().clone()
    }

    /// Replace the identity provider (or remove it with `None`).
    pub fn set_oidc(&self, o: Option<oidc::Oidc>) {
        *self.oidc.write().unwrap() = o.map(Arc::new);
    }

    pub fn new(config: AuthConfig, store: Store) -> Result<Auth> {
        // Command-line settings win; otherwise those an admin saved in this control database.
        let oidc_config = match config.oidc.clone() {
            Some(c) => Some(c),
            None => oidc::stored_config(&store, config.public_url.as_deref()).unwrap_or_else(|e| {
                tracing::warn!("the saved single sign-on settings could not be read: {e:#}");
                None
            }),
        };
        let oidc = std::sync::RwLock::new(oidc_config.map(oidc::Oidc::new).transpose()?.map(Arc::new));
        let store = Arc::new(store);
        let (tx, rx) = std::sync::mpsc::channel();
        let writer = store.clone();
        let thread = std::thread::Builder::new().name("audit".into()).spawn(move || audit_writer(&writer, rx))?;
        let auth = Auth {
            config,
            store,
            audit_tx: Mutex::new(tx),
            audit_thread: Mutex::new(Some(thread)),
            generation: tokio::sync::watch::Sender::new(1),
            hashing: Gate::new(std::thread::available_parallelism().map_or(2, |n| n.get()).max(2)),
            setup_code: Mutex::new(None),
            oidc,
            local: None,
            ledger: None,
            wid: None,
            tokens: cache::TokenCache::default(),
            tickets: None,
            local_bumps: std::sync::atomic::AtomicU64::new(0),
        };
        if auth.config.mode == AuthMode::Accounts {
            let writing = auth.store.writing_tokens()?;
            if auth.config.legacy_writing_tokens {
                tracing::warn!("--legacy-writing-tokens: {} made as editor may change data without review; each change is recorded as unreviewed automation. This flag will be removed in the next release", alephgrid_core::words::counted(writing, "service token"));
            } else if writing > 0 {
                tracing::warn!("{} made as editor can now only read; to keep writing for one release, start with --legacy-writing-tokens", alephgrid_core::words::counted(writing, "service token"));
            }
        }
        if auth.config.mode == AuthMode::Accounts && auth.store.user_count()? == 0 {
            match auth.config.bootstrap.clone() {
                Some((email, password)) => {
                    auth.setup(&email, "Administrator", &password)?;
                    tracing::info!("created the instance admin {email}");
                }
                None => *auth.setup_code.lock().unwrap() = Some(secret()[..12].to_string()),
            }
        }
        Ok(auth)
    }

    pub fn mode(&self) -> AuthMode {
        self.config.mode
    }

    pub fn generation(&self) -> u64 {
        *self.generation.borrow()
    }

    /// Note a change that may alter someone's access.
    pub fn bump(&self) {
        self.local_bumps.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.generation.send_modify(|g| *g += 1);
    }

    /// A cluster peer reported a change of access: move the epoch without passing it on.
    pub fn bump_from_peer(&self) {
        self.generation.send_modify(|g| *g += 1);
    }

    /// How many changes of access this node made since start.
    pub fn local_bumps(&self) -> u64 {
        self.local_bumps.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Notified at every [`Auth::bump`].
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.generation.subscribe()
    }

    /// The one-time setup code, while the instance has no admin.
    pub fn setup_code(&self) -> Option<String> {
        self.setup_code.lock().unwrap().clone()
    }

    pub fn needs_setup(&self) -> bool {
        self.setup_code.lock().unwrap().is_some()
    }

    /// Create the instance admin: admin of every organization.
    fn setup(&self, email: &str, name: &str, password: &str) -> Result<User> {
        let email = normalize_email(email)?;
        check_password_rules(password)?;
        let hashed = hash_password(password)?;
        let user = self.store.txn(|c| {
            let u = Store::create_user(c, &random_id(), &email, name.trim(), Some(&hashed), None, &[], true)?;
            let mut s = c.prepare("SELECT id FROM orgs")?;
            let orgs: Vec<String> = s.query_map([], |r| r.get(0))?.collect::<duckdb::Result<_>>()?;
            for o in orgs {
                Store::set_org_role(c, &o, &u.id, OrgRole::Admin)?;
            }
            Store::audit_in(c, &store::Audit { actor: "system", action: "instance_admin_created", detail: serde_json::json!({ "user": u.id }), ..Default::default() })?;
            Ok(u)
        })?;
        self.bump();
        Ok(user)
    }

    /// Finish setup with the one-time code.
    pub fn complete_setup(&self, code: &str, email: &str, name: &str, password: &str) -> Result<User> {
        let mut guard = self.setup_code.lock().unwrap();
        match guard.as_deref() {
            Some(c) if same(&self.store.hash(c), &self.store.hash(code.trim())) => {}
            Some(_) => bail!(Denied::Refused("the setup code is wrong (it is printed when the server starts)".into())),
            None => bail!(Denied::BadRequest("this server is already set up; sign in instead".into())),
        }
        let user = self.setup(email, if name.trim().is_empty() { "Administrator" } else { name }, password)?;
        *guard = None;
        Ok(user)
    }

    // -------------------------------------------------------------- sign-in

    /// Count a sign-in attempt for `key` before checking it, in one step, so attempts made
    /// at the same time cannot all slip under the limit. Refused (with the time left) when
    /// `key` already has `MAX_FAILURES` failures within `LOCKOUT`.
    fn begin_attempt(&self, key: &str) -> Result<()> {
        let Err(t) = self.store.throttle_attempt(&format!("email:{key}"), MAX_FAILURES, LOCKOUT.as_millis() as u64)? else { return Ok(()) };
        let e = refused(format!("too many failed sign-ins; try again in {}", alephgrid_core::words::counted(Duration::from_millis(t.left_ms).as_secs().div_ceil(60), "minute")));
        Err(if t.first { e } else { e.context(NotAudited) })
    }

    /// Whether `password` is the current one of `user`, who is signed in. It counts as a sign-in
    /// attempt, so a held session is no way around the limit on guesses.
    pub fn confirm_password(&self, user: &User, password: &str) -> Result<bool> {
        let Some(hash) = user.password_hash.as_deref() else { return Ok(false) };
        let key = user.email.trim().to_lowercase();
        self.begin_attempt(&key)?;
        let _hashing = self.hashing.acquire();
        let ok = verify_password(password, hash);
        if ok {
            self.store.throttle_clear(&format!("email:{key}"))?;
        }
        Ok(ok)
    }

    /// Check an email and password; the same message whatever was wrong. Something that is not
    /// an email address names no account: it is refused before anything is written about it.
    pub fn password_login(&self, email: &str, password: &str) -> Result<User> {
        let Ok(key) = normalize_email(email) else {
            return Err(refused("the email or password is wrong").context(NotAudited));
        };
        self.begin_attempt(&key)?;
        // Argon2 holds about 19 MiB while it runs: a few at a time.
        let _hashing = self.hashing.acquire();
        let user = self.store.user_by_email(&key)?;
        let hash = user.as_ref().and_then(|u| u.password_hash.clone());
        let ok = verify_password(password, hash.as_deref().unwrap_or_else(|| decoy_hash()));
        match user {
            Some(u) if ok && hash.is_some() && !u.disabled => {
                self.store.throttle_clear(&format!("email:{key}"))?;
                Ok(u)
            }
            // The attempt was counted when it began.
            _ => bail!(Denied::Refused("the email or password is wrong".into())),
        }
    }

    /// Start a session for `user`; returns the cookie secret.
    pub fn start_session(&self, user: &User, via: &str) -> Result<(String, u64)> {
        let s = secret();
        let expires = now_ms() + self.config.session_ttl.as_millis() as u64;
        self.store.create_session(&self.store.hash(&s), &user.id, expires, via)?;
        Ok((s, expires))
    }

    /// [`Auth::start_session`] after single sign-on. The provider may have asked the person for
    /// nothing, so the session counts as authenticated when the provider says they last were
    /// (`auth_time`, seconds). A provider that does not say gives a session that needs a
    /// step-up first.
    pub fn start_sso_session(&self, user: &User, auth_time: Option<u64>) -> Result<(String, u64)> {
        let (s, expires) = self.start_session(user, "sso")?;
        let at = auth_time.map_or(0, |t| t.saturating_mul(1000).min(now_ms()));
        self.store.set_auth_time(&self.store.hash(&s), at)?;
        Ok((s, expires))
    }

    pub fn end_session(&self, secret: &str) -> Result<()> {
        self.store.delete_session(&self.store.hash(secret))?;
        self.bump();
        Ok(())
    }

    /// The `Set-Cookie` value for a session (or clearing it with `None`).
    pub fn session_cookie(&self, value: Option<(&str, u64)>) -> String {
        let secure = self.config.public_url.as_deref().is_some_and(|u| u.starts_with("https://"));
        let attrs = format!("Path=/; HttpOnly; SameSite=Lax{}", if secure { "; Secure" } else { "" });
        let name = if secure { SECURE_SESSION_COOKIE } else { SESSION_COOKIE };
        match value {
            Some((v, expires)) => format!("{name}={v}; {attrs}; Max-Age={}", expires.saturating_sub(now_ms()) / 1000),
            None => format!("{name}=; {attrs}; Max-Age=0"),
        }
    }

    /// Who sent a request: the local user, a session cookie or a bearer token.
    pub fn authenticate(&self, headers: &HeaderMap) -> Result<Principal> {
        if self.config.mode == AuthMode::Local {
            if self.config.trust_loopback {
                return Ok(Principal::Local);
            }
            let held = local::presented(headers).is_some_and(|s| self.local.as_ref().is_some_and(|l| l.check(&s)));
            return Ok(if held { Principal::Local } else { Principal::LocalReader });
        }
        if let Some(b) = bearer(headers)? {
            return self.token_principal(b);
        }
        match session_secret(headers) {
            Some(s) => self.session_principal(s),
            None => bail!(Denied::Unauthenticated),
        }
    }

    fn session_principal(&self, secret: &str) -> Result<Principal> {
        let h = self.store.hash(secret);
        let Some(s) = self.store.session(&h)? else { bail!(Denied::Unauthenticated) };
        if s.expires_at <= now_ms() || self.idle_expired(&s) {
            self.store.delete_session(&h)?;
            bail!(Denied::Unauthenticated);
        }
        let _ = self.store.touch_session(&h, s.last_seen);
        match self.store.user(&s.user_id)? {
            Some(u) if !u.disabled => Ok(Principal::User { user: Arc::new(u), session: h, expires_at: s.expires_at }),
            _ => bail!(Denied::Unauthenticated),
        }
    }

    fn token_principal(&self, token: &str) -> Result<Principal> {
        let rest = token.strip_prefix(TOKEN_PREFIX).ok_or(Denied::Unauthenticated)?;
        let (id, secret) = rest.split_once('_').ok_or(Denied::Unauthenticated)?;
        let Some((t, stored)) = self.store.token(id)? else { bail!(Denied::Unauthenticated) };
        if !self.store.verify(secret, &stored) || t.revoked_at.is_some() || t.creator_disabled || t.expires_at <= now_ms() {
            bail!(Denied::Unauthenticated);
        }
        if self.store.space(&t.space_id)?.is_none() {
            bail!(Denied::Unauthenticated);
        }
        let _ = self.store.token_used(&t.id);
        Ok(Principal::Token { id: t.id, name: t.name, space: t.space_id, role: t.role, expires_at: t.expires_at })
    }

    /// Recheck that a principal's credential is still valid (open connections).
    pub fn still_valid(&self, p: &Principal) -> Result<Principal> {
        match p {
            Principal::Local => Ok(Principal::Local),
            Principal::LocalReader => Ok(Principal::LocalReader),
            Principal::User { session, .. } => {
                let Some(s) = self.store.session(session)? else { bail!(Denied::Unauthenticated) };
                if s.expires_at <= now_ms() || self.idle_expired(&s) {
                    bail!(Denied::Unauthenticated);
                }
                match self.store.user(&s.user_id)? {
                    Some(u) if !u.disabled => Ok(Principal::User { user: Arc::new(u), session: session.clone(), expires_at: s.expires_at }),
                    _ => bail!(Denied::Unauthenticated),
                }
            }
            // The link itself is looked up again on every use (`AppState::enter`).
            Principal::Link { expires_at, .. } if *expires_at <= now_ms() => bail!(Denied::Unauthenticated),
            // It writes under the name of the person who opened it signed in: not once they are disabled.
            Principal::Link { user: Some(id), .. } if self.store.user(id)?.is_none_or(|u| u.disabled) => bail!(Denied::Unauthenticated),
            Principal::Link { .. } => Ok(p.clone()),
            Principal::Token { id, .. } => match self.store.token(id)? {
                Some((t, _)) if t.revoked_at.is_none() && !t.creator_disabled && t.expires_at > now_ms() && self.store.space(&t.space_id)?.is_some() => {
                    Ok(Principal::Token { id: t.id, name: t.name, space: t.space_id, role: t.role, expires_at: t.expires_at })
                }
                _ => bail!(Denied::Unauthenticated),
            },
        }
    }

    /// Whether a session went unused longer than the idle limit.
    fn idle_expired(&self, s: &store::Session) -> bool {
        s.last_seen.saturating_add(self.config.session_idle.as_millis() as u64) <= now_ms()
    }

    /// When an open connection of `p` must recheck its session at the latest (ms).
    pub fn recheck_by(&self, p: &Principal) -> Option<u64> {
        match p {
            Principal::User { session, expires_at, .. } => {
                let idle = self.store.session(session).ok().flatten().map(|s| s.last_seen.saturating_add(self.config.session_idle.as_millis() as u64));
                Some(idle.map_or(*expires_at, |i| i.min(*expires_at)))
            }
            other => other.expires_at(),
        }
    }

    /// Refuse `what` unless `p` proved who they are recently enough (`--step-up-minutes`).
    /// Tokens never pass; the local user does (there is no one else to ask).
    pub fn require_recent_auth(&self, p: &Principal, what: &str) -> Result<()> {
        match p {
            Principal::Local => Ok(()),
            Principal::User { session, .. } => {
                if self.config.step_up.is_zero() {
                    return Ok(());
                }
                let s = self.store.session(session)?.ok_or(Denied::Unauthenticated)?;
                if now_ms().saturating_sub(s.auth_time) > self.config.step_up.as_millis() as u64 {
                    bail!(Denied::StepUp(what.to_string()));
                }
                Ok(())
            }
            _ => Err(forbidden(what.to_string())),
        }
    }

    /// Re-authenticate the person behind session `p` with their password (step-up). The same
    /// throttle as sign-in applies.
    pub fn reauthenticate(&self, p: &Principal, password: &str) -> Result<()> {
        let Principal::User { user, session, .. } = p else { bail!(Denied::BadRequest("only a signed-in person re-authenticates".into())) };
        if user.password_hash.is_none() {
            bail!(Denied::BadRequest("you sign in with single sign-on: sign out and in again to confirm it is you".into()));
        }
        let checked = self.password_login(&user.email, password)?;
        if checked.id != user.id {
            bail!(Denied::Refused("the email or password is wrong".into()));
        }
        self.store.reauthenticated(session, "password")?;
        Ok(())
    }

    // -------------------------------------------------------- authorization

    /// A principal's role in an organization.
    pub fn org_role(&self, p: &Principal, org: &str) -> Result<Option<OrgRole>> {
        Ok(match p {
            Principal::Local => Some(OrgRole::Admin),
            Principal::LocalReader => Some(OrgRole::Member),
            Principal::User { user, .. } if user.instance_admin => Some(OrgRole::Admin),
            Principal::User { user, .. } => self.store.org_role(org, &user.id)?,
            Principal::Token { .. } | Principal::Link { .. } => None,
        })
    }

    /// A principal's effective role in a space: the highest of its direct role, its groups'
    /// roles and owner for organization admins. None: no access (not even its existence).
    pub fn space_role(&self, p: &Principal, space: &Space) -> Result<Option<SpaceRole>> {
        match p {
            Principal::Local => Ok(Some(SpaceRole::Owner)),
            Principal::LocalReader => Ok(Some(SpaceRole::Viewer)),
            Principal::Link { .. } => Ok(None),
            Principal::Token { space: s, role, .. } => Ok((s == &space.id).then_some(self.token_role(*role))),
            Principal::User { user, .. } => {
                match self.org_role(p, &space.org_id)? {
                    None => return Ok(None),
                    Some(OrgRole::Admin) => return Ok(Some(SpaceRole::Owner)),
                    Some(OrgRole::Member) => {}
                }
                let best = self
                    .store
                    .space_grants(&space.id)?
                    .into_iter()
                    .filter(|(kind, principal, _)| match kind {
                        MemberKind::User => principal == &user.id,
                        MemberKind::Group => user.groups.iter().any(|g| g == principal),
                    })
                    .map(|(_, _, r)| r)
                    .max();
                Ok(best)
            }
        }
    }

    /// The role a service token acts with: read-only, unless `--legacy-writing-tokens` lets a
    /// token made as `editor` keep that role.
    pub fn token_role(&self, stored: SpaceRole) -> SpaceRole {
        if self.config.legacy_writing_tokens {
            stored
        } else {
            stored.min(SpaceRole::Viewer)
        }
    }

    /// Whether `p` writes as unreviewed automation: a service token keeping its `editor` role
    /// under `--legacy-writing-tokens`. Its changes are labelled so in the audit log.
    pub fn unreviewed_automation(&self, p: &Principal) -> bool {
        matches!(p, Principal::Token { role, .. } if self.token_role(*role) > SpaceRole::Viewer)
    }

    /// The space, if `p` may do `cap` in it. A space it cannot see is "not found".
    pub fn require_space(&self, p: &Principal, space_id: &str, cap: Cap) -> Result<(Space, SpaceRole)> {
        let space = self.store.space(space_id)?.ok_or_else(|| not_found("space not found"))?;
        match self.space_role(p, &space)? {
            None => Err(not_found("space not found")),
            Some(r) if space.allows(r, cap) => Ok((space, r)),
            Some(_) => Err(forbidden(cap.describe())),
        }
    }

    /// Spaces a principal can see, with its role.
    pub fn visible_spaces(&self, p: &Principal) -> Result<Vec<(Space, SpaceRole)>> {
        let mut out = Vec::new();
        for s in self.store.spaces()? {
            if let Some(r) = self.space_role(p, &s)? {
                out.push((s, r));
            }
        }
        Ok(out)
    }

    /// The organization, if `p` is one of its admins.
    pub fn require_org_admin(&self, p: &Principal, org: &str) -> Result<Org> {
        let o = self.store.org(org)?.ok_or_else(|| not_found("organization not found"))?;
        match self.org_role(p, org)? {
            Some(OrgRole::Admin) => Ok(o),
            Some(OrgRole::Member) => Err(forbidden("manage this organization")),
            None => Err(not_found("organization not found")),
        }
    }

    pub fn require_instance_admin(&self, p: &Principal) -> Result<()> {
        if p.is_instance_admin() {
            Ok(())
        } else {
            Err(forbidden("use server administration"))
        }
    }

    /// Queue a record of what `p` did to a workbook (a change, an import, an export) for the
    /// audit writer, which commits in batches within [`AUDIT_DELAY`]; the change itself does not
    /// wait. A server crash can lose the records of the last fraction of a second; the
    /// workbook's own history (same transaction as each change) still names their actors.
    pub fn record(&self, p: &Principal, action: &str, space: &Space, workbook: &str, mut detail: serde_json::Value) {
        if self.unreviewed_automation(p) {
            match detail.as_object_mut() {
                Some(o) => {
                    o.insert("unreviewed_automation".into(), true.into());
                }
                None => detail = serde_json::json!({ "detail": detail, "unreviewed_automation": true }),
            }
        }
        let r = store::AuditRecord {
            actor: p.actor(),
            action: action.to_string(),
            org_id: Some(space.org_id.clone()),
            space_id: Some(space.id.clone()),
            workbook: Some(workbook.to_string()),
            at_ms: now_ms(),
            detail,
        };
        let _ = self.audit_tx.lock().unwrap().send(AuditMessage::Record(Box::new(r)));
    }

    /// Append a receipt to the ledger (logged, never hidden, if it cannot be written).
    pub fn receipt(&self, kind: &str, space: Option<&str>, workbook: Option<&str>, actor: &str, body: serde_json::Value) -> Option<crate::governance::ledger::Receipt> {
        let ledger = self.ledger.as_ref()?;
        match ledger.append(&self.store, kind, space, workbook, actor, &body) {
            Ok(r) => {
                // A sign-off gets a checkpoint at once, so its inclusion proof exists now.
                if kind == "change" {
                    if let Err(e) = crate::governance::tlog::checkpoint(&self.store, ledger, false) {
                        tracing::warn!("making a checkpoint after receipt {}: {e:#}", r.seq);
                    }
                }
                // Spans and receipt feeds learn of it (never blocks).
                crate::integrations::receipt_appended(&r);
                Some(r)
            }
            Err(e) => {
                tracing::error!("writing a {kind} receipt: {e:#}");
                None
            }
        }
    }

    /// Wait until every record queued so far is written.
    pub fn flush_audit(&self) {
        let (tx, rx) = std::sync::mpsc::channel();
        if self.audit_tx.lock().unwrap().send(AuditMessage::Flush(tx)).is_ok() {
            let _ = rx.recv_timeout(Duration::from_secs(30));
        }
    }

    /// Write what is queued and stop the writer (shutdown).
    pub fn close_audit(&self) {
        self.flush_audit();
        let (tx, _) = std::sync::mpsc::channel();
        drop(std::mem::replace(&mut *self.audit_tx.lock().unwrap(), tx));
        if let Some(t) = self.audit_thread.lock().unwrap().take() {
            let _ = t.join();
        }
    }

    /// Append what `p` did to the audit log; a failure to record is logged, never hidden from
    /// the operator, but does not undo the action that already happened.
    pub fn audit(&self, p: &Principal, action: &str, org: Option<&str>, space: Option<&str>, workbook: Option<&str>, detail: serde_json::Value) {
        let actor = p.actor();
        let a = store::Audit { actor: &actor, action, org_id: org, space_id: space, workbook, denied: false, detail };
        if let Err(e) = self.store.audit(&a) {
            tracing::error!("recording audit event {action}: {e:#}");
        }
    }

    /// [`Auth::audit`] of an action on `workbook` in `space`, recorded now.
    pub fn audit_workbook(&self, p: &Principal, action: &str, space: &Space, workbook: &str, detail: serde_json::Value) {
        self.audit(p, action, Some(&space.org_id), Some(&space.id), Some(workbook), detail);
    }
}

enum AuditMessage {
    Record(Box<store::AuditRecord>),
    Flush(std::sync::mpsc::Sender<()>),
}

/// Most records waiting before the writer commits them, and the longest wait.
const AUDIT_BATCH: usize = 1000;
const AUDIT_DELAY: Duration = Duration::from_millis(250);

/// Writes audit records in batches until the sender is dropped. A batch that cannot be
/// written is logged with its size and dropped; it never blocks the changes it records.
fn audit_writer(store: &Store, rx: std::sync::mpsc::Receiver<AuditMessage>) {
    use std::sync::mpsc::RecvTimeoutError;
    let mut batch: Vec<store::AuditRecord> = Vec::new();
    let mut waiting: Vec<std::sync::mpsc::Sender<()>> = Vec::new();
    let write = |batch: &mut Vec<store::AuditRecord>, waiting: &mut Vec<std::sync::mpsc::Sender<()>>| {
        if let Err(e) = store.audit_many(batch) {
            tracing::error!("writing {}: {e:#}", alephgrid_core::words::counted(batch.len() as u64, "audit record"));
        }
        batch.clear();
        for w in waiting.drain(..) {
            let _ = w.send(());
        }
    };
    loop {
        let msg = if batch.is_empty() {
            match rx.recv() {
                Ok(m) => Some(m),
                Err(_) => break,
            }
        } else {
            match rx.recv_timeout(AUDIT_DELAY) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        };
        match msg {
            Some(AuditMessage::Record(r)) => {
                batch.push(*r);
                if batch.len() < AUDIT_BATCH {
                    continue;
                }
            }
            Some(AuditMessage::Flush(done)) => waiting.push(done),
            None => {}
        }
        write(&mut batch, &mut waiting);
    }
    write(&mut batch, &mut waiting);
}

/// Requests that try to assert an identity through proxy headers.
pub fn identity_header(headers: &HeaderMap) -> Option<&'static str> {
    IDENTITY_HEADERS.iter().copied().find(|h| headers.contains_key(*h))
}
