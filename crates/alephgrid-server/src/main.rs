//! `alephgrid` — run the big-data spreadsheet on your laptop or your own server.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::parser::ValueSource;
use clap::{CommandFactory, FromArgMatches, Parser};

use alephgrid_server::data_folder;
use alephgrid_server::http;
use alephgrid_server::auth::oidc::OidcConfig;
use alephgrid_server::auth::{AuthConfig, AuthMode};
use alephgrid_server::state::{AppState, Config};

#[derive(Parser, Debug)]
#[command(name = "alephgrid", version, about = "Open-source spreadsheet for big data that your AI agents can work in. Runs locally or self-hosted.")]
struct Cli {
    /// Files to open (CSV, TSV, Parquet, JSON/JSONL, XLSX). XLSX files become editable sheets. They are imported into a new workbook.
    files: Vec<PathBuf>,

    /// Where workbooks are stored.
    #[arg(long, env = "ALEPHGRID_DATA_DIR", default_value_os_t = data_folder::default())]
    data_dir: PathBuf,

    /// Interface to bind. Use 0.0.0.0 to serve your team (with --auth accounts).
    #[arg(long, env = "ALEPHGRID_HOST", default_value = "127.0.0.1")]
    host: String,

    #[arg(long, env = "ALEPHGRID_PORT", default_value_t = 7878)]
    port: u16,

    /// `local`: no sign-in, for your own machine (loopback only). `accounts`: users sign in
    /// with a password or single sign-on and roles apply. On first start with accounts and
    /// no users, a one-time setup code is printed (or set ALEPHGRID_BOOTSTRAP_EMAIL and
    /// ALEPHGRID_BOOTSTRAP_PASSWORD to create the admin).
    #[arg(long, env = "ALEPHGRID_AUTH", value_enum, default_value = "local")]
    auth: alephgrid_server::auth::AuthMode,

    /// Address people use to reach this server, e.g. https://grid.example.com. Required
    /// for single sign-on; with https, session cookies are marked Secure. Requests for
    /// other host names are refused.
    #[arg(long, env = "ALEPHGRID_PUBLIC_URL")]
    public_url: Option<String>,

    /// Hours a sign-in lasts.
    #[arg(long, env = "ALEPHGRID_SESSION_HOURS", default_value_t = 12)]
    session_hours: u64,

    /// Minutes a sign-in may go unused before it ends.
    #[arg(long, env = "ALEPHGRID_SESSION_IDLE_MINUTES", default_value_t = 120)]
    session_idle_minutes: u64,

    /// Deciding on agent proposals needs a sign-in (or re-authentication) at most this many
    /// minutes old; 0 turns the check off.
    #[arg(long, env = "ALEPHGRID_STEP_UP_MINUTES", default_value_t = 60)]
    step_up_minutes: u64,

    /// OpenID Connect issuer URL for single sign-on (https).
    #[arg(long, env = "ALEPHGRID_OIDC_ISSUER", requires = "oidc_client_id")]
    oidc_issuer: Option<String>,

    #[arg(long, env = "ALEPHGRID_OIDC_CLIENT_ID")]
    oidc_client_id: Option<String>,

    /// Client secret (prefer the environment variable; omit for a public client).
    #[arg(long, env = "ALEPHGRID_OIDC_CLIENT_SECRET", hide_env_values = true)]
    oidc_client_secret: Option<String>,

    #[arg(long, env = "ALEPHGRID_OIDC_SCOPES", default_value = "openid email profile")]
    oidc_scopes: String,

    /// ID-token claim with the user's groups, for granting space roles to groups.
    #[arg(long, env = "ALEPHGRID_OIDC_GROUPS_CLAIM", default_value = "groups")]
    oidc_groups_claim: String,

    /// Text of the single sign-on button.
    #[arg(long, env = "ALEPHGRID_OIDC_LABEL", default_value = "Sign in with SSO")]
    oidc_label: String,

    /// Who may join through single sign-on: `invite` (people with an invitation) or `any`
    /// (anyone the identity provider signs in joins the default organization, with no
    /// space roles until granted).
    #[arg(long, env = "ALEPHGRID_OIDC_JOIN", value_enum, default_value = "invite")]
    oidc_join: alephgrid_server::auth::oidc::OidcJoin,

    /// Default storage limit of each space (its workbooks and trash), e.g. "500GB".
    /// Organization admins can set other limits per space.
    #[arg(long, env = "ALEPHGRID_SPACE_STORAGE", value_parser = parse_size)]
    space_storage: Option<u64>,

    /// Default most workbooks per space.
    #[arg(long, env = "ALEPHGRID_SPACE_WORKBOOKS")]
    space_workbooks: Option<u64>,

    /// Default most bulk jobs (queries, imports, exports, copies) running at once per space.
    #[arg(long, env = "ALEPHGRID_SPACE_JOBS")]
    space_jobs: Option<u64>,

    /// Default most workbooks open at once per space (compute).
    #[arg(long, env = "ALEPHGRID_SPACE_OPEN_WORKBOOKS")]
    space_open_workbooks: Option<u64>,

    /// Default compute budget per space: memory its open workbooks are guaranteed, summed
    /// (standard counts --min-workbook-memory, other profiles their memory), e.g. "8GiB".
    #[arg(long, env = "ALEPHGRID_SPACE_COMPUTE_MEMORY", value_parser = parse_size)]
    space_compute_memory: Option<u64>,

    /// Serve a network interface without sign-in. Anyone who can reach the port can read,
    /// change and delete every workbook.
    #[arg(long, env = "ALEPHGRID_UNSAFE_NO_AUTH")]
    unsafe_no_auth: bool,

    /// With --auth local, let every program on this machine change data, as before 0.5.0.
    /// Without it, changes need the local session that only the browser the server opened
    /// (or `alephgrid open`) gets; other loopback clients only read.
    #[arg(long, env = "ALEPHGRID_UNSAFE_TRUST_LOOPBACK")]
    unsafe_trust_loopback: bool,

    /// Do not open a browser at start (with --auth local, run `alephgrid open` later).
    #[arg(long, env = "ALEPHGRID_NO_BROWSER")]
    no_browser: bool,

    /// Create a demo workbook with this many synthetic flight rows.
    #[arg(long)]
    demo_rows: Option<u64>,

    /// Memory shared by all open workbooks' DuckDB instances, e.g. "8GB". Defaults to 80%
    /// of RAM (or of the container's memory limit). Bounds DuckDB's buffer managers, not
    /// the process's total memory.
    #[arg(long, alias = "memory-limit", env = "ALEPHGRID_MEMORY_BUDGET", value_parser = parse_size)]
    memory_budget: Option<u64>,

    /// DuckDB worker threads shared by all open workbooks. Defaults to all cores.
    #[arg(long, env = "ALEPHGRID_THREADS")]
    threads: Option<usize>,

    /// The time zone of TODAY() and NOW(), such as Asia/Kolkata. Defaults to the computer's own
    /// zone when the server serves only the person at it (--auth local), and to UTC otherwise.
    #[arg(long, env = "ALEPHGRID_TIME_ZONE")]
    time_zone: Option<String>,

    /// Temporary disk for DuckDB spill files and staged uploads (half each), e.g. "100GB".
    #[arg(long, env = "ALEPHGRID_TEMP_BUDGET", value_parser = parse_size, default_value = "64GiB")]
    temp_budget: u64,

    /// Disk kept back so the server can still record state and restart when the disk fills;
    /// given back the moment a write runs out of space, and recreated once there is room.
    /// "0" turns it off.
    #[arg(long, env = "ALEPHGRID_DISK_RESERVE", value_parser = parse_size, default_value = "32MiB")]
    disk_reserve: u64,

    /// Smallest memory share one open workbook may get; below it, idle workbooks are closed
    /// or new ones refused.
    #[arg(long, env = "ALEPHGRID_MIN_WORKBOOK_MEMORY", value_parser = parse_size, default_value = "256MiB")]
    min_workbook_memory: u64,

    /// Seconds without meaningful activity (requests, running work) before a workbook's
    /// compute is closed; open connections do not count. Its data stays.
    #[arg(long, env = "ALEPHGRID_IDLE_TIMEOUT", default_value_t = 600)]
    idle_timeout: u64,

    /// A compute profile besides "standard", as ID=MEMORY:THREADS[:dedicated], e.g.
    /// "large=4GiB:4". Repeatable. Organization admins grant profiles to spaces.
    #[arg(long = "profile", value_parser = alephgrid_server::runtime::ComputeProfile::parse)]
    profiles: Vec<alephgrid_server::runtime::ComputeProfile>,

    /// A Python runtime directory made with `alephgrid python-runtime create`. Without one,
    /// Python functions cannot run (their cached results still show).
    #[arg(long, env = "ALEPHGRID_PYTHON_RUNTIME")]
    python_runtime: Option<PathBuf>,

    /// How Python workers are isolated: "auto" (the host's sandbox: sandbox-exec on macOS,
    /// bwrap on Linux; Python is refused without one) or "none" (no sandbox; only with
    /// --auth local, for one trusted person).
    #[arg(long, env = "ALEPHGRID_PYTHON_ISOLATION", default_value = "auto")]
    python_isolation: String,

    /// Seconds one Python worker may run (wall and CPU time).
    #[arg(long, env = "ALEPHGRID_PYTHON_TIMEOUT", default_value_t = 30)]
    python_timeout: u64,

    /// Memory one Python worker may use, e.g. "512MiB".
    #[arg(long, env = "ALEPHGRID_PYTHON_MEMORY", value_parser = parse_size, default_value = "512MiB")]
    python_memory: u64,

    /// Bytes of results one Python worker may write.
    #[arg(long, env = "ALEPHGRID_PYTHON_OUTPUT", value_parser = parse_size, default_value = "16MiB")]
    python_output: u64,

    /// Python workers running at once on the server.
    #[arg(long, env = "ALEPHGRID_PYTHON_WORKERS", default_value_t = 2)]
    python_workers: u64,

    /// Seconds a workbook start waits in line when the server is at capacity.
    #[arg(long, env = "ALEPHGRID_START_QUEUE_TIMEOUT", default_value_t = 60)]
    start_queue_timeout: u64,

    /// When the server is full, close a workbook that is open but was not used for this many
    /// seconds to make room for another. Its pages say that it is paused.
    #[arg(long, env = "ALEPHGRID_MAKE_ROOM_AFTER", default_value_t = 30)]
    make_room_after: u64,

    /// Seconds before an unused sorted or filtered view's materialization is dropped.
    #[arg(long, env = "ALEPHGRID_VIEW_TTL", default_value_t = 900)]
    view_ttl: u64,

    /// Largest a workbook's database may grow (e.g. 50GiB); operations that add data are
    /// refused past it, deleting stays possible. Default: no limit.
    #[arg(long, env = "ALEPHGRID_MAX_WORKBOOK_SIZE", value_parser = parse_size)]
    max_workbook_size: Option<u64>,

    /// Largest file upload, e.g. "100GB".
    #[arg(long, env = "ALEPHGRID_MAX_UPLOAD", value_parser = parse_size, default_value = "100GiB")]
    max_upload: u64,

    /// Largest WebSocket message a client may send (edits, pastes).
    #[arg(long, env = "ALEPHGRID_MAX_MESSAGE", value_parser = parse_size, default_value = "16MiB")]
    max_message: u64,

    /// Seconds an interactive request (fetch, edit) may take, waiting included.
    #[arg(long, env = "ALEPHGRID_REQUEST_TIMEOUT", default_value_t = 30)]
    request_timeout: u64,

    /// Seconds a bulk job (import, query, sort, copy, export) may take.
    #[arg(long, env = "ALEPHGRID_JOB_TIMEOUT", default_value_t = 3600)]
    job_timeout: u64,

    /// Seconds running work may take to finish on shutdown before it is interrupted.
    #[arg(long, env = "ALEPHGRID_SHUTDOWN_GRACE", default_value_t = 30)]
    shutdown_grace: u64,

    /// Refuse every operation that runs user-written SQL: the SQL console, saved queries,
    /// tables from queries, SQL formula columns and SQL functions. Spreadsheet formulas,
    /// no-code analysis and Python functions stay available.
    #[arg(long, env = "ALEPHGRID_DISABLE_SQL")]
    disable_sql: bool,

    /// Turn the built-in assistant off. It runs on the key a person enters for a model provider
    /// and sends nothing without one; with this flag no key can be entered and no request is
    /// ever made to a provider. Agents that connect over MCP are not affected.
    #[arg(long, env = "ALEPHGRID_NO_ASSISTANT")]
    no_assistant: bool,

    /// Groups of screens to show beyond the spreadsheet, comma separated: review, governance,
    /// warehouses, teams, or all. This only shows or hides; what each person may do is checked
    /// on every request either way.
    #[arg(long, env = "ALEPHGRID_FEATURES", value_delimiter = ',')]
    features: Vec<String>,

    /// Let service tokens made as `editor` before this release keep changing data, for one
    /// release. Without it every service token only reads, because only people change data
    /// and decide on what agents propose. Each change such a token makes is recorded in the
    /// audit log as unreviewed automation.
    #[arg(long, env = "ALEPHGRID_LEGACY_WRITING_TOKENS")]
    legacy_writing_tokens: bool,

    /// Accept static agent connection tokens (`agc_…`) at /mcp from other machines. Without
    /// it they work only from this machine (a loopback peer with no forwarding header);
    /// remote MCP clients sign in through this server's OAuth flow instead.
    #[arg(long, env = "ALEPHGRID_ALLOW_STATIC_AGENT_TOKENS_REMOTE")]
    allow_static_agent_tokens_remote: bool,

    /// Cluster mode: this node's address as its peers reach it (https://node-a:7878).
    #[arg(long, env = "ALEPHGRID_CLUSTER_NODE", value_name = "URL")]
    cluster_node: Option<String>,

    /// Cluster mode: the other nodes' addresses, comma separated.
    #[arg(long, env = "ALEPHGRID_CLUSTER_PEERS", value_name = "URLS", value_delimiter = ',')]
    cluster_peers: Vec<String>,

    /// Cluster mode: a file with the peers' ticket keys (their
    /// /.well-known/alephgrid/keys.json documents merged into {"keys": [...]}).
    #[arg(long, env = "ALEPHGRID_CLUSTER_TRUST", value_name = "FILE")]
    cluster_trust: Option<PathBuf>,

    /// Let lake connections name hosts on private networks or this machine (an internal
    /// MinIO or catalog). Off by default: a space manager could otherwise point the reader at
    /// internal services or the cloud metadata address.
    #[arg(long, env = "ALEPHGRID_ALLOW_PRIVATE_LAKE_ENDPOINTS")]
    allow_private_lake_endpoints: bool,

    /// Let administrators of a server with accounts add lake connections that use what the
    /// server itself can reach: its own AWS identity (credential_chain, S3 Tables, Glue) and
    /// Lance datasets on its disk. Off by default: everything its role can read would be open
    /// to the space the connection is in.
    #[arg(long, env = "ALEPHGRID_ALLOW_LAKE_SERVER_IDENTITY")]
    allow_lake_server_identity: bool,

    /// An ADBC driver this server may load, as NAME=PROTOCOL:PATH: a name people see, how the
    /// driver is addressed (postgresql or flight_sql) and the absolute path of its library.
    /// Repeat the flag, or separate entries with commas. A driver is native code that runs as
    /// this server's user, so name only libraries you trust. None by default.
    #[arg(long = "adbc-driver", env = "ALEPHGRID_ADBC_DRIVERS", value_name = "NAME=PROTOCOL:PATH", value_delimiter = ',')]
    adbc_drivers: Vec<String>,

    /// The server's Google OAuth client, for connecting Google accounts to Google Sheets
    /// connections (a web client whose redirect URI is <public URL>/api/lake/oauth/callback).
    #[arg(long, env = "ALEPHGRID_GOOGLE_OAUTH_CLIENT_ID")]
    google_oauth_client_id: Option<String>,
    #[arg(long, env = "ALEPHGRID_GOOGLE_OAUTH_CLIENT_SECRET", hide_env_values = true)]
    google_oauth_client_secret: Option<String>,

    /// The server's Microsoft (Entra) app, for connecting Microsoft accounts to Excel online
    /// connections (redirect URI <public URL>/api/lake/oauth/callback).
    #[arg(long, env = "ALEPHGRID_MICROSOFT_OAUTH_CLIENT_ID")]
    microsoft_oauth_client_id: Option<String>,
    #[arg(long, env = "ALEPHGRID_MICROSOFT_OAUTH_CLIENT_SECRET", hide_env_values = true)]
    microsoft_oauth_client_secret: Option<String>,
    /// The tenant people sign in to: `organizations` (the default), a tenant id or a domain.
    #[arg(long, env = "ALEPHGRID_MICROSOFT_OAUTH_TENANT", default_value = "organizations")]
    microsoft_oauth_tenant: String,

    /// Let space owners point integrations (approval channels, receipt feeds, identity
    /// providers' keys) at hosts on private networks or this machine, and allow plain http.
    /// Off by default, for the same reason as lake endpoints.
    #[arg(long, env = "ALEPHGRID_ALLOW_PRIVATE_INTEGRATION_ENDPOINTS")]
    allow_private_integration_endpoints: bool,

    /// The header a TLS-terminating proxy puts a verified client certificate in (RFC 9440
    /// Client-Cert), for gateway hooks that authenticate with mutual TLS. Set it only when
    /// every request reaches the server through that proxy and the proxy replaces the header.
    #[arg(long, env = "ALEPHGRID_HOOK_CLIENT_CERT_HEADER", value_name = "NAME")]
    hook_client_cert_header: Option<String>,

    /// Send OpenTelemetry spans of agent reads, proposals and decisions to this OTLP/HTTP
    /// collector (https://collector:4318; spans go to <URL>/v1/traces as JSON). Off by default.
    #[arg(long, env = "ALEPHGRID_OTLP_ENDPOINT", value_name = "URL")]
    otlp_endpoint: Option<String>,

    /// A header for the collector, NAME=VALUE (repeatable), such as an API key.
    #[arg(long = "otlp-header", env = "ALEPHGRID_OTLP_HEADERS", value_name = "NAME=VALUE", value_delimiter = ',', hide_env_values = true)]
    otlp_headers: Vec<String>,

    /// The service.name of the spans.
    #[arg(long, env = "ALEPHGRID_OTLP_SERVICE_NAME", default_value = "alephgrid")]
    otlp_service_name: String,

    /// A mail relay for approval notices (spaces choose whether to email the people who
    /// decide; push approval emails the person asked). TLS is required off this machine.
    #[arg(long, env = "ALEPHGRID_SMTP_HOST", value_name = "HOST")]
    smtp_host: Option<String>,

    #[arg(long, env = "ALEPHGRID_SMTP_PORT", default_value_t = 587)]
    smtp_port: u16,

    /// starttls (port 587), tls (port 465), or none (a relay on this machine only).
    #[arg(long, env = "ALEPHGRID_SMTP_TLS", default_value = "starttls")]
    smtp_tls: String,

    #[arg(long, env = "ALEPHGRID_SMTP_USER")]
    smtp_user: Option<String>,

    /// The relay password (prefer the environment variable to the flag).
    #[arg(long, env = "ALEPHGRID_SMTP_PASSWORD", hide_env_values = true)]
    smtp_password: Option<String>,

    /// The sender address of notices.
    #[arg(long, env = "ALEPHGRID_SMTP_FROM", value_name = "ADDRESS")]
    smtp_from: Option<String>,

    /// A PostgreSQL database every node of a cluster shares for users, sessions, spaces,
    /// grants, receipts and workbook placement (postgres://user:pass@host/db, or a libpq
    /// string). Needs the postgres extension (`alephgrid extensions install`) and the same
    /// master key on every node. Default: .control/control.duckdb on this node.
    #[arg(long, env = "ALEPHGRID_CONTROL_DB", value_name = "URL", hide_env_values = true)]
    control_db: Option<String>,

    /// Post an event (ids, counts and the review link; never rows) here when an agent
    /// proposes a change or a person decides on one. Each carries a signed ticket.
    #[arg(long, env = "ALEPHGRID_NOTIFY_WEBHOOK", value_name = "URL")]
    notify_webhook: Option<String>,

    /// Post the receipt chain's signed head here every --anchor-minutes, so history before
    /// it cannot be rewritten unnoticed.
    #[arg(long, env = "ALEPHGRID_ANCHOR_URL", value_name = "URL")]
    anchor_url: Option<String>,

    #[arg(long, env = "ALEPHGRID_ANCHOR_MINUTES", default_value_t = 10)]
    anchor_minutes: u64,

    /// The receipt log's name in its checkpoints (C2SP origin), e.g. grid.example.com/receipts.
    /// Default: from --public-url at first start, then kept. Witnesses know the log by it.
    #[arg(long, env = "ALEPHGRID_LOG_ORIGIN", value_name = "NAME")]
    log_origin: Option<String>,

    /// Make a checkpoint of the receipt log this often while receipts arrive (one is also made
    /// at every sign-off); 0: only at sign-off.
    #[arg(long, env = "ALEPHGRID_CHECKPOINT_SECONDS", default_value_t = 60)]
    checkpoint_seconds: u64,

    /// Seal a checkpoint this often: it also gets ML-DSA-65 and SLH-DSA signatures and goes to
    /// the public anchors.
    #[arg(long, env = "ALEPHGRID_SEAL_MINUTES", default_value_t = 60)]
    seal_minutes: u64,

    /// A witness that checks and cosigns checkpoints (C2SP tlog-witness), as
    /// "<verifier key> <url>"; repeat for more (`alephgrid witness init` prints the key).
    #[arg(long = "witness", env = "ALEPHGRID_WITNESSES", value_delimiter = ';', value_name = "KEY URL")]
    witnesses: Vec<String>,

    /// Cosignatures a checkpoint needs before it is published at /log/checkpoint and counts as
    /// witnessed. Default: 1 when a witness is set, else 0.
    #[arg(long, env = "ALEPHGRID_WITNESS_QUORUM", value_name = "N")]
    witness_quorum: Option<usize>,

    /// Time-stamp each sealed checkpoint's hash at this RFC 3161 time-stamping authority (only
    /// the hash is sent). Off by default.
    #[arg(long, env = "ALEPHGRID_TSA_URL", value_name = "URL")]
    tsa_url: Option<String>,

    /// Submit each sealed checkpoint's hash to this OpenTimestamps calendar (it is anchored in
    /// Bitcoin within hours; only the hash is sent); repeat for more. Off by default.
    #[arg(long = "ots-calendar", env = "ALEPHGRID_OTS_CALENDARS", value_delimiter = ';', value_name = "URL")]
    ots_calendars: Vec<String>,

    /// Check the receipt chain, the log, every signature and the anchors this often, and alert
    /// through --notify-webhook when something is wrong ("1h", "6h"; "off" to stop).
    #[arg(long, env = "ALEPHGRID_VERIFY_EVERY", default_value = "1h", value_name = "INTERVAL")]
    verify_every: String,

    /// Rows an agent connection's reads may return per day (UTC), unless a space owner set the
    /// connection's own budget. 0: no limit. Past it, reads are refused until the day ends.
    #[arg(long, env = "ALEPHGRID_AGENT_READ_ROWS_PER_DAY", default_value_t = alephgrid_server::state::DEFAULT_AGENT_READ_ROWS)]
    agent_read_rows_per_day: u64,

    /// Bytes an agent connection's reads may return per day (UTC), unless a space owner set the
    /// connection's own budget. 0: no limit.
    #[arg(long, env = "ALEPHGRID_AGENT_READ_BYTES_PER_DAY", default_value_t = alephgrid_server::state::DEFAULT_AGENT_READ_BYTES)]
    agent_read_bytes_per_day: u64,

    /// File holding the 32-byte master key that every stored secret (sessions, tokens, agent
    /// connections, invitations) is hashed under. Default: `.control/keys/master.key` in the
    /// data directory, made at first start. Back it up apart from the data. The key can
    /// instead be given as 64 hex characters in ALEPHGRID_MASTER_KEY.
    #[arg(long, env = "ALEPHGRID_MASTER_KEY_FILE", value_name = "FILE")]
    master_key_file: Option<std::path::PathBuf>,

    /// Keep the master key in the OS keychain (macOS keychain, or the Secret Service through
    /// secret-tool on Linux; not on Windows yet) under SERVICE[/ACCOUNT]; made at first start.
    #[arg(long, env = "ALEPHGRID_MASTER_KEY_KEYCHAIN", value_name = "SERVICE[/ACCOUNT]")]
    master_key_keychain: Option<String>,

    /// Run this command (sh -c; cmd /C on Windows) at start; its first line is the master key in 64 hex
    /// characters (Vault, 1Password, a hardware token).
    #[arg(long, env = "ALEPHGRID_MASTER_KEY_COMMAND", value_name = "CMD")]
    master_key_command: Option<String>,

    /// Wrap the master key with this AWS KMS key (id, ARN or alias); only the wrapped key is
    /// kept, in .control/keys/master.key.kms. Credentials come from the environment.
    #[arg(long, env = "ALEPHGRID_MASTER_KEY_KMS", value_name = "KEY")]
    master_key_kms: Option<String>,

    /// The region of --master-key-kms when the key is not an ARN (default AWS_REGION).
    #[arg(long, env = "ALEPHGRID_MASTER_KEY_KMS_REGION", value_name = "REGION")]
    master_key_kms_region: Option<String>,

    /// Most rows copied from a table or query into a sheet.
    #[arg(long, env = "ALEPHGRID_SHEET_COPY_ROWS", default_value_t = alephgrid_server::ws::SHEET_COPY_ROWS)]
    sheet_copy_rows: usize,

    /// Back up every workbook in --data-dir into this new directory, then exit. Refuses
    /// while a server uses the data directory (use POST /api/admin/backups then).
    #[arg(long, value_name = "DIR")]
    backup_to: Option<PathBuf>,

    /// Where online backups go: scheduled ones (--backup-every) and those made from
    /// Administration. Default: `.backups` in the data directory. Put it on another disk.
    #[arg(long, env = "ALEPHGRID_BACKUP_DIR", value_name = "DIR")]
    backup_dir: Option<PathBuf>,

    /// Make an online backup this often while the server runs, e.g. "6h", "30m", "1d"
    /// (at least a minute). Default: only when asked.
    #[arg(long, env = "ALEPHGRID_BACKUP_EVERY", value_name = "INTERVAL", value_parser = alephgrid_server::backup::parse_every)]
    backup_every: Option<Duration>,

    /// Online backups kept; older ones are removed after each new one.
    #[arg(long, env = "ALEPHGRID_BACKUP_KEEP", value_name = "COUNT", default_value_t = 5)]
    backup_keep: usize,

    /// Copy every online backup to this S3-compatible endpoint, e.g.
    /// https://s3.eu-west-1.amazonaws.com. Keys come from ALEPHGRID_BACKUP_S3_ACCESS_KEY_ID and
    /// ALEPHGRID_BACKUP_S3_SECRET_ACCESS_KEY.
    #[arg(long, env = "ALEPHGRID_BACKUP_S3_ENDPOINT", value_name = "URL", requires = "backup_s3_bucket")]
    backup_s3_endpoint: Option<String>,

    /// The bucket backups are copied to (with --backup-s3-endpoint).
    #[arg(long, env = "ALEPHGRID_BACKUP_S3_BUCKET", value_name = "BUCKET")]
    backup_s3_bucket: Option<String>,

    /// A key prefix in the bucket (default: none).
    #[arg(long, env = "ALEPHGRID_BACKUP_S3_PREFIX", value_name = "PREFIX", default_value = "")]
    backup_s3_prefix: String,

    /// The bucket's region (for signing; "auto" for stores that ignore it).
    #[arg(long, env = "ALEPHGRID_BACKUP_S3_REGION", value_name = "REGION", default_value = "us-east-1")]
    backup_s3_region: String,

    /// Address objects as bucket.host/key instead of host/bucket/key.
    #[arg(long, env = "ALEPHGRID_BACKUP_S3_VIRTUAL_HOSTED")]
    backup_s3_virtual_hosted: bool,

    /// Restore the backup in this directory into --data-dir (which must be empty), then exit.
    #[arg(long, value_name = "DIR", conflicts_with = "backup_to")]
    restore_from: Option<PathBuf>,

    /// With --backup-to: also store the master key and the receipt key in the backup,
    /// encrypted under a passphrase (ALEPHGRID_BACKUP_PASSPHRASE or --keys-passphrase-file).
    /// With --restore-from, a backup holding keys is restored with them when the passphrase
    /// is given.
    #[arg(long)]
    include_keys: bool,

    /// File whose first line is the passphrase for --include-keys.
    #[arg(long, value_name = "FILE")]
    keys_passphrase_file: Option<PathBuf>,

    /// Set a new password for the user with this email in --data-dir, end their sessions,
    /// then exit. For a lost instance admin password; the server must be stopped. The new
    /// password is read from ALEPHGRID_NEW_PASSWORD, else from the first line of standard input.
    #[arg(long, value_name = "EMAIL", conflicts_with_all = ["backup_to", "restore_from"])]
    reset_password: Option<String>,

    /// Serve the web UI from this directory instead of the embedded build.
    #[arg(long, env = "ALEPHGRID_WEB_DIR")]
    web_dir: Option<PathBuf>,

    /// Log format: `text` for people, `json` for log collectors (one object per line, with
    /// the request id, workbook and job of each line where known). Set levels with RUST_LOG.
    #[arg(long, env = "ALEPHGRID_LOG_FORMAT", value_enum, default_value = "text")]
    log_format: LogFormat,

    /// A bearer token (at least 16 characters) a Prometheus scraper sends to read
    /// GET /metrics. Instance admins can always read it; without a token nobody else can.
    #[arg(long, env = "ALEPHGRID_METRICS_TOKEN", hide_env_values = true)]
    metrics_token: Option<String>,
}

/// Which day `TODAY()` says: the operator's zone; else the computer's, when the person is at it; else
/// UTC. A computer whose zone is not known to the engine keeps UTC.
fn set_time_zone(asked: Option<&str>, person_here: bool) -> anyhow::Result<()> {
    use alephgrid_core::clock;
    if let Some(zone) = asked {
        return clock::set_zone(zone.trim()).map_err(|e| anyhow::anyhow!("--time-zone: {e}"));
    }
    match iana_time_zone::get_timezone().ok().filter(|z| clock::is_zone(z)) {
        Some(zone) if person_here => clock::set_zone(&zone),
        _ => Ok(()),
    }
}

/// What the server flags say about integrations (docs/INTEGRATIONS.md).
fn integration_settings(cli: &Cli) -> Result<alephgrid_server::integrations::Settings> {
    let header = match cli.hook_client_cert_header.as_deref().map(str::trim) {
        Some(h) if h.is_empty() || !h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') => anyhow::bail!("--hook-client-cert-header takes a header name"),
        Some(h) => Some(h.to_ascii_lowercase()),
        None => None,
    };
    alephgrid_server::integrations::net::ALLOW_PRIVATE.store(cli.allow_private_integration_endpoints, std::sync::atomic::Ordering::Relaxed);
    let otlp = match &cli.otlp_endpoint {
        Some(e) => {
            alephgrid_server::integrations::net::check_operator_url("--otlp-endpoint", e)?;
            let mut headers = Vec::new();
            for h in &cli.otlp_headers {
                let (k, v) = h.split_once('=').ok_or_else(|| anyhow::anyhow!("--otlp-header takes NAME=VALUE"))?;
                headers.push((k.trim().to_string(), v.trim().to_string()));
            }
            Some(alephgrid_server::integrations::otel::OtlpConfig { endpoint: alephgrid_server::integrations::otel::OtlpConfig::traces_url(e), headers, service: cli.otlp_service_name.clone() })
        }
        None => None,
    };
    let smtp = match &cli.smtp_host {
        Some(host) => {
            let cfg = alephgrid_server::integrations::smtp::SmtpConfig {
                host: host.trim().to_string(),
                port: cli.smtp_port,
                tls: alephgrid_server::integrations::smtp::SmtpTls::parse(&cli.smtp_tls).ok_or_else(|| anyhow::anyhow!("--smtp-tls is starttls, tls or none"))?,
                user: cli.smtp_user.clone(),
                password: cli.smtp_password.clone(),
                from: cli.smtp_from.clone().ok_or_else(|| anyhow::anyhow!("--smtp-host needs --smtp-from"))?,
            };
            cfg.check()?;
            Some(cfg)
        }
        None => None,
    };
    Ok(alephgrid_server::integrations::Settings { allow_private_endpoints: cli.allow_private_integration_endpoints, client_cert_header: header, otlp, smtp })
}

/// `alephgrid diagnose [server flags] [--out FILE]`.
#[derive(Parser, Debug)]
#[command(
    name = "alephgrid diagnose",
    about = "Write a support-diagnostics bundle (JSON) from the data directory: version, platform, configuration with secrets redacted, storage formats, sizes and counts. Give it the flags and environment the server runs with. No names, contents or secrets."
)]
struct DiagnoseCli {
    #[command(flatten)]
    server: Cli,
    /// Write the bundle here instead of standard output.
    #[arg(long, value_name = "FILE")]
    out: Option<PathBuf>,
}

/// `alephgrid assurance report --data-dir DIR --space ID --from DAY --to DAY --out FILE`.
#[derive(Parser, Debug)]
#[command(
    name = "alephgrid assurance report --data-dir",
    about = "Make the Agent Change Assurance Report of a space from a stopped server's data directory, signed with its evidence key. Give it the flags and environment the server runs with (witnesses, anchors, public URL, master key). While a server uses the directory, it refuses: ask that server with --url instead."
)]
struct AssuranceOfflineCli {
    #[command(flatten)]
    server: Cli,
    /// The space's id.
    #[arg(long, value_name = "ID")]
    space: String,
    /// The first day of the period, YYYY-MM-DD (UTC).
    #[arg(long, value_name = "DAY")]
    from: String,
    /// The last day of the period, YYYY-MM-DD (UTC), included.
    #[arg(long, value_name = "DAY")]
    to: String,
    /// Write the report here.
    #[arg(long, value_name = "FILE")]
    out: PathBuf,
    /// The public address for verify links. Default: --public-url, else
    /// http://127.0.0.1:<port>.
    #[arg(long, value_name = "URL")]
    origin: Option<String>,
}

async fn assurance_offline_command(args: &[String]) -> Result<()> {
    if args.iter().any(|a| a == "--url" || a.starts_with("--url=")) {
        anyhow::bail!("--data-dir reads a stopped server's data directory and --url asks a running server: give one of them");
    }
    let cli = AssuranceOfflineCli::parse_from(std::iter::once("alephgrid assurance report".to_string()).chain(args.iter().cloned()));
    if let Some(extra) = cli.server.files.first() {
        anyhow::bail!("unexpected argument {}", extra.display());
    }
    let config = build_config(&cli.server)?;
    let offline = alephgrid_server::governance::assurance::Offline { space: cli.space, from: cli.from, to: cli.to, out: cli.out, origin: cli.origin, port: cli.server.port };
    alephgrid_server::governance::assurance::offline_command(config, offline).await
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
enum LogFormat {
    Text,
    Json,
}

/// One person at this computer, and nobody reaches the server from elsewhere.
fn person_here(cli: &Cli) -> bool {
    cli.auth == AuthMode::Local && on_loopback(cli) && cli.public_url.is_none() && cli.cluster_node.is_none()
}

fn on_loopback(cli: &Cli) -> bool {
    matches!(cli.host.as_str(), "127.0.0.1" | "localhost" | "::1")
}

/// Logs go to standard output (alephgrid_server::diagnostics::init_logging).
fn init_logging(format: LogFormat) {
    alephgrid_server::diagnostics::init_logging(format == LogFormat::Json, false);
}

#[tokio::main]
async fn main() -> Result<()> {
    // Outbound TLS: aws-lc-rs, hybrid post-quantum key exchange first (tls.rs).
    alephgrid_server::tls::install();
    match std::env::args().nth(1).as_deref() {
        Some("mcp") => return mcp_command().await,
        // Logs go to stderr: stdout carries MCP.
        Some("wrap") => return alephgrid_server::wrap::command(std::env::args().skip(2).collect()).await,
        Some("health") => return health_command().await,
        Some("diagnose") => return diagnose_command(),
        Some("open") => return open_command(),
        Some("reader") => return alephgrid_server::governance::lake::reader_main(),
        Some("arrow-reader") => return alephgrid_server::governance::adbc::reader_main(),
        Some("extensions") => {
            let dir = std::env::args().skip(2).collect::<Vec<_>>().windows(2).find(|w| w[0] == "--dir").map(|w| PathBuf::from(&w[1])).unwrap_or_else(|| data_folder::default().join("extensions"));
            return alephgrid_server::governance::lake::install_extensions(&dir);
        }
        Some("receipts") => {
            init_logging(LogFormat::Text);
            return alephgrid_server::governance::ledger::command(std::env::args().skip(2).collect());
        }
        Some("backup") => {
            init_logging(LogFormat::Text);
            return alephgrid_server::backup::command(std::env::args().skip(2).collect());
        }
        Some("evidence") => {
            init_logging(LogFormat::Text);
            return alephgrid_server::governance::evidence::command(std::env::args().skip(2).collect());
        }
        Some("assurance") => {
            init_logging(LogFormat::Text);
            let args: Vec<String> = std::env::args().skip(2).collect();
            // `report --data-dir DIR`: from a stopped server's data directory, with the
            // configuration the server's flags and environment give; else from a running one.
            if args.first().map(String::as_str) == Some("report") && args.iter().any(|a| a == "--data-dir" || a.starts_with("--data-dir=")) {
                return assurance_offline_command(&args[1..]).await;
            }
            return alephgrid_server::governance::assurance::command(args).await;
        }
        Some("witness") => {
            init_logging(LogFormat::Text);
            return alephgrid_server::governance::witness::command(std::env::args().skip(2).collect()).await;
        }
        Some("python-runtime") => {
            init_logging(LogFormat::Text);
            return python_runtime_command();
        }
        Some(c) if alephgrid_server::client::SUBCOMMANDS.contains(&c) => return alephgrid_server::client::run(std::env::args().skip(1).collect()).await,
        Some("keys") => {
            init_logging(LogFormat::Text);
            return keys_command();
        }
        _ => {}
    }
    let matches = Cli::command().get_matches();
    let folder_named = matches.value_source("data_dir") != Some(ValueSource::DefaultValue);
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    alephgrid_server::diagnostics::init_logging(cli.log_format == LogFormat::Json, person_here(&cli));
    let master_key = master_key_source(&cli)?;

    if let Some(dest) = &cli.backup_to {
        let m = alephgrid_server::backup::backup_offline_keyed(&cli.data_dir, dest, &master_key)?;
        if cli.include_keys {
            let pass = backup_passphrase(&cli)?.context("--include-keys needs a passphrase: set ALEPHGRID_BACKUP_PASSPHRASE or pass --keys-passphrase-file")?;
            alephgrid_server::backup::write_keys(dest, &cli.data_dir.join(".control"), &master_key, &pass)?;
            println!("the backup holds the master and receipt keys, encrypted under your passphrase");
        }
        println!("backed up {} to {}", alephgrid_core::words::counted(m.workbooks.len() as u64, "workbook"), dest.display());
        return Ok(());
    }
    if let Some(src) = &cli.restore_from {
        let pass = backup_passphrase(&cli)?;
        let with_keys = pass.is_some() && src.join(alephgrid_server::backup::KEYS_FILE).exists();
        let m = alephgrid_server::backup::restore_with_keys(src, &cli.data_dir, &master_key, pass.as_deref().map(|p| p.as_str()))?;
        println!("restored {} into {}", alephgrid_core::words::counted(m.workbooks.len() as u64, "workbook"), cli.data_dir.display());
        if with_keys {
            println!("restored the master and receipt keys from the backup: sessions, tokens and agent connections keep working");
        } else if matches!(master_key, alephgrid_auth::KeySource::Default) {
            println!(
                "backups hold no master key: to keep sign-in sessions, service tokens, agent connections and invitations, copy master.key from the old data directory's .control/keys/ into {} before starting (otherwise people sign in again and tokens are made again)",
                cli.data_dir.join(".control").join("keys").display()
            );
        }
        return Ok(());
    }

    if let Some(email) = &cli.reset_password {
        let password = match std::env::var("ALEPHGRID_NEW_PASSWORD") {
            Ok(p) if !p.is_empty() => p,
            _ => {
                let mut line = String::new();
                std::io::stdin().read_line(&mut line).context("reading the new password from standard input")?;
                line.trim_end_matches(['\r', '\n']).to_string()
            }
        };
        let user = alephgrid_server::auth::reset_password_offline(&cli.data_dir, &master_key, email, &password)?;
        println!("set a new password for {} and ended their sessions", user.email);
        if user.disabled {
            println!("note: this account is disabled; another instance admin can enable it");
        }
        return Ok(());
    }

    let config = build_config(&cli)?;
    let public_url = config.auth.public_url.clone();
    let state = AppState::new(config)?;
    let janitor = alephgrid_server::state::start_janitor(&state);
    let _cluster = alephgrid_server::cluster::start(&state)?;
    let _anchor = alephgrid_server::governance::plane::start_anchoring(&state, Duration::from_secs(cli.anchor_minutes.max(1) * 60));
    let _integrations = alephgrid_server::integrations::start(&state);
    // Checkpoints of the receipt log, witnesses and public anchors.
    let _log = alephgrid_server::governance::tlog::start(&state);
    // Scheduled self-verification of the receipts, the log, signatures and anchors.
    let _selfcheck = alephgrid_server::governance::selfcheck::start(&state);
    let backups = alephgrid_server::backup::start_schedule(&state);
    // Scheduled refreshes of linked tables (track E), and catching up after a write-back.
    let _sources = alephgrid_server::governance::refreshes::start(&state);
    // Settling applies whose control side a crash or a lost request left open, at start and
    // every 30 seconds (governance/intents.rs).
    let _intents = alephgrid_server::governance::intents::start(&state);
    let default_space = state.auth.store.setting("default_space")?.context("the default space is missing")?;

    let mut open_path = String::new();
    if !cli.files.is_empty() {
        let first = cli.files[0].file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let h = state.create(&first, &default_space)?;
        let workbook = h.meta.lock().unwrap().id.clone();
        for file in &cli.files {
            let path = file.canonicalize().with_context(|| format!("cannot open {}", file.display()))?;
            let name = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            let started = std::time::Instant::now();
            // The engine reads files only in the workbook's own upload directory (external
            // access is off), so the server stages the file there first, as for an upload.
            let (staged, scratch) = state.stage_local_file(&workbook, &path).with_context(|| format!("cannot open {}", file.display()))?;
            let imported = h.with_engine(|wb| wb.reading_as(&name, |wb| wb.import_any(&staged, None)));
            let _ = std::fs::remove_dir_all(&scratch);
            let imported = imported.with_context(|| format!("importing {}", file.display()))?;
            tracing::info!("imported {} in {:.1?}: {}", file.display(), started.elapsed(), serde_json::to_string(&imported)?);
        }
        h.refresh_summary()?;
        open_path = format!("w/{}", h.meta.lock().unwrap().id);
    }
    if let Some(rows) = cli.demo_rows {
        let h = state.create("US flights", &default_space)?;
        let started = std::time::Instant::now();
        let info = h.with_engine(|wb| wb.create_demo_table(rows))?;
        tracing::info!("generated {} demo rows in {:.1?}", info.row_count, started.elapsed());
        h.refresh_summary()?;
        open_path = format!("w/{}", h.meta.lock().unwrap().id);
    }

    #[cfg(feature = "realms")]
    let _realms = alephgrid_server::realms::start(&state, cli.web_dir.clone())?;
    let app = http::router(state.clone(), cli.web_dir.clone());
    let addr: SocketAddr = format!("{}:{}", cli.host, cli.port).parse().context("invalid host/port")?;
    let listener = tokio::net::TcpListener::bind(addr).await.with_context(|| format!("binding {addr}"))?;
    let bound_port = listener.local_addr()?.port();
    let shown_host = if cli.host == "0.0.0.0" { "localhost" } else { cli.host.as_str() };
    let base = public_url.clone().unwrap_or_else(|| format!("http://{shown_host}:{bound_port}"));
    let note = data_folder::note(&cli.data_dir, folder_named).map(|n| format!("  {n}\n")).unwrap_or_default();
    println!("\n  Alephgrid is running → {base}/{open_path}\n  Data: {}\n{note}", cli.data_dir.display());
    if let Some(local) = &state.auth.local {
        local.record_address(&base)?;
        let page = local.launch_file(&base, &open_path)?;
        if cli.no_browser {
            println!("  To make changes, open {} in your browser (or run `alephgrid open`).\n", page.display());
        } else if let Err(e) = alephgrid_server::auth::local::open_in_browser(&page) {
            println!("  Could not open a browser ({e:#}); open {} in one to make changes.\n", page.display());
        } else {
            println!("  Opened your browser. Pages opened any other way only read; run `alephgrid open` for a new window that can make changes.\n");
        }
    }
    if let Some(code) = state.auth.setup_code() {
        // Shown only on the console of whoever started the server; it creates the admin once.
        println!("  First start: open {base}/setup and enter the setup code {code}\n");
    }

    let stopping = state.clone();
    let (begun_tx, begun_rx) = tokio::sync::oneshot::channel::<()>();
    let grace = Duration::from_secs(cli.shutdown_grace) + Duration::from_secs(10);
    let serve = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            // Listen for a second signal before anything announces the drain: a signal sent
            // before its listener exists would be missed.
            let second = shutdown_signal();
            // Stop admitting work and drain every workbook now: open WebSocket sessions end
            // when their workbook closes, which lets the server finish.
            stopping.begin_shutdown();
            let s = stopping.clone();
            tokio::task::spawn_blocking(move || {
                #[cfg(feature = "realms")]
                alephgrid_server::realms::checkpoint_all();
                s.checkpoint_all()
            });
            let at_once = async move {
                second.await;
                tracing::warn!("second signal: exiting without waiting for running work (committed changes are safe)");
                // `_exit`, not `exit`: running exit handlers and static destructors while
                // engine threads still run a query can crash the process instead of letting
                // it exit with 130. Committed changes are already on disk.
                // SAFETY: `_exit` only ends the process.
                unsafe { libc::_exit(130) }
            };
            #[cfg(not(windows))]
            tokio::spawn(at_once);
            // Windows ends the process itself, with a status of its own, when nobody listens
            // for the event. A thread listens until the process is gone; a task would stop
            // with the runtime, while the last work is still ending.
            #[cfg(windows)]
            std::thread::spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread().build() {
                    rt.block_on(at_once);
                }
            });
            let _ = begun_tx.send(());
        });
    // Connections that never close (a client holding its socket) must not keep the
    // process alive: once shutdown began, wait at most the grace period plus 10 s.
    tokio::select! {
        r = serve => r?,
        _ = async { let _ = begun_rx.await; tokio::time::sleep(grace).await } => {
            tracing::warn!("connections still open after the grace period; stopping anyway");
        }
    }
    janitor.abort();
    if let Some(b) = backups {
        // A backup cut short by the exit has no manifest: it is never listed or restored.
        b.abort();
    }
    let s = state.clone();
    tokio::task::spawn_blocking(move || s.checkpoint_all()).await?;
    tracing::info!("stopped cleanly");
    Ok(())
}

/// The server's configuration from its flags and environment, checked.
fn build_config(cli: &Cli) -> Result<Config> {
    let loopback = on_loopback(cli);
    if !loopback && cli.auth == AuthMode::Local {
        if !cli.unsafe_no_auth {
            anyhow::bail!(
                "serving {} without sign-in would let anyone who can reach it read and change every workbook; use --auth accounts (or --unsafe-no-auth if you really mean it)",
                cli.host
            );
        }
        tracing::warn!("serving on {} without sign-in: anyone who can reach this port can read, change and delete your data", cli.host);
    }
    let public_url = cli.public_url.as_deref().map(|u| u.trim_end_matches('/').to_string());
    if let Some(u) = &public_url {
        if !(u.starts_with("https://") || u.starts_with("http://")) || u.matches('/').count() > 2 {
            anyhow::bail!("--public-url must be a scheme and host, like https://grid.example.com (got {u})");
        }
    }
    let oidc = match (&cli.oidc_issuer, &cli.oidc_client_id) {
        (Some(issuer), Some(client_id)) => {
            let Some(public) = &public_url else { anyhow::bail!("single sign-on needs --public-url, to tell the identity provider where to send people back") };
            if cli.auth != AuthMode::Accounts {
                anyhow::bail!("single sign-on needs --auth accounts");
            }
            Some(OidcConfig {
                issuer: issuer.clone(),
                client_id: client_id.clone(),
                client_secret: cli.oidc_client_secret.clone().filter(|s| !s.is_empty()),
                scopes: cli.oidc_scopes.clone(),
                groups_claim: cli.oidc_groups_claim.clone(),
                label: cli.oidc_label.clone(),
                join: cli.oidc_join,
                redirect_uri: format!("{public}/api/auth/oidc/callback"),
            })
        }
        _ => None,
    };
    let bootstrap = match (std::env::var("ALEPHGRID_BOOTSTRAP_EMAIL"), std::env::var("ALEPHGRID_BOOTSTRAP_PASSWORD")) {
        (Ok(e), Ok(p)) if !e.is_empty() && !p.is_empty() => Some((e, p)),
        _ => None,
    };
    let allowed_hosts = match &public_url {
        Some(u) => {
            let host = u.split_once("://").map(|(_, h)| h).unwrap_or(u);
            let name = host.rsplit_once(':').filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit())).map(|(h, _)| h).unwrap_or(host);
            let mut hosts = alephgrid_server::auth::loopback_hosts();
            hosts.push(name.to_ascii_lowercase());
            Some(hosts)
        }
        None if loopback => Some(alephgrid_server::auth::loopback_hosts()),
        None => None,
    };

    let mut config = Config::new(cli.data_dir.clone());
    config.sheet_copy_rows = cli.sheet_copy_rows.max(1);
    config.quota = alephgrid_server::quota::QuotaLimits {
        storage_bytes: cli.space_storage,
        workbooks: cli.space_workbooks,
        jobs: cli.space_jobs,
        open_workbooks: cli.space_open_workbooks,
        compute_memory_bytes: cli.space_compute_memory,
    };
    config.auth = AuthConfig {
        mode: cli.auth,
        public_url: public_url.clone(),
        session_ttl: Duration::from_secs(cli.session_hours.clamp(1, 24 * 30) * 3600),
        session_idle: Duration::from_secs(cli.session_idle_minutes.clamp(5, 24 * 60 * 30) * 60),
        step_up: Duration::from_secs(cli.step_up_minutes * 60),
        oidc,
        bootstrap,
        allowed_hosts,
        master_key: master_key_source(cli)?,
        trust_loopback: cli.unsafe_trust_loopback,
        legacy_writing_tokens: cli.legacy_writing_tokens,
        allow_static_agent_tokens_remote: cli.allow_static_agent_tokens_remote,
    };
    config.allow_sql = !cli.disable_sql;
    config.assistant = !cli.no_assistant;
    // Development builds: a program on this machine answers instead of the provider.
    #[cfg(debug_assertions)]
    if let Some(port) = std::env::var("ALEPHGRID_ASSISTANT_STAND_IN").ok().and_then(|p| p.parse::<u16>().ok()) {
        eprintln!("the assistant talks to a stand-in on port {port} of this machine, not to a provider");
        config.assistant_stand_in = Some(std::sync::Arc::new(alephgrid_server::governance::assistant::provider::Anthropic::stand_in(port)));
    }
    config.features = alephgrid_server::state::parse_features(&cli.features)?;
    alephgrid_server::governance::adbc::allow(alephgrid_server::governance::adbc::parse_drivers(&cli.adbc_drivers)?);
    if let Some(node) = &cli.cluster_node {
        if cli.cluster_peers.is_empty() {
            anyhow::bail!("--cluster-node needs --cluster-peers");
        }
        config.cluster = Some(alephgrid_server::cluster::ClusterConfig { node: node.trim_end_matches('/').to_string(), peers: cli.cluster_peers.clone(), trust_file: cli.cluster_trust.clone() });
        if cli.control_db.is_none() {
            eprintln!("warning: --cluster-node without --control-db: nodes share revocations only; people sign in to each node separately and see only its workbooks");
        }
    }
    alephgrid_server::governance::lake::ALLOW_PRIVATE_ENDPOINTS.store(cli.allow_private_lake_endpoints, std::sync::atomic::Ordering::Relaxed);
    alephgrid_server::governance::lake::ALLOW_SERVER_IDENTITY.store(cli.auth == AuthMode::Local || cli.allow_lake_server_identity, std::sync::atomic::Ordering::Relaxed);
    // One person on their own computer, not reachable from elsewhere: their own databases may
    // be linked. Behind a proxy, in a cluster, with accounts, or with every local program
    // trusted, a connection could reach what its maker cannot, so the operator decides.
    let own_computer = cli.auth == AuthMode::Local && loopback && !cli.unsafe_trust_loopback && public_url.is_none() && cli.cluster_node.is_none();
    alephgrid_server::governance::lake::ALLOW_OWN_POSTGRES.store(own_computer, std::sync::atomic::Ordering::Relaxed);
    set_time_zone(cli.time_zone.as_deref(), person_here(cli))?;
    {
        use alephgrid_server::governance::outbound::{OAuthClient, SaasOAuth};
        let client = |id: &Option<String>, secret: &Option<String>| match (id, secret) {
            (Some(i), Some(s)) if !i.trim().is_empty() && !s.is_empty() => Some(OAuthClient { id: i.trim().to_string(), secret: zeroize::Zeroizing::new(s.clone()) }),
            _ => None,
        };
        if !alephgrid_server::governance::outbound::tenant_ok(&cli.microsoft_oauth_tenant) {
            anyhow::bail!("--microsoft-oauth-tenant is organizations, common, a tenant id or a domain");
        }
        alephgrid_server::governance::outbound::configure(SaasOAuth {
            google: client(&cli.google_oauth_client_id, &cli.google_oauth_client_secret),
            microsoft: client(&cli.microsoft_oauth_client_id, &cli.microsoft_oauth_client_secret),
            microsoft_tenant: cli.microsoft_oauth_tenant.clone(),
        });
    }
    alephgrid_server::integrations::configure(&integration_settings(cli)?);
    if let Some(url) = &cli.control_db {
        if !url.starts_with("postgres://") && !url.starts_with("postgresql://") && !url.contains("dbname=") {
            anyhow::bail!("--control-db takes a PostgreSQL URL (postgres://…) or a libpq string with dbname=");
        }
        config.control_db = Some(url.clone());
    }
    for (flag, url) in [("--notify-webhook", &cli.notify_webhook), ("--anchor-url", &cli.anchor_url)] {
        if let Some(u) = url {
            if !u.starts_with("https://") && !u.starts_with("http://127.0.0.1") && !u.starts_with("http://localhost") {
                anyhow::bail!("{flag} must be an https URL (http only on this machine)");
            }
        }
    }
    config.notify_webhook = cli.notify_webhook.clone();
    config.anchor_url = cli.anchor_url.clone();
    config.log_origin = cli.log_origin.clone().filter(|o| !o.trim().is_empty());
    config.checkpoint_every = Duration::from_secs(cli.checkpoint_seconds);
    config.seal_every = Duration::from_secs(cli.seal_minutes.max(1) * 60);
    config.witnesses = cli.witnesses.iter().filter(|w| !w.trim().is_empty()).map(|w| alephgrid_server::governance::witness::WitnessConfig::parse(w)).collect::<Result<_>>()?;
    config.witness_quorum = cli.witness_quorum.unwrap_or(if config.witnesses.is_empty() { 0 } else { 1 });
    if config.witness_quorum > config.witnesses.len() {
        anyhow::bail!("--witness-quorum {} needs at least that many --witness entries ({} given)", config.witness_quorum, config.witnesses.len());
    }
    for (flag, url) in std::iter::once(("--tsa-url", cli.tsa_url.as_ref())).chain(cli.ots_calendars.iter().map(|u| ("--ots-calendar", Some(u)))) {
        if let Some(u) = url {
            if !u.starts_with("https://") && !u.starts_with("http://127.0.0.1") && !u.starts_with("http://localhost") {
                anyhow::bail!("{flag} must be an https URL (http only on this machine)");
            }
        }
    }
    config.tsa_url = cli.tsa_url.clone();
    config.ots_calendars = cli.ots_calendars.iter().map(|u| u.trim_end_matches('/').to_string()).filter(|u| !u.is_empty()).collect();
    config.verify_every = match cli.verify_every.trim() {
        "off" | "0" | "" => None,
        v => Some(alephgrid_server::backup::parse_every(v).map_err(|e| anyhow::anyhow!("--verify-every: {e}"))?),
    };
    config.agent_read_rows_per_day = cli.agent_read_rows_per_day;
    config.agent_read_bytes_per_day = cli.agent_read_bytes_per_day;
    config.memory_budget = cli.memory_budget;
    config.threads = cli.threads;
    config.temp_budget = Some(cli.temp_budget);
    config.disk_reserve = cli.disk_reserve;
    config.min_workbook_memory = cli.min_workbook_memory;
    config.idle_timeout = Duration::from_secs(cli.idle_timeout);
    config.profiles = cli.profiles.clone();
    config.python_runtime = cli.python_runtime.clone();
    config.python_isolation = match cli.python_isolation.as_str() {
        "auto" => None,
        "none" => Some(alephgrid_server::python::Isolation::None),
        other => anyhow::bail!("--python-isolation is auto or none, not {other:?}"),
    };
    config.python_limits = alephgrid_server::python::Limits {
        timeout_ms: cli.python_timeout.max(1) * 1000,
        cpu_ms: cli.python_timeout.max(1) * 1000,
        memory_bytes: cli.python_memory,
        output_bytes: cli.python_output,
        workers: cli.python_workers.max(1),
    };
    config.start_queue_timeout = Duration::from_secs(cli.start_queue_timeout);
    config.make_room_after = Duration::from_secs(cli.make_room_after);
    config.view_ttl = Duration::from_secs(cli.view_ttl);
    config.shutdown_grace = Duration::from_secs(cli.shutdown_grace);
    config.max_upload_bytes = cli.max_upload;
    config.max_workbook_bytes = cli.max_workbook_size;
    if cli.backup_keep == 0 {
        anyhow::bail!("--backup-keep must be at least 1");
    }
    config.backups_kept = cli.backup_keep;
    config.backup_every = cli.backup_every;
    config.backup_s3 = match (&cli.backup_s3_endpoint, &cli.backup_s3_bucket) {
        (Some(endpoint), Some(bucket)) => {
            let t = alephgrid_server::offsite::S3Target {
                endpoint: endpoint.trim().to_string(),
                bucket: bucket.trim().to_string(),
                prefix: cli.backup_s3_prefix.trim().trim_matches('/').to_string(),
                region: cli.backup_s3_region.trim().to_string(),
                key_id: std::env::var("ALEPHGRID_BACKUP_S3_ACCESS_KEY_ID").unwrap_or_default(),
                secret: zeroize::Zeroizing::new(std::env::var("ALEPHGRID_BACKUP_S3_SECRET_ACCESS_KEY").unwrap_or_default()),
                virtual_hosted: cli.backup_s3_virtual_hosted,
            };
            t.check(cli.allow_private_lake_endpoints)?;
            Some(t)
        }
        _ => None,
    };
    config.backup_dir = match &cli.backup_dir {
        Some(d) => {
            let dir = std::path::absolute(d).with_context(|| format!("--backup-dir {}", d.display()))?;
            let data = std::path::absolute(&cli.data_dir).unwrap_or_else(|_| cli.data_dir.clone());
            if data.starts_with(&dir) {
                anyhow::bail!("--backup-dir must not hold the data directory");
            }
            Some(dir)
        }
        None => None,
    };
    config.max_message_bytes = cli.max_message as usize;
    config.request_timeout = Duration::from_secs(cli.request_timeout.max(1));
    config.job_timeout = Duration::from_secs(cli.job_timeout.max(1));
    if let Some(t) = &cli.metrics_token {
        if t.len() < 16 {
            anyhow::bail!("--metrics-token must be at least 16 characters");
        }
        config.metrics_token = Some(t.clone());
    }
    Ok(config)
}

fn parse_size(s: &str) -> Result<u64, String> {
    alephgrid_server::runtime::budget::parse_bytes(s)
}

/// Ctrl-C, or SIGTERM from `docker stop` / systemd. The listeners are registered when this
/// is called, not when the future is first polled, so no signal sent after the call is lost.
fn shutdown_signal() -> impl std::future::Future<Output = ()> + Send + 'static {
    #[cfg(unix)]
    let (int, term) = {
        use tokio::signal::unix::{signal, SignalKind};
        (signal(SignalKind::interrupt()).ok(), signal(SignalKind::terminate()).ok())
    };
    // Ctrl-C, Ctrl-Break, closing the console window, and Windows shutting down. After the
    // last two Windows ends the process itself within seconds; committed changes are safe.
    #[cfg(windows)]
    let (int, brk, close, down) = {
        use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close, ctrl_shutdown};
        (ctrl_c().ok(), ctrl_break().ok(), ctrl_close().ok(), ctrl_shutdown().ok())
    };
    async move {
        #[cfg(unix)]
        {
            let wait = |s: Option<tokio::signal::unix::Signal>| async move {
                match s {
                    Some(mut s) => {
                        s.recv().await;
                    }
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                _ = wait(int) => {},
                _ = wait(term) => {},
            }
        }
        #[cfg(windows)]
        {
            macro_rules! wait {
                ($s:expr) => {
                    async move {
                        match $s {
                            Some(mut s) => {
                                s.recv().await;
                            }
                            None => std::future::pending::<()>().await,
                        }
                    }
                };
            }
            tokio::select! {
                _ = wait!(int) => {},
                _ = wait!(brk) => {},
                _ = wait!(close) => {},
                _ = wait!(down) => {},
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
        tracing::info!("shutting down");
    }
}

/// `alephgrid diagnose`: the bundle from the data directory alone (it opens no database, so
/// it works while a server runs; a running server's own bundle, with its recent log lines,
/// is GET /api/admin/diagnostics).
fn diagnose_command() -> Result<()> {
    let args = std::iter::once("alephgrid diagnose".to_string()).chain(std::env::args().skip(2));
    let cli = DiagnoseCli::parse_from(args);
    if !cli.server.data_dir.is_dir() {
        anyhow::bail!("{} is not a data directory", cli.server.data_dir.display());
    }
    let config = build_config(&cli.server)?;
    let bundle = serde_json::to_string_pretty(&alephgrid_server::diagnostics::offline(&config))?;
    match &cli.out {
        Some(path) => {
            std::fs::write(path, bundle + "\n").with_context(|| format!("writing {}", path.display()))?;
            eprintln!("wrote {}", path.display());
        }
        None => println!("{bundle}"),
    }
    Ok(())
}

/// `alephgrid python-runtime create --python <interpreter> [--wheels DIR --requirements FILE] DIR`
#[derive(Parser, Debug)]
#[command(name = "alephgrid python-runtime", about = "Make a pinned Python runtime for Python functions, offline.")]
struct PythonRuntimeCli {
    #[command(subcommand)]
    command: PythonRuntimeCommand,
}

#[derive(clap::Subcommand, Debug)]
enum PythonRuntimeCommand {
    /// Create a runtime directory: the interpreter, packages installed from local wheels
    /// (hashes required, nothing downloaded) and runtime.json.
    Create {
        /// The Python interpreter to build on (CPython 3.9 or later).
        #[arg(long)]
        python: PathBuf,
        /// A folder of wheels to install from.
        #[arg(long)]
        wheels: Option<PathBuf>,
        /// Requirements with hashes (`name==version --hash=sha256:…`).
        #[arg(long)]
        requirements: Option<PathBuf>,
        /// The new runtime directory.
        dir: PathBuf,
    },
}

fn python_runtime_command() -> Result<()> {
    let args = std::iter::once("alephgrid python-runtime".to_string()).chain(std::env::args().skip(2));
    let cli = PythonRuntimeCli::parse_from(args);
    match cli.command {
        PythonRuntimeCommand::Create { python, wheels, requirements, dir } => {
            let m = alephgrid_server::python::create::create(&alephgrid_server::python::create::Options { python, wheels, requirements, dir: dir.clone() })?;
            println!("Created Python runtime {} (Python {}, {}) in {}", m.id(), m.python, alephgrid_core::words::counted(m.packages.len() as u64, "package"), dir.display());
            for p in &m.packages {
                println!("  {}=={} sha256:{}", p.name, p.version, p.sha256);
            }
            println!("Start the server with --python-runtime {}", dir.display());
        }
    }
    Ok(())
}

/// `alephgrid health [--url URL] [--live]`: for container health checks (the image has no curl).
#[derive(Parser, Debug)]
#[command(name = "alephgrid health", about = "Check that a running server is ready (GET /readyz); exits 0 when it is, 1 when not.")]
struct HealthCli {
    /// The server's address. Default: http://127.0.0.1 on ALEPHGRID_PORT (7878).
    #[arg(long)]
    url: Option<String>,
    /// Check only that the server is up (GET /healthz), not that it is ready.
    #[arg(long)]
    live: bool,
}

async fn health_command() -> Result<()> {
    let args = std::iter::once("alephgrid health".to_string()).chain(std::env::args().skip(2));
    let cli = HealthCli::parse_from(args);
    let base = cli.url.unwrap_or_else(|| {
        let port = std::env::var("ALEPHGRID_PORT").ok().filter(|p| !p.is_empty()).unwrap_or_else(|| "7878".into());
        format!("http://127.0.0.1:{port}")
    });
    let path = if cli.live { "/healthz" } else { "/readyz" };
    let url = format!("{}{path}", base.trim_end_matches('/'));
    let client = reqwest::Client::builder().timeout(Duration::from_secs(5)).build()?;
    let res = client.get(&url).send().await.with_context(|| format!("no answer from {url}"))?;
    let status = res.status();
    println!("{}", res.text().await.unwrap_or_default());
    if !status.is_success() {
        anyhow::bail!("{url} answered {status}");
    }
    Ok(())
}

/// `alephgrid mcp [--url URL] [--token TOKEN]`: MCP over stdio for local agent clients.
#[derive(Parser, Debug)]
#[command(name = "alephgrid mcp", about = "Connect an MCP client over stdio to a running Alephgrid server (an agent connection: it reads, and writes where its scopes and the workbook allow).")]
struct McpCli {
    /// The server's address.
    #[arg(long, env = "ALEPHGRID_URL", default_value = "http://127.0.0.1:7878")]
    url: String,
    /// An agent connection token (agc_…), made under Agent connections.
    #[arg(long, env = "ALEPHGRID_AGENT_TOKEN", hide_env_values = true, required_unless_present = "serve")]
    token: Option<String>,
    /// Serve this data directory in-process instead (`alephgrid mcp --serve ./data`): starts
    /// a local server on a free loopback port, gives this process the folder's own read+propose
    /// agent connection (the same one each time, so a later session sees earlier waiting changes), speaks MCP on stdin/stdout, and writes the page a person opens to
    /// review changes to stderr. Nothing else is needed.
    #[arg(long, value_name = "DIR")]
    serve: Option<PathBuf>,
    /// With --serve, also open that page in the browser.
    #[arg(long)]
    open: bool,
}

async fn mcp_command() -> Result<()> {
    let args = std::iter::once("alephgrid mcp".to_string()).chain(std::env::args().skip(2));
    let cli = McpCli::parse_from(args);
    match &cli.serve {
        None => alephgrid_server::mcp::stdio_bridge(&cli.url, cli.token.as_deref().unwrap_or_default()).await,
        Some(dir) => serve_mcp(dir, cli.open).await,
    }
}

/// `alephgrid mcp --serve DIR` (backlog E2.1). Logs go to stderr: stdout carries MCP.
async fn serve_mcp(dir: &std::path::Path, open: bool) -> Result<()> {
    tracing_subscriber::fmt().with_writer(std::io::stderr).with_env_filter(tracing_subscriber::EnvFilter::new("warn")).try_init().ok();
    #[cfg(windows)]
    alephgrid_auth::private::create_dir(&std::fs::DirBuilder::new(), dir).with_context(|| format!("creating {}", dir.display()))?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut config = Config::new(dir.to_path_buf());
    config.auth = AuthConfig::default();
    let state = AppState::new(config).map_err(|e| match e.downcast_ref::<alephgrid_server::state::DirInUse>() {
        Some(_) => anyhow::anyhow!(alephgrid_server::mcp::serve_in_use(dir)),
        None => e,
    })?;
    let janitor = alephgrid_server::state::start_janitor(&state);
    let app = http::router(state.clone(), None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://127.0.0.1:{}", listener.local_addr()?.port());
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await;
    });
    // The folder's own connection: read and propose; its token lasts a day, or until exit.
    let (id, token) = alephgrid_server::mcp::open_serve_connection(&state)?;
    if let Some(local) = &state.auth.local {
        local.record_address(&base)?;
        let page = local.launch_file(&base, "")?;
        eprintln!("alephgrid: serving {} at {base}; to review agent changes, open {}", dir.display(), page.display());
        if open {
            let _ = alephgrid_server::auth::local::open_in_browser(&page);
        }
    }
    let result = alephgrid_server::mcp::stdio_bridge(&base, &token).await;
    let _ = alephgrid_server::mcp::close_serve_connection(&state, &id);
    janitor.abort();
    server.abort();
    state.checkpoint_all();
    result
}

/// Where the master key is: `--master-key-file`, `ALEPHGRID_MASTER_KEY` (64 hex characters) or
/// the default file in the data directory.
/// The passphrase for keys in a backup, if one was given.
fn backup_passphrase(cli: &Cli) -> anyhow::Result<Option<zeroize::Zeroizing<String>>> {
    if let Some(f) = &cli.keys_passphrase_file {
        let text = zeroize::Zeroizing::new(std::fs::read_to_string(f).with_context(|| format!("reading {}", f.display()))?);
        return Ok(Some(zeroize::Zeroizing::new(text.lines().next().unwrap_or("").to_string())));
    }
    Ok(std::env::var("ALEPHGRID_BACKUP_PASSPHRASE").ok().filter(|p| !p.is_empty()).map(zeroize::Zeroizing::new))
}

fn master_key_source(cli: &Cli) -> anyhow::Result<alephgrid_auth::KeySource> {
    alephgrid_server::auth::providers::source(
        &cli.data_dir.join(".control"),
        cli.master_key_file.as_deref(),
        cli.master_key_keychain.as_deref(),
        cli.master_key_command.as_deref(),
        cli.master_key_kms.as_deref(),
        cli.master_key_kms_region.as_deref(),
    )
}

/// `alephgrid keys rotate-master|compromise [--data-dir DIR] [--master-key-file FILE]`:
/// rekey the control database with the server stopped (docs/OPERATIONS.md, "Keys").
fn keys_command() -> anyhow::Result<()> {
    #[derive(Parser, Debug)]
    #[command(name = "alephgrid keys", about = "Rotate the master key with the server stopped.")]
    struct KeysCli {
        #[command(subcommand)]
        command: KeysCommand,
        /// The server's data directory.
        #[arg(long, env = "ALEPHGRID_DATA_DIR", default_value_os_t = data_folder::default(), global = true)]
        data_dir: PathBuf,
        /// The master key file, when it is not `.control/keys/master.key`.
        #[arg(long, env = "ALEPHGRID_MASTER_KEY_FILE", global = true)]
        master_key_file: Option<PathBuf>,
        /// The keychain entry holding the master key (SERVICE[/ACCOUNT]).
        #[arg(long, env = "ALEPHGRID_MASTER_KEY_KEYCHAIN", global = true)]
        master_key_keychain: Option<String>,
        /// The AWS KMS key wrapping the master key.
        #[arg(long, env = "ALEPHGRID_MASTER_KEY_KMS", global = true)]
        master_key_kms: Option<String>,
        #[arg(long, env = "ALEPHGRID_MASTER_KEY_KMS_REGION", global = true)]
        master_key_kms_region: Option<String>,
        /// Do it without asking.
        #[arg(long, global = true)]
        yes: bool,
    }
    #[derive(clap::Subcommand, Debug)]
    enum KeysCommand {
        /// A new master key: every sign-in session, service token, agent connection, OAuth
        /// grant and invitation ends. Stored lake credentials are sealed again and kept.
        RotateMaster,
        /// After a suspected key leak: rotate-master, and also a new workload identity key.
        /// The receipt key is kept, so old receipts still verify.
        Compromise,
        /// New signing keys for one use: receipts, checkpoints, evidence or root. The rotation
        /// is a receipt signed by the old receipt key and the root key; the old public keys stay
        /// published, so what they signed still verifies.
        RotateSigning {
            /// receipts, checkpoints, evidence or root.
            role: String,
        },
    }
    let args = std::iter::once("alephgrid keys".to_string()).chain(std::env::args().skip(2));
    let cli = KeysCli::parse_from(args);
    let compromise = matches!(cli.command, KeysCommand::Compromise);
    let key = alephgrid_server::auth::providers::source(
        &cli.data_dir.join(".control"),
        cli.master_key_file.as_deref(),
        cli.master_key_keychain.as_deref(),
        None,
        cli.master_key_kms.as_deref(),
        cli.master_key_kms_region.as_deref(),
    )?;
    if let KeysCommand::RotateSigning { role } = &cli.command {
        if !cli.yes {
            eprint!("This makes new {role} signing keys and records the rotation as a receipt. The server must be stopped. Continue? [y/N] ");
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer)?;
            if !matches!(answer.trim(), "y" | "Y" | "yes") {
                anyhow::bail!("nothing changed");
            }
        }
        let control = cli.data_dir.join(".control");
        let store = alephgrid_server::auth::Store::open_keyed(&control.join("control.duckdb"), &[], &key).context("open the control database (stop the server first)")?;
        let r = alephgrid_server::governance::signing::rotate(&control, &store, role)?;
        println!("rotated the {role} keys: receipt {} records it; the old public keys stay at /.well-known/alephgrid/signing-keys.json", r.seq);
        println!("back up the new key files in {} (alephgrid --backup-to … --include-keys)", control.join("keys").display());
        return Ok(());
    }
    if !cli.yes {
        eprint!("This ends every sign-in session, service token, agent connection and invitation. The server must be stopped. Continue? [y/N] ");
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            anyhow::bail!("nothing changed");
        }
    }
    let control = cli.data_dir.join(".control");
    let r = alephgrid_server::auth::keys::rotate_master(&control, &key, compromise)?;
    println!("rotated the master key: pepper version {}, {} kept, {} ended", r.version, alephgrid_core::words::counted(r.resealed as u64, "sealed secret"), alephgrid_core::words::counted(r.ended as u64, "credential"));
    if compromise {
        println!("a new workload identity key is made at the next start; trust policies that pin the old key id must be updated");
    }
    println!("back up the new master key apart from the data; people sign in again and agent connections are made again");
    Ok(())
}

/// `alephgrid open [--data-dir DIR] [--print] [PATH]`: open a browser window that holds the
/// local session of the `--auth local` server using DIR (or print the launch page).
fn open_command() -> anyhow::Result<()> {
    #[derive(Parser, Debug)]
    #[command(name = "alephgrid open", about = "Open Alephgrid in your browser, able to make changes (--auth local).")]
    struct OpenCli {
        /// The server's data directory.
        #[arg(long, env = "ALEPHGRID_DATA_DIR", default_value_os_t = data_folder::default())]
        data_dir: PathBuf,
        /// Print the launch page's path instead of opening it.
        #[arg(long)]
        print: bool,
        /// Page to open, such as `w/<workbook id>`.
        #[arg(default_value = "")]
        path: String,
    }
    let cli = OpenCli::parse_from(std::iter::once("alephgrid open".to_string()).chain(std::env::args().skip(2)));
    let page = alephgrid_server::auth::local::open_command(&cli.data_dir, &cli.path, cli.print)?;
    if cli.print {
        println!("{}", page.display());
    }
    Ok(())
}
