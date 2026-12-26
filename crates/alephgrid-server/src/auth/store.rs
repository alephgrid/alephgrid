//! The control database (`<data-dir>/.control/control.duckdb`): organizations, users,
//! spaces, memberships, sessions, service tokens, invitations and the audit log.
//!
//! It is small and changes rarely, so one connection behind a mutex serves it; every change
//! is one transaction. Secrets (session ids, token, agent connection and invitation secrets)
//! are stored only as keyed hashes under the pepper derived from the master key
//! (`.control/keys/master.key`, see [`alephgrid_auth::hash`]); passwords only as Argon2id
//! hashes. Workbook data never lives here: a workbook names its space in its own
//! `workbook.json`.
//!
//! Schema versions migrate step by step, after a copy of the file is kept
//! (`control.duckdb.schema<N>.bak`):
//! * 1 → 2: plain SHA-256 secret hashes become keyed hashes, in place, so nobody is signed
//!   out.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{bail, Context, Result};
use alephgrid_core::sql::{ident, lit};
use alephgrid_core::storage::now_ms;
use duckdb::{params, Connection, OptionalExt};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{OrgRole, SpaceRole};

/// Schema version of the control database.
pub const SCHEMA: u32 = 2;

/// The one realm a server has until a second one is usable (docs/AUTH_ARCHITECTURE.md §6).
/// Every identity row (organizations, users, sessions, invitations, agent connections) carries
/// `realm_id`, and every lookup here filters on this realm, so a row of another realm is
/// never seen and never authenticates.
pub const DEFAULT_REALM: &str = "default";

/// Version of the pepper secrets are hashed under (`auth.pepper_version`).
const PEPPER_VERSION: u32 = 1;

const DDL: &str = "
CREATE TABLE IF NOT EXISTS settings(key VARCHAR PRIMARY KEY, value VARCHAR NOT NULL);
CREATE TABLE IF NOT EXISTS orgs(id VARCHAR PRIMARY KEY, name VARCHAR NOT NULL, created_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS users(
    id VARCHAR PRIMARY KEY, email VARCHAR NOT NULL, name VARCHAR NOT NULL, password_hash VARCHAR,
    oidc_issuer VARCHAR, oidc_subject VARCHAR, groups VARCHAR NOT NULL DEFAULT '[]',
    instance_admin BOOLEAN NOT NULL DEFAULT false, disabled BOOLEAN NOT NULL DEFAULT false,
    created_at BIGINT NOT NULL, last_login BIGINT);
CREATE TABLE IF NOT EXISTS org_members(org_id VARCHAR NOT NULL, user_id VARCHAR NOT NULL, role VARCHAR NOT NULL, PRIMARY KEY(org_id, user_id));
CREATE TABLE IF NOT EXISTS spaces(id VARCHAR PRIMARY KEY, org_id VARCHAR NOT NULL, name VARCHAR NOT NULL, created_at BIGINT NOT NULL, publish_role VARCHAR NOT NULL DEFAULT 'editor');
ALTER TABLE spaces ADD COLUMN IF NOT EXISTS python BOOLEAN DEFAULT true;
CREATE TABLE IF NOT EXISTS library_entries(
    id VARCHAR PRIMARY KEY, space_id VARCHAR NOT NULL, kind VARCHAR NOT NULL, name VARCHAR NOT NULL, created_by VARCHAR NOT NULL,
    created_at BIGINT NOT NULL, retired_at BIGINT);
CREATE TABLE IF NOT EXISTS library_versions(
    entry_id VARCHAR NOT NULL, version BIGINT NOT NULL, payload VARCHAR NOT NULL, source_workbook VARCHAR NOT NULL,
    published_by VARCHAR NOT NULL, published_at BIGINT NOT NULL, PRIMARY KEY(entry_id, version));
CREATE TABLE IF NOT EXISTS space_members(space_id VARCHAR NOT NULL, kind VARCHAR NOT NULL, principal VARCHAR NOT NULL, role VARCHAR NOT NULL, PRIMARY KEY(space_id, kind, principal));
CREATE TABLE IF NOT EXISTS sessions(hash VARCHAR PRIMARY KEY, user_id VARCHAR NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, via VARCHAR NOT NULL);
CREATE TABLE IF NOT EXISTS agent_connections(
    id VARCHAR PRIMARY KEY, hash VARCHAR NOT NULL, name VARCHAR NOT NULL, space_id VARCHAR NOT NULL, workbooks VARCHAR,
    created_by VARCHAR NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, revoked_at BIGINT, last_used BIGINT);
CREATE TABLE IF NOT EXISTS agent_proposals(
    id VARCHAR PRIMARY KEY, connection_id VARCHAR NOT NULL, operation_id VARCHAR, workbook VARCHAR NOT NULL, kind VARCHAR NOT NULL,
    name VARCHAR NOT NULL, payload VARCHAR NOT NULL, revision BIGINT NOT NULL, created_at BIGINT NOT NULL,
    status VARCHAR NOT NULL, decided_by VARCHAR, decided_at BIGINT, result VARCHAR);
CREATE TABLE IF NOT EXISTS agent_activity(
    connection_id VARCHAR NOT NULL, at_ms BIGINT NOT NULL, tool VARCHAR NOT NULL, workbook VARCHAR, ok BOOLEAN NOT NULL, detail VARCHAR NOT NULL);
CREATE TABLE IF NOT EXISTS tokens(
    id VARCHAR PRIMARY KEY, hash VARCHAR NOT NULL, name VARCHAR NOT NULL, space_id VARCHAR NOT NULL, role VARCHAR NOT NULL,
    created_by VARCHAR NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, revoked_at BIGINT, last_used BIGINT);
CREATE TABLE IF NOT EXISTS invites(
    id VARCHAR PRIMARY KEY, hash VARCHAR NOT NULL, org_id VARCHAR NOT NULL, email VARCHAR NOT NULL, org_role VARCHAR NOT NULL,
    space_id VARCHAR, space_role VARCHAR, created_by VARCHAR NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL,
    accepted_by VARCHAR, accepted_at BIGINT, revoked_at BIGINT);
CREATE TABLE IF NOT EXISTS space_quotas(space_id VARCHAR PRIMARY KEY, storage_bytes BIGINT, workbooks BIGINT, jobs BIGINT, open_workbooks BIGINT);
ALTER TABLE space_quotas ADD COLUMN IF NOT EXISTS compute_memory_bytes BIGINT;
CREATE TABLE IF NOT EXISTS space_profiles(space_id VARCHAR NOT NULL, profile VARCHAR NOT NULL, PRIMARY KEY(space_id, profile));
ALTER TABLE sessions ADD COLUMN IF NOT EXISTS id VARCHAR;
ALTER TABLE sessions ADD COLUMN IF NOT EXISTS amr VARCHAR;
ALTER TABLE sessions ADD COLUMN IF NOT EXISTS auth_time BIGINT;
ALTER TABLE sessions ADD COLUMN IF NOT EXISTS last_seen BIGINT;
ALTER TABLE sessions ADD COLUMN IF NOT EXISTS ua_label VARCHAR;
UPDATE sessions SET id = substr(sha256(hash), 1, 16) WHERE id IS NULL;
UPDATE sessions SET auth_time = created_at WHERE auth_time IS NULL;
UPDATE sessions SET last_seen = created_at WHERE last_seen IS NULL;
UPDATE sessions SET amr = via WHERE amr IS NULL;
ALTER TABLE agent_connections ADD COLUMN IF NOT EXISTS kind VARCHAR DEFAULT 'pat';
ALTER TABLE agent_connections ADD COLUMN IF NOT EXISTS scopes VARCHAR DEFAULT '[\"read\",\"propose\"]';
ALTER TABLE agent_connections ADD COLUMN IF NOT EXISTS on_behalf_of VARCHAR;
ALTER TABLE agent_connections ADD COLUMN IF NOT EXISTS suspended_at BIGINT;
ALTER TABLE agent_connections ADD COLUMN IF NOT EXISTS suspended_reason VARCHAR;
UPDATE agent_connections SET on_behalf_of = substr(created_by, 6) WHERE on_behalf_of IS NULL AND created_by LIKE 'user:%';
CREATE TABLE IF NOT EXISTS signin_throttle(key VARCHAR PRIMARY KEY, failures INTEGER NOT NULL, window_start BIGINT NOT NULL);
ALTER TABLE spaces ADD COLUMN IF NOT EXISTS decide_role VARCHAR DEFAULT 'owner';
ALTER TABLE spaces ADD COLUMN IF NOT EXISTS allow_self_approval BOOLEAN DEFAULT false;
ALTER TABLE spaces ADD COLUMN IF NOT EXISTS public_receipt_names BOOLEAN DEFAULT false;
CREATE TABLE IF NOT EXISTS receipts(
    seq BIGINT PRIMARY KEY, at_ms BIGINT NOT NULL, kind VARCHAR NOT NULL, space_id VARCHAR, workbook VARCHAR,
    actor VARCHAR NOT NULL, body VARCHAR NOT NULL, prev VARCHAR NOT NULL, hash VARCHAR NOT NULL,
    alg VARCHAR NOT NULL, kid VARCHAR NOT NULL, sig VARCHAR NOT NULL);
CREATE TABLE IF NOT EXISTS lake_connections(
    id VARCHAR PRIMARY KEY, space_id VARCHAR NOT NULL, kind VARCHAR NOT NULL, name VARCHAR NOT NULL, config VARCHAR NOT NULL,
    secret VARCHAR, created_by VARCHAR NOT NULL, created_at BIGINT NOT NULL, revoked_at BIGINT);
CREATE TABLE IF NOT EXISTS oauth_tokens(
    hash VARCHAR PRIMARY KEY, id VARCHAR UNIQUE, kind VARCHAR NOT NULL, family_id VARCHAR NOT NULL, connection_id VARCHAR NOT NULL,
    client_id VARCHAR NOT NULL, scopes VARCHAR NOT NULL, resource VARCHAR NOT NULL, expires_at BIGINT NOT NULL,
    rotated_to VARCHAR, used_at BIGINT, revoked_at BIGINT);
CREATE TABLE IF NOT EXISTS oauth_clients(
    id VARCHAR PRIMARY KEY, realm_id VARCHAR NOT NULL DEFAULT 'default', kind VARCHAR NOT NULL, jwk VARCHAR, alg VARCHAR,
    connection_id VARCHAR, created_by VARCHAR NOT NULL, created_at BIGINT NOT NULL, revoked_at BIGINT);
CREATE TABLE IF NOT EXISTS webauthn_credentials(
    id VARCHAR PRIMARY KEY, realm_id VARCHAR NOT NULL DEFAULT 'default', user_id VARCHAR NOT NULL, public_key VARCHAR NOT NULL, alg INTEGER NOT NULL,
    sign_count BIGINT NOT NULL DEFAULT 0, label VARCHAR NOT NULL, registered_receipt BIGINT, created_at BIGINT NOT NULL, last_used BIGINT, revoked_at BIGINT);
CREATE TABLE IF NOT EXISTS share_links(
    id VARCHAR PRIMARY KEY, hash VARCHAR NOT NULL, workbook VARCHAR NOT NULL, space_id VARCHAR NOT NULL, role VARCHAR NOT NULL,
    created_by VARCHAR NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, stopped_at BIGINT, opened_at BIGINT, opens BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS realms(id VARCHAR PRIMARY KEY, slug VARCHAR UNIQUE, issuer_path VARCHAR NOT NULL DEFAULT '', created_at BIGINT NOT NULL);
INSERT INTO realms (id, slug, issuer_path, created_at) SELECT 'default', 'default', '', 0 WHERE NOT EXISTS (SELECT 1 FROM realms WHERE id = 'default');
ALTER TABLE users ADD COLUMN IF NOT EXISTS idp_seen_at BIGINT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS scim_external_id VARCHAR;
ALTER TABLE users ADD COLUMN IF NOT EXISTS scim_managed BOOLEAN DEFAULT false;
CREATE TABLE IF NOT EXISTS scim_groups(id VARCHAR PRIMARY KEY, display_name VARCHAR NOT NULL, external_id VARCHAR, created_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS scim_group_members(group_id VARCHAR NOT NULL, user_id VARCHAR NOT NULL, PRIMARY KEY (group_id, user_id));
ALTER TABLE orgs ADD COLUMN IF NOT EXISTS realm_id VARCHAR DEFAULT 'default';
ALTER TABLE users ADD COLUMN IF NOT EXISTS realm_id VARCHAR DEFAULT 'default';
ALTER TABLE sessions ADD COLUMN IF NOT EXISTS realm_id VARCHAR DEFAULT 'default';
ALTER TABLE invites ADD COLUMN IF NOT EXISTS realm_id VARCHAR DEFAULT 'default';
ALTER TABLE agent_connections ADD COLUMN IF NOT EXISTS realm_id VARCHAR DEFAULT 'default';
ALTER TABLE realms ADD COLUMN IF NOT EXISTS name VARCHAR;
ALTER TABLE realms ADD COLUMN IF NOT EXISTS created_by VARCHAR;
ALTER TABLE realms ADD COLUMN IF NOT EXISTS disabled_at BIGINT;
ALTER TABLE oauth_tokens ADD COLUMN IF NOT EXISTS jkt VARCHAR;
ALTER TABLE oauth_clients ADD COLUMN IF NOT EXISTS dpop_required BOOLEAN DEFAULT false;
ALTER TABLE receipts ADD COLUMN IF NOT EXISTS pq_alg VARCHAR;
ALTER TABLE receipts ADD COLUMN IF NOT EXISTS pq_kid VARCHAR;
ALTER TABLE receipts ADD COLUMN IF NOT EXISTS pq_sig VARCHAR;
ALTER TABLE receipts ADD COLUMN IF NOT EXISTS id_salt VARCHAR;
CREATE TABLE IF NOT EXISTS log_nodes(lvl INTEGER NOT NULL, idx BIGINT NOT NULL, hash VARCHAR NOT NULL, PRIMARY KEY (lvl, idx));
CREATE TABLE IF NOT EXISTS log_checkpoints(
    size BIGINT PRIMARY KEY, root VARCHAR NOT NULL, at_ms BIGINT NOT NULL, sealed BOOLEAN NOT NULL DEFAULT false, sealed_at_ms BIGINT,
    note VARCHAR NOT NULL, origin VARCHAR NOT NULL, kid VARCHAR NOT NULL);
CREATE TABLE IF NOT EXISTS log_cosignatures(size BIGINT NOT NULL, witness VARCHAR NOT NULL, line VARCHAR NOT NULL, at_ms BIGINT NOT NULL, PRIMARY KEY (size, witness));
CREATE TABLE IF NOT EXISTS log_witnesses(
    witness VARCHAR PRIMARY KEY, size BIGINT NOT NULL DEFAULT 0, last_ok_ms BIGINT, last_try_ms BIGINT, last_error VARCHAR);
CREATE TABLE IF NOT EXISTS log_anchors(
    id VARCHAR PRIMARY KEY, size BIGINT NOT NULL, kind VARCHAR NOT NULL, service VARCHAR NOT NULL, digest VARCHAR NOT NULL,
    proof VARCHAR, state VARCHAR NOT NULL, detail VARCHAR, at_ms BIGINT NOT NULL, updated_at_ms BIGINT);
CREATE TABLE IF NOT EXISTS signing_keys(kid VARCHAR PRIMARY KEY, role VARCHAR NOT NULL, doc VARCHAR NOT NULL, retired_at BIGINT NOT NULL, rotation_seq BIGINT);
CREATE TABLE IF NOT EXISTS workbook_placement(workbook_id VARCHAR PRIMARY KEY, node VARCHAR NOT NULL, updated_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS used_once(scope VARCHAR NOT NULL, key VARCHAR NOT NULL, until_ms BIGINT NOT NULL, PRIMARY KEY (scope, key));
CREATE TABLE IF NOT EXISTS policy_rules(
    space_id VARCHAR NOT NULL, position INTEGER NOT NULL, id VARCHAR NOT NULL, rule VARCHAR NOT NULL,
    updated_by VARCHAR NOT NULL, updated_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS changeset_approvals(
    workbook VARCHAR NOT NULL, changeset VARCHAR NOT NULL, approver VARCHAR NOT NULL, role VARCHAR NOT NULL,
    digest VARCHAR NOT NULL, rule_id VARCHAR, at_ms BIGINT NOT NULL);
ALTER TABLE agent_connections ADD COLUMN IF NOT EXISTS max_label VARCHAR DEFAULT 'internal';
ALTER TABLE agent_connections ADD COLUMN IF NOT EXISTS read_rows_per_day BIGINT;
ALTER TABLE agent_connections ADD COLUMN IF NOT EXISTS read_bytes_per_day BIGINT;
CREATE TABLE IF NOT EXISTS agent_read_usage(
    connection_id VARCHAR NOT NULL, day BIGINT NOT NULL, rows_read BIGINT NOT NULL, bytes_read BIGINT NOT NULL, reads BIGINT NOT NULL,
    alerted_at BIGINT, PRIMARY KEY (connection_id, day));
CREATE TABLE IF NOT EXISTS agent_premises(
    connection_id VARCHAR NOT NULL, run_id VARCHAR NOT NULL, workbook VARCHAR NOT NULL, request_sha VARCHAR NOT NULL,
    id VARCHAR NOT NULL, at_ms BIGINT NOT NULL, body VARCHAR NOT NULL);
CREATE TABLE IF NOT EXISTS exposure_budgets(
    space_id VARCHAR NOT NULL, connection_id VARCHAR NOT NULL, position INTEGER NOT NULL, id VARCHAR NOT NULL, budget VARCHAR NOT NULL,
    updated_by VARCHAR NOT NULL, updated_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS exposure_usage(
    budget_id VARCHAR NOT NULL, connection_id VARCHAR NOT NULL, workbook VARCHAR NOT NULL, changeset VARCHAR NOT NULL,
    amount DOUBLE PRECISION NOT NULL, at_ms BIGINT NOT NULL, state VARCHAR NOT NULL);
CREATE TABLE IF NOT EXISTS exposure_keys(
    budget_id VARCHAR NOT NULL, connection_id VARCHAR NOT NULL, changeset VARCHAR NOT NULL, key_value VARCHAR NOT NULL,
    amount DOUBLE PRECISION NOT NULL, at_ms BIGINT NOT NULL, state VARCHAR NOT NULL);
CREATE TABLE IF NOT EXISTS changeset_samples(
    workbook VARCHAR NOT NULL, changeset VARCHAR NOT NULL, digest VARCHAR NOT NULL, seed VARCHAR NOT NULL, commitment VARCHAR NOT NULL,
    commit_seq BIGINT, rule VARCHAR NOT NULL, terms VARCHAR NOT NULL, planned BIGINT NOT NULL, draw VARCHAR NOT NULL,
    marks VARCHAR NOT NULL DEFAULT '{}', created_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS trust_counters(
    space_id VARCHAR NOT NULL, workbook VARCHAR NOT NULL, table_name VARCHAR NOT NULL, column_name VARCHAR NOT NULL, writer VARCHAR NOT NULL,
    writes BIGINT NOT NULL DEFAULT 0, approved BIGINT NOT NULL DEFAULT 0, rejected BIGINT NOT NULL DEFAULT 0, reverted BIGINT NOT NULL DEFAULT 0,
    overwritten BIGINT NOT NULL DEFAULT 0, superseded BIGINT NOT NULL DEFAULT 0, updated_at BIGINT NOT NULL,
    PRIMARY KEY (workbook, table_name, column_name, writer));
CREATE TABLE IF NOT EXISTS trust_labels(
    workbook VARCHAR NOT NULL, ref_id VARCHAR NOT NULL, table_name VARCHAR NOT NULL, column_name VARCHAR NOT NULL, writer VARCHAR NOT NULL,
    outcome VARCHAR NOT NULL, at_ms BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS trust_watermarks(workbook VARCHAR PRIMARY KEY, revision BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS trust_policy(
    space_id VARCHAR PRIMARY KEY, guard VARCHAR NOT NULL, window_days BIGINT NOT NULL, min_outcomes BIGINT NOT NULL,
    updated_by VARCHAR NOT NULL, updated_at BIGINT NOT NULL);
ALTER TABLE lake_connections ADD COLUMN IF NOT EXISTS write_secret VARCHAR;
CREATE TABLE IF NOT EXISTS source_links(
    workbook VARCHAR NOT NULL, link_id VARCHAR NOT NULL, space_id VARCHAR NOT NULL, connection_id VARCHAR NOT NULL,
    writeback BOOLEAN NOT NULL DEFAULT false, writeback_by VARCHAR, writeback_at BIGINT,
    refresh_minutes BIGINT, next_refresh_at BIGINT, last_refresh_at BIGINT, last_full_at BIGINT, last_error VARCHAR,
    reconcile BOOLEAN NOT NULL DEFAULT false, PRIMARY KEY (workbook, link_id));
ALTER TABLE source_links ADD COLUMN IF NOT EXISTS isolation VARCHAR;
ALTER TABLE source_links ADD COLUMN IF NOT EXISTS drift VARCHAR;
ALTER TABLE source_links ADD COLUMN IF NOT EXISTS daily_at VARCHAR;
ALTER TABLE source_links ADD COLUMN IF NOT EXISTS time_zone VARCHAR;
ALTER TABLE source_links ADD COLUMN IF NOT EXISTS schedule_by VARCHAR;
ALTER TABLE source_links ADD COLUMN IF NOT EXISTS failures BIGINT DEFAULT 0;
ALTER TABLE source_links ADD COLUMN IF NOT EXISTS paused VARCHAR;
ALTER TABLE source_links ADD COLUMN IF NOT EXISTS last_run_at BIGINT;
CREATE TABLE IF NOT EXISTS changeset_intents(
    attempt VARCHAR PRIMARY KEY, workbook VARCHAR NOT NULL, changeset VARCHAR NOT NULL, kind VARCHAR NOT NULL,
    space_id VARCHAR, actor VARCHAR NOT NULL, digest VARCHAR, node VARCHAR NOT NULL, process BIGINT NOT NULL,
    started_at BIGINT NOT NULL, status VARCHAR NOT NULL, detail VARCHAR, receipt_seq BIGINT, settled_at BIGINT);
CREATE TABLE IF NOT EXISTS source_writebacks(
    attempt VARCHAR PRIMARY KEY, workbook VARCHAR NOT NULL, changeset VARCHAR NOT NULL, kind VARCHAR NOT NULL,
    link_id VARCHAR NOT NULL, connection_id VARCHAR NOT NULL, space_id VARCHAR NOT NULL, source_table VARCHAR NOT NULL, actor VARCHAR NOT NULL,
    rows_digest VARCHAR, source_txid VARCHAR, status VARCHAR NOT NULL, outcome VARCHAR, detail VARCHAR,
    started_at BIGINT NOT NULL, settled_at BIGINT);
ALTER TABLE trust_policy ADD COLUMN IF NOT EXISTS half_life_days BIGINT DEFAULT 0;
CREATE TABLE IF NOT EXISTS agent_runs(
    connection_id VARCHAR PRIMARY KEY, run_id VARCHAR NOT NULL, last_ms BIGINT NOT NULL, started_ms BIGINT,
    taint VARCHAR NOT NULL DEFAULT '[]');
ALTER TABLE agent_runs ADD COLUMN IF NOT EXISTS tainted_ms BIGINT;
CREATE TABLE IF NOT EXISTS agent_reads(
    connection_id VARCHAR NOT NULL, run_id VARCHAR NOT NULL, workbook VARCHAR NOT NULL, seq BIGINT NOT NULL,
    at_ms BIGINT NOT NULL, leaf VARCHAR NOT NULL, leaf_hash VARCHAR NOT NULL, bitmaps VARCHAR NOT NULL);
CREATE TABLE IF NOT EXISTS approver_decisions(
    space_id VARCHAR NOT NULL, workbook VARCHAR NOT NULL, changeset VARCHAR NOT NULL, approver VARCHAR NOT NULL,
    decision VARCHAR NOT NULL, proposer VARCHAR NOT NULL, rows BIGINT NOT NULL, created_at BIGINT NOT NULL,
    decided_at BIGINT NOT NULL, sampled BOOLEAN NOT NULL DEFAULT false, later VARCHAR);
CREATE TABLE IF NOT EXISTS lake_labels(
    connection_id VARCHAR NOT NULL, column_name VARCHAR NOT NULL, label VARCHAR NOT NULL, mask VARCHAR NOT NULL,
    updated_by VARCHAR NOT NULL, updated_at BIGINT NOT NULL, PRIMARY KEY (connection_id, column_name));
ALTER TABLE exposure_usage ADD COLUMN IF NOT EXISTS person VARCHAR;
UPDATE exposure_budgets SET connection_id = 'person:' || space_id || ':' || substr(connection_id, 8)
    WHERE connection_id LIKE 'person:%' AND connection_id NOT LIKE 'person:%:%';
UPDATE exposure_usage SET connection_id = (SELECT min(b.connection_id) FROM exposure_budgets b
        WHERE b.id = exposure_usage.budget_id AND b.connection_id = 'person:' || b.space_id || ':' || substr(exposure_usage.connection_id, 8))
    WHERE connection_id LIKE 'person:%' AND connection_id NOT LIKE 'person:%:%' AND EXISTS (SELECT 1 FROM exposure_budgets b
        WHERE b.id = exposure_usage.budget_id AND b.connection_id = 'person:' || b.space_id || ':' || substr(exposure_usage.connection_id, 8));
UPDATE exposure_keys SET connection_id = (SELECT min(b.connection_id) FROM exposure_budgets b
        WHERE b.id = exposure_keys.budget_id AND b.connection_id = 'person:' || b.space_id || ':' || substr(exposure_keys.connection_id, 8))
    WHERE connection_id LIKE 'person:%' AND connection_id NOT LIKE 'person:%:%' AND EXISTS (SELECT 1 FROM exposure_budgets b
        WHERE b.id = exposure_keys.budget_id AND b.connection_id = 'person:' || b.space_id || ':' || substr(exposure_keys.connection_id, 8));
CREATE TABLE IF NOT EXISTS assistant_keys(
    id VARCHAR PRIMARY KEY, actor VARCHAR NOT NULL, provider VARCHAR NOT NULL, secret VARCHAR NOT NULL, last4 VARCHAR NOT NULL,
    model VARCHAR NOT NULL, created_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS audit(
    seq BIGINT PRIMARY KEY, at_ms BIGINT NOT NULL, actor VARCHAR NOT NULL, action VARCHAR NOT NULL, org_id VARCHAR,
    space_id VARCHAR, workbook VARCHAR, outcome VARCHAR NOT NULL, detail VARCHAR NOT NULL);
";

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct Org {
    pub id: String,
    pub name: String,
    pub created_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct Space {
    pub id: String,
    pub org_id: String,
    pub name: String,
    pub created_at: u64,
    /// The least role that may publish: function versions and pins in the space's
    /// workbooks, and entries of its library (7.11). `editor` or `owner`.
    pub publish_role: SpaceRole,
    /// Whether Python functions may run for its workbooks (phase 8); organization admins
    /// turn it off.
    pub python: bool,
    /// The least role that decides on what agents propose here: `owner` (default) or
    /// `editor` (docs/AUTH_ARCHITECTURE.md §7.4).
    pub decide_role: SpaceRole,
    /// Whether the person an agent acts for may approve that agent's proposals (off by
    /// default: separation of duties; owners turn it on, audited).
    pub allow_self_approval: bool,
    /// Whether the public receipt page (`/verify/r/<hash>`) names the workbook, its tables
    /// and the approval rule (off by default; owners turn it on, audited).
    pub public_receipt_names: bool,
}

impl Space {
    /// Whether `role` may do `cap` here: publication follows the space's own setting.
    pub fn allows(&self, role: SpaceRole, cap: super::Cap) -> bool {
        match cap {
            super::Cap::Publish => role >= self.publish_role.max(SpaceRole::Editor),
            super::Cap::Decide => role >= self.decide_role.max(SpaceRole::Editor),
            _ => role.allows(cap),
        }
    }
}

fn space_row(r: &duckdb::Row) -> duckdb::Result<Space> {
    let publish: String = r.get(4)?;
    Ok(Space {
        id: r.get(0)?,
        org_id: r.get(1)?,
        name: r.get(2)?,
        created_at: r.get::<_, i64>(3)? as u64,
        publish_role: SpaceRole::parse(&publish).unwrap_or(SpaceRole::Editor),
        python: r.get::<_, Option<bool>>(5)?.unwrap_or(true),
        decide_role: r.get::<_, Option<String>>(6)?.and_then(|s| SpaceRole::parse(&s)).unwrap_or(SpaceRole::Owner),
        allow_self_approval: r.get::<_, Option<bool>>(7)?.unwrap_or(false),
        public_receipt_names: r.get::<_, Option<bool>>(8)?.unwrap_or(false),
    })
}

/// A user as stored; [`User::public`] is what clients see.
#[derive(Debug, Clone)]
pub struct User {
    pub id: String,
    pub email: String,
    pub name: String,
    pub password_hash: Option<String>,
    pub oidc_issuer: Option<String>,
    pub oidc_subject: Option<String>,
    /// Identity-provider groups from the last sign-in.
    pub groups: Vec<String>,
    pub instance_admin: bool,
    pub disabled: bool,
    pub created_at: u64,
    pub last_login: Option<u64>,
}

/// What clients may see of a user (never hashes or identity-provider subjects).
#[derive(Debug, Clone, Serialize, TS)]
pub struct PublicUser {
    pub id: String,
    pub email: String,
    pub name: String,
    pub instance_admin: bool,
    pub disabled: bool,
    /// `password`, `sso` or both.
    pub sign_in: Vec<String>,
    pub groups: Vec<String>,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_login: Option<u64>,
}

impl User {
    pub fn public(&self) -> PublicUser {
        let mut sign_in = Vec::new();
        if self.password_hash.is_some() {
            sign_in.push("password".to_string());
        }
        if self.oidc_subject.is_some() {
            sign_in.push("sso".to_string());
        }
        PublicUser {
            id: self.id.clone(),
            email: self.email.clone(),
            name: self.name.clone(),
            instance_admin: self.instance_admin,
            disabled: self.disabled,
            sign_in,
            groups: self.groups.clone(),
            last_login: self.last_login,
        }
    }
}

/// A member of an organization.
#[derive(Debug, Clone, Serialize, TS)]
pub struct OrgMember {
    pub user: PublicUser,
    pub role: OrgRole,
}

/// Who a space membership is for: a user (by id) or an identity-provider group (by name).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum MemberKind {
    User,
    Group,
}

impl MemberKind {
    fn as_str(self) -> &'static str {
        match self {
            MemberKind::User => "user",
            MemberKind::Group => "group",
        }
    }

    fn parse(s: &str) -> MemberKind {
        if s == "group" { MemberKind::Group } else { MemberKind::User }
    }
}

#[derive(Debug, Clone, Serialize, TS)]
pub struct SpaceMember {
    pub kind: MemberKind,
    /// User id or group name.
    pub principal: String,
    pub role: SpaceRole,
    /// For a user: their email and name.
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<PublicUser>,
}

#[derive(Debug, Clone)]
pub struct Session {
    pub user_id: String,
    pub created_at: u64,
    pub expires_at: u64,
    /// Shown in the device list; never a credential.
    pub id: String,
    /// When the person last proved who they are (sign-in or re-authentication).
    pub auth_time: u64,
    /// How: `password`, `sso`.
    pub amr: String,
    /// Last request, written at most every [`TOUCH_MS`].
    pub last_seen: u64,
    pub ua_label: Option<String>,
}

/// A session as the device list shows it.
#[derive(Debug, Clone, Serialize, TS)]
pub struct SessionListing {
    pub id: String,
    pub created_at: u64,
    pub expires_at: u64,
    pub auth_time: u64,
    pub last_seen: u64,
    pub amr: String,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ua_label: Option<String>,
    /// The session this listing was asked from.
    pub current: bool,
}

/// `last_seen` is written at most this often per session.
pub const TOUCH_MS: u64 = 5 * 60 * 1000;

/// A service token as listed (never its secret).
#[derive(Debug, Clone, Serialize, TS)]
pub struct Token {
    pub id: String,
    pub name: String,
    pub space_id: String,
    pub role: SpaceRole,
    pub created_by: String,
    pub created_at: u64,
    pub expires_at: u64,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<u64>,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used: Option<u64>,
    /// The person who made it is disabled: the token is refused until they are enabled again.
    pub creator_disabled: bool,
}

#[derive(Debug, Clone, Serialize, TS)]
pub struct Invite {
    pub id: String,
    pub org_id: String,
    pub email: String,
    pub org_role: OrgRole,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space_role: Option<SpaceRole>,
    pub created_by: String,
    pub created_at: u64,
    pub expires_at: u64,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted_at: Option<u64>,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, TS)]
pub struct AuditEvent {
    pub seq: u64,
    pub at: u64,
    /// `user:<id>`, `token:<id>`, `local` or `system`.
    pub actor: String,
    pub action: String,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workbook: Option<String>,
    /// `ok` or `denied`.
    pub outcome: String,
    #[ts(type = "Record<string, unknown>")]
    pub detail: serde_json::Value,
}

/// An audit record to append.
#[derive(Debug, Clone, Default)]
pub struct Audit<'a> {
    pub actor: &'a str,
    pub action: &'a str,
    pub org_id: Option<&'a str>,
    pub space_id: Option<&'a str>,
    pub workbook: Option<&'a str>,
    pub denied: bool,
    pub detail: serde_json::Value,
}

/// An audit record owned for writing later (see [`super::Auth::record`]).
#[derive(Debug, Clone, Default)]
pub struct AuditRecord {
    pub actor: String,
    pub action: String,
    pub org_id: Option<String>,
    pub space_id: Option<String>,
    pub workbook: Option<String>,
    pub at_ms: u64,
    pub detail: serde_json::Value,
}

pub struct Store {
    conn: Mutex<Connection>,
    pub(super) pepper: alephgrid_auth::Pepper,
    /// The `enc` key (HKDF from the master key) and its version: seals secrets the server must
    /// read back, such as lake connection credentials (docs/AUTH_ARCHITECTURE.md §11.2).
    pub(super) seal: std::sync::RwLock<(u32, zeroize::Zeroizing<[u8; 32]>)>,
    /// The `mac` key and its version: OIDC flow cookies and other short-lived signed state.
    /// Rotating it ends flows in progress only (§11.4).
    pub(super) mac: std::sync::RwLock<(u32, zeroize::Zeroizing<[u8; 32]>)>,
    /// Where the master key comes from, to derive new versions on rotation.
    pub(super) provider: Box<dyn alephgrid_auth::KeyProvider>,
}

/// A Postgres connection string whose sessions put `schema` first on the search path.
pub fn with_search_path(url: &str, schema: &str) -> String {
    if url.starts_with("postgres://") || url.starts_with("postgresql://") {
        let sep = if url.contains('?') { '&' } else { '?' };
        format!("{url}{sep}options=-csearch_path%3D{schema}")
    } else {
        format!("{url} options='-csearch_path={schema}'")
    }
}

/// Whether an error is a uniqueness conflict (DuckDB, or Postgres through it).
pub fn is_conflict(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    m.contains("duplicate key") || m.contains("constraint error") || m.contains("unique constraint") || m.contains("could not serialize") || m.contains("violates")
}

fn user_row(r: &duckdb::Row) -> duckdb::Result<User> {
    let groups: String = r.get(6)?;
    Ok(User {
        id: r.get(0)?,
        email: r.get(1)?,
        name: r.get(2)?,
        password_hash: r.get(3)?,
        oidc_issuer: r.get(4)?,
        oidc_subject: r.get(5)?,
        groups: serde_json::from_str(&groups).unwrap_or_default(),
        instance_admin: r.get(7)?,
        disabled: r.get(8)?,
        created_at: r.get::<_, i64>(9)? as u64,
        last_login: r.get::<_, Option<i64>>(10)?.map(|v| v as u64),
    })
}

const USER_COLS: &str = "id, email, name, password_hash, oidc_issuer, oidc_subject, groups, instance_admin, disabled, created_at, last_login";

fn token_row(r: &duckdb::Row) -> duckdb::Result<Token> {
    Ok(Token {
        id: r.get(0)?,
        name: r.get(1)?,
        space_id: r.get(2)?,
        role: SpaceRole::parse(&r.get::<_, String>(3)?).unwrap_or(SpaceRole::Viewer),
        created_by: r.get(4)?,
        created_at: r.get::<_, i64>(5)? as u64,
        expires_at: r.get::<_, i64>(6)? as u64,
        revoked_at: r.get::<_, Option<i64>>(7)?.map(|v| v as u64),
        last_used: r.get::<_, Option<i64>>(8)?.map(|v| v as u64),
        creator_disabled: r.get(9)?,
    })
}

const TOKEN_COLS: &str = "id, name, space_id, role, created_by, created_at, expires_at, revoked_at, last_used, \
    created_by IN (SELECT 'user:' || u.id FROM users u WHERE u.disabled) AS creator_disabled";
/// Longest `signin_throttle` key kept as written, in bytes; a longer one is kept as its hash.
const MAX_THROTTLE_KEY: usize = 300;
/// Emails counted at once at most. Each costs its sender a password check, so this is reached
/// only under attack; the ones with the fewest failures make room.
const MAX_THROTTLED: usize = 50_000;

/// The key of a `signin_throttle` row, of bounded length.
fn throttle_key(key: &str) -> std::borrow::Cow<'_, str> {
    if key.len() <= MAX_THROTTLE_KEY {
        return key.into();
    }
    use sha2::Digest;
    format!("sha256:{}", alephgrid_auth::hex(&sha2::Sha256::digest(key.as_bytes()))).into()
}

/// A sign-in attempt refused by the throttle.
#[derive(Debug, PartialEq, Eq)]
pub struct Throttled {
    /// Milliseconds left.
    pub left_ms: u64,
    /// The first refusal since the limit was reached (the one the audit log records).
    pub first: bool,
}

fn invite_row(r: &duckdb::Row) -> duckdb::Result<Invite> {
    Ok(Invite {
        id: r.get(0)?,
        org_id: r.get(1)?,
        email: r.get(2)?,
        org_role: OrgRole::parse(&r.get::<_, String>(3)?).unwrap_or(OrgRole::Member),
        space_id: r.get(4)?,
        space_role: r.get::<_, Option<String>>(5)?.and_then(|s| SpaceRole::parse(&s)),
        created_by: r.get(6)?,
        created_at: r.get::<_, i64>(7)? as u64,
        expires_at: r.get::<_, i64>(8)? as u64,
        accepted_at: r.get::<_, Option<i64>>(9)?.map(|v| v as u64),
        revoked_at: r.get::<_, Option<i64>>(10)?.map(|v| v as u64),
    })
}

const INVITE_COLS: &str = "id, org_id, email, org_role, space_id, space_role, created_by, created_at, expires_at, accepted_at, revoked_at";

/// Commit or roll back the transaction `r` ran in.
fn finish<T>(c: &Connection, r: Result<T>) -> Result<T> {
    match r {
        Ok(v) => match c.execute_batch("COMMIT;") {
            Ok(()) => Ok(v),
            Err(e) => {
                let _ = c.execute_batch("ROLLBACK;");
                Err(e.into())
            }
        },
        Err(e) => {
            let _ = c.execute_batch("ROLLBACK;");
            Err(e)
        }
    }
}

/// A consistent copy of the database `conn` holds into the new file `path`.
fn copy_database(conn: &Connection, path: &Path) -> Result<()> {
    if path.exists() {
        bail!("{} already exists", path.display());
    }
    let target = lit(&path.to_string_lossy());
    let db: String = conn.query_row("SELECT current_database()", [], |r| r.get(0))?;
    let copy = (|| -> Result<()> {
        conn.execute_batch(&format!("ATTACH {target} AS ag_backup;"))?;
        conn.execute_batch("BEGIN TRANSACTION;")?;
        let r = conn.execute_batch(&format!("COPY FROM DATABASE {} TO ag_backup;", ident(&db))).map_err(anyhow::Error::from);
        finish(conn, r)
    })();
    let _ = conn.execute_batch("DETACH ag_backup;");
    copy
}

/// Bring the control database at `path` from schema `from` to [`SCHEMA`]: keep a copy of the
/// file first, then run each step in its own transaction and record the new version.
fn migrate(conn: &Connection, path: &Path, from: u32, pepper: &alephgrid_auth::Pepper) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "control.duckdb".into());
    let mut copy = dir.join(format!("{name}.schema{from}.bak"));
    if copy.exists() {
        copy = dir.join(format!("{name}.schema{from}.{}.bak", now_ms()));
    }
    copy_database(conn, &copy).with_context(|| format!("keeping a copy of the control database before migrating it ({})", copy.display()))?;
    tracing::info!("migrating the control database from schema {from} to {SCHEMA}; the old file is kept as {}", copy.display());
    for step in from..SCHEMA {
        conn.execute_batch("BEGIN TRANSACTION;")?;
        let r = match step {
            1 => rehash_secrets(conn, pepper),
            _ => Err(anyhow::anyhow!("no migration from control database schema {step}")),
        }
        .and_then(|()| Store::set_setting(conn, "schema", &(step + 1).to_string()));
        finish(conn, r).with_context(|| format!("migrating the control database from schema {step} to {}", step + 1))?;
    }
    Ok(())
}

/// Schema 1 → 2: every stored secret hash, a plain SHA-256, becomes the keyed hash of the same
/// secret, so sessions, tokens, agent connections and invitations keep working. A value that
/// is not a SHA-256 is left as it is; it can never verify under a keyed hash.
fn rehash_secrets(c: &Connection, pepper: &alephgrid_auth::Pepper) -> Result<()> {
    // Sessions are keyed by their hash: replace the rows rather than update the key.
    let mut s = c.prepare("SELECT hash, user_id, created_at, expires_at, via FROM sessions")?;
    let sessions: Vec<(String, String, i64, i64, String)> = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.collect::<duckdb::Result<_>>()?;
    c.execute("DELETE FROM sessions", [])?;
    // The upgrade counts as use (a session left with no `last_seen` would look idle since
    // 1970 and end at once); the sign-in time and method carry over.
    let now = now_ms() as i64;
    for (hash, user, created, expires, via) in sessions {
        if let Some(h) = pepper.rehash(&hash) {
            c.execute(
                "INSERT INTO sessions(hash, user_id, created_at, expires_at, via, id, last_seen, auth_time, amr) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![h, user, created, expires, via, super::random_id(), now, created, via],
            )?;
        }
    }
    for table in ["agent_connections", "tokens", "invites"] {
        let mut s = c.prepare(&format!("SELECT id, hash FROM {table}"))?;
        let rows: Vec<(String, String)> = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<duckdb::Result<_>>()?;
        for (id, hash) in rows {
            if let Some(h) = pepper.rehash(&hash) {
                c.execute(&format!("UPDATE {table} SET hash = ? WHERE id = ?"), params![h, id])?;
            }
        }
    }
    Store::set_setting(c, "auth.pepper_version", &pepper.version().to_string())?;
    Store::set_setting(c, "auth.pepper_fingerprint", &pepper.fingerprint())?;
    Ok(())
}

impl Store {
    /// Open the control database at `<data dir>/.control/control.duckdb`, with the master key
    /// in its default place (`.control/keys/master.key`, made at first start).
    pub fn open(path: &Path) -> Result<Store> {
        Store::open_keyed(path, &[], &alephgrid_auth::KeySource::Default)
    }

    /// [`Store::open`] with the master key from `key`, also allowing backups into `extra`
    /// directories. A control database
    /// may come from a backup archive someone else made, so, like a workbook, it is opened
    /// with the engine locked down before anything in it is read: no extensions, and files
    /// only in its own directory and the data directory's `.backups`.
    pub fn open_keyed(path: &Path, extra: &[PathBuf], key: &alephgrid_auth::KeySource) -> Result<Store> {
        let dir = path.parent().unwrap_or(Path::new("."));
        let mut allowed = vec![dir.to_path_buf()];
        if let Some(data_dir) = dir.parent() {
            allowed.push(data_dir.join(".backups"));
        }
        allowed.extend(extra.iter().cloned());
        let lock = alephgrid_core::storage::Lockdown { allowed, settings: Vec::new() };
        let conn = alephgrid_core::storage::connect_locked(path, &lock).with_context(|| format!("opening the control database {}", path.display()))?;
        conn.execute_batch("SET memory_limit = '128MB'; SET threads = 1;")?;
        conn.execute_batch(DDL)?;
        conn.execute_batch(crate::integrations::DDL)?;
        Store::finish_open(conn, path, dir, key)
    }

    /// The control database shared by the nodes of a cluster (backlog E11.1.3, checklist
    /// 11.02): a PostgreSQL database attached through DuckDB's `postgres` extension, so every
    /// statement here runs against it unchanged. `url` is a libpq connection string or URI;
    /// `control_dir` still holds this node's keys. Every node must use the same master key.
    /// `schema`: a Postgres schema of its own (a realm's, EA.8), made when missing; `None` is
    /// the default realm's, the database's `public` schema.
    pub fn open_shared(url: &str, schema: Option<&str>, control_dir: &Path, extensions: Option<&Path>, key: &alephgrid_auth::KeySource) -> Result<Store> {
        let conn = Connection::open_in_memory().context("starting the control database engine")?;
        conn.execute_batch("SET memory_limit = '256MB'; SET threads = 2; SET autoinstall_known_extensions = false; SET autoload_known_extensions = false; SET allow_community_extensions = false; SET allow_unsigned_extensions = false;")?;
        if let Some(dir) = extensions {
            conn.execute_batch(&format!("SET extension_directory = {};", lit(&dir.to_string_lossy())))?;
        }
        conn.execute_batch("LOAD postgres;").context("the postgres extension is not installed: run `alephgrid extensions install` (it installs postgres with the lake extensions)")?;
        let url = match schema {
            Some(name) => {
                if !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') || name.is_empty() {
                    bail!("a control database schema is lower-case letters, digits and underscores");
                }
                // Make the schema, then connect with it first on the search path, so DDL and
                // every statement land there.
                conn.execute_batch(&format!("ATTACH {} AS ctl_base (TYPE postgres);", lit(url))).context("connecting to the shared control database")?;
                conn.execute(&format!("CALL postgres_execute('ctl_base', {})", lit(&format!("CREATE SCHEMA IF NOT EXISTS {name}"))), [])?;
                conn.execute_batch("DETACH ctl_base;")?;
                with_search_path(url, name)
            }
            None => url.to_string(),
        };
        let attach = match schema {
            Some(name) => format!("ATTACH {} AS ctl (TYPE postgres, SCHEMA {});", lit(&url), lit(name)),
            None => format!("ATTACH {} AS ctl (TYPE postgres);", lit(&url)),
        };
        conn.execute_batch(&attach).context("connecting to the shared control database")?;
        conn.execute_batch("USE ctl; SET pg_experimental_filter_pushdown = true;")?;
        // DDL runs natively in Postgres (it understands IF NOT EXISTS on columns), then the
        // engine forgets what it knew of the schema.
        for stmt in DDL.split(';').chain(crate::integrations::DDL.split(';')).map(str::trim).filter(|s| !s.is_empty()) {
            conn.execute(&format!("CALL postgres_execute('ctl', {})", lit(stmt)), []).with_context(|| format!("preparing the shared control database: {}", stmt.lines().next().unwrap_or("")))?;
        }
        conn.execute_batch("CALL pg_clear_cache();")?;
        Store::finish_open(conn, &control_dir.join("control.duckdb"), control_dir, key)
    }

    fn finish_open(conn: Connection, path: &Path, dir: &Path, key: &alephgrid_auth::KeySource) -> Result<Store> {
        let get = |key: &str| -> Result<Option<String>> { Ok(conn.query_row("SELECT value FROM settings WHERE key = ?", params![key], |r| r.get(0)).optional()?) };
        let version = match get("schema")?.as_deref().map(str::parse::<u32>) {
            None => None,
            Some(Ok(v)) if v > SCHEMA => bail!("the control database has schema {v}, newer than this server understands ({SCHEMA}); upgrade Alephgrid"),
            Some(Ok(v)) if v >= 1 => Some(v),
            Some(v) => bail!("unexpected control database schema {v:?}"),
        };
        let pepper_version = match get("auth.pepper_version")? {
            Some(v) => v.parse().map_err(|_| anyhow::anyhow!("unexpected auth.pepper_version {v:?}"))?,
            None => PEPPER_VERSION,
        };
        let provider = key.provider(dir)?;
        super::keys::finish_pending_rotation(&conn, provider.as_ref())?;
        let master = provider.master().context("loading the master key")?;
        let pepper = alephgrid_auth::Pepper::from_master(&master, pepper_version);
        let version_of = |key: &str| -> Result<u32> {
            Ok(match get(key)? {
                Some(v) => v.parse().map_err(|_| anyhow::anyhow!("unexpected {key} {v:?}"))?,
                None => 1,
            })
        };
        let enc_version = version_of("auth.enc_version")?;
        let mac_version = version_of("auth.mac_version")?;
        let seal = alephgrid_auth::derive(&master, "enc", enc_version);
        let mac = alephgrid_auth::derive(&master, "mac", mac_version);
        drop(master);
        match version {
            None => {
                let c = &conn;
                c.execute_batch("BEGIN TRANSACTION;")?;
                let r = (|| -> Result<()> {
                    Store::set_setting(c, "schema", &SCHEMA.to_string())?;
                    Store::set_setting(c, "auth.pepper_version", &pepper.version().to_string())?;
                    Store::set_setting(c, "auth.pepper_fingerprint", &pepper.fingerprint())?;
                    Ok(())
                })();
                finish(c, r)?;
            }
            Some(v) => {
                if v < SCHEMA {
                    migrate(&conn, path, v, &pepper)?;
                }
                if get("auth.pepper_fingerprint")?.as_deref() != Some(pepper.fingerprint().as_str()) {
                    tracing::warn!(
                        "the control database's secrets were hashed under another master key (key from {}); every session, service token, agent connection and invitation made before no longer works. Restore .control/keys/master.key, or pass --master-key-file, to keep them",
                        provider.id()
                    );
                }
            }
        }
        // No user SQL ever runs here; queries are fixed statements with bound parameters.
        Ok(Store {
            conn: Mutex::new(conn),
            pepper,
            seal: std::sync::RwLock::new((enc_version, seal)),
            mac: std::sync::RwLock::new((mac_version, mac)),
            provider,
        })
    }

    /// Encrypt a secret for storage: AES-256-GCM under the `enc` key, a random nonce, and
    /// `purpose` as associated data (so a value sealed for one purpose never opens as another).
    /// Hex of nonce and ciphertext.
    pub fn seal(&self, purpose: &str, plaintext: &[u8]) -> Result<String> {
        use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
        let seal = self.seal.read().unwrap();
        let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &seal.1[..]).map_err(|_| anyhow::anyhow!("sealing key"))?);
        let mut nonce = [0u8; 12];
        getrandom::fill(&mut nonce).map_err(|e| anyhow::anyhow!("random source: {e}"))?;
        let mut data = plaintext.to_vec();
        key.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(purpose.as_bytes()), &mut data).map_err(|_| anyhow::anyhow!("sealing failed"))?;
        Ok(format!("v{}:{}{}", seal.0, alephgrid_auth::hex(&nonce), alephgrid_auth::hex(&data)))
    }

    /// Decrypt what [`Store::seal`] made for the same `purpose`.
    pub fn unseal(&self, purpose: &str, sealed: &str) -> Result<zeroize::Zeroizing<Vec<u8>>> {
        use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
        let seal = self.seal.read().unwrap();
        let raw = sealed.strip_prefix(&format!("v{}:", seal.0)).and_then(alephgrid_auth::unhex).filter(|b| b.len() > 12 + 16).ok_or_else(|| anyhow::anyhow!("not a sealed value of the current key"))?;
        let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &seal.1[..]).map_err(|_| anyhow::anyhow!("sealing key"))?);
        let mut nonce = [0u8; 12];
        nonce.copy_from_slice(&raw[..12]);
        let mut data = raw[12..].to_vec();
        let plain = key
            .open_in_place(Nonce::assume_unique_for_key(nonce), Aad::from(purpose.as_bytes()), &mut data)
            .map_err(|_| anyhow::anyhow!("the stored secret cannot be opened (another master key?); enter it again"))?;
        Ok(zeroize::Zeroizing::new(plain.to_vec()))
    }

    /// The stored form of a secret: its keyed hash under the pepper.
    pub fn hash(&self, secret: &str) -> String {
        self.pepper.hash(secret)
    }

    /// Whether `secret` matches a stored hash, in constant time.
    pub fn verify(&self, secret: &str, stored: &str) -> bool {
        self.pepper.verify(secret, stored)
    }

    /// [`Store::txn`], tried again (up to five times) when it fails on a uniqueness conflict:
    /// with a shared control database, two nodes may take the same next sequence number of
    /// the audit log or the receipt ledger at once.
    pub fn txn_retry<T>(&self, f: impl Fn(&Connection) -> Result<T>) -> Result<T> {
        let mut tries = 0;
        loop {
            match self.txn(&f) {
                Err(e) if tries < 4 && is_conflict(&format!("{e:#}")) => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(5 << tries));
                }
                other => return other,
            }
        }
    }

    /// Run `f` in one transaction.
    pub fn txn<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch("BEGIN TRANSACTION;")?;
        match f(&conn) {
            Ok(v) => match conn.execute_batch("COMMIT;") {
                Ok(()) => Ok(v),
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK;");
                    Err(e.into())
                }
            },
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK;");
                Err(e)
            }
        }
    }

    /// Record that `key` was used in `scope` until `until_ms`; false when it already was.
    /// The replay sets of key-client assertions and DPoP proofs live here, so every node
    /// sharing this database refuses a second use (backlog E11.1.4).
    pub fn use_once(&self, scope: &str, key: &str, until_ms: u64) -> Result<bool> {
        self.txn(|c| {
            let now = now_ms() as i64;
            c.execute("DELETE FROM used_once WHERE scope = ? AND until_ms < ?", params![scope, now])?;
            let fresh = c.execute(
                "INSERT INTO used_once (scope, key, until_ms) SELECT ?, ?, ? WHERE NOT EXISTS (SELECT 1 FROM used_once WHERE scope = ? AND key = ?)",
                params![scope, key, until_ms as i64, scope, key],
            );
            match fresh {
                Ok(n) => Ok(n == 1),
                // Another node inserted it at the same moment (shared control database).
                Err(e) if is_conflict(&e.to_string()) => Ok(false),
                Err(e) => Err(e.into()),
            }
        })
    }

    // ------------------------------------------------------- workbook placement

    /// Record that a workbook's files live on `node` (cluster mode with a shared control
    /// database; checklist 11.03: one authoritative node per workbook).
    pub fn place(&self, workbook: &str, node: &str) -> Result<()> {
        self.txn_retry(|c| {
            let now = now_ms() as i64;
            if c.execute("UPDATE workbook_placement SET node = ?, updated_at = ? WHERE workbook_id = ?", params![node, now, workbook])? == 0 {
                c.execute("INSERT INTO workbook_placement VALUES (?, ?, ?)", params![workbook, node, now])?;
            }
            Ok(())
        })
    }

    /// The node a workbook lives on, if recorded.
    pub fn placement(&self, workbook: &str) -> Result<Option<String>> {
        self.read(|c| Ok(c.query_row("SELECT node FROM workbook_placement WHERE workbook_id = ?", params![workbook], |r| r.get(0)).optional()?))
    }

    /// Forget a workbook's placement, if it is still on `node`.
    pub fn unplace(&self, workbook: &str, node: &str) -> Result<()> {
        self.txn(|c| {
            c.execute("DELETE FROM workbook_placement WHERE workbook_id = ? AND node = ?", params![workbook, node])?;
            Ok(())
        })
    }

    fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        f(&self.conn.lock().unwrap())
    }

    /// A consistent copy of the whole database into a new file (backups).
    pub fn backup_to(&self, path: &Path) -> Result<()> {
        copy_database(&self.conn.lock().unwrap(), path)
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        self.read(|c| Ok(c.query_row("SELECT value FROM settings WHERE key = ?", params![key], |r| r.get(0)).optional()?))
    }

    pub fn set_setting(c: &Connection, key: &str, value: &str) -> Result<()> {
        // Portable upsert (DuckDB and a shared Postgres control database alike).
        if c.execute("UPDATE settings SET value = ? WHERE key = ?", params![value, key])? == 0 {
            c.execute("INSERT INTO settings VALUES (?, ?)", params![key, value])?;
        }
        Ok(())
    }

    // ------------------------------------------------------------------ orgs

    pub fn create_org(c: &Connection, id: &str, name: &str) -> Result<Org> {
        let org = Org { id: id.to_string(), name: name.to_string(), created_at: now_ms() };
        c.execute("INSERT INTO orgs (id, name, created_at) VALUES (?, ?, ?)", params![org.id, org.name, org.created_at as i64])?;
        Ok(org)
    }

    pub fn orgs(&self) -> Result<Vec<Org>> {
        self.read(|c| {
            let mut s = c.prepare("SELECT id, name, created_at FROM orgs WHERE realm_id = 'default' ORDER BY created_at, id")?;
            let rows = s.query_map([], |r| Ok(Org { id: r.get(0)?, name: r.get(1)?, created_at: r.get::<_, i64>(2)? as u64 }))?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        })
    }

    pub fn org(&self, id: &str) -> Result<Option<Org>> {
        Ok(self.orgs()?.into_iter().find(|o| o.id == id))
    }

    pub fn rename_org(&self, id: &str, name: &str) -> Result<()> {
        self.txn(|c| {
            if c.execute("UPDATE orgs SET name = ? WHERE realm_id = 'default' AND id = ?", params![name, id])? == 0 {
                bail!("organization not found");
            }
            Ok(())
        })
    }

    // ----------------------------------------------------------------- users

    pub fn user(&self, id: &str) -> Result<Option<User>> {
        self.read(|c| Ok(c.query_row(&format!("SELECT {USER_COLS} FROM users WHERE realm_id = 'default' AND id = ?"), params![id], user_row).optional()?))
    }

    pub fn user_by_email(&self, email: &str) -> Result<Option<User>> {
        self.read(|c| Self::user_by_email_in(c, email))
    }

    pub fn user_by_email_in(c: &Connection, email: &str) -> Result<Option<User>> {
        Ok(c.query_row(&format!("SELECT {USER_COLS} FROM users WHERE realm_id = 'default' AND email = ?"), params![email.to_lowercase()], user_row).optional()?)
    }

    pub fn user_by_oidc(&self, issuer: &str, subject: &str) -> Result<Option<User>> {
        self.read(|c| {
            Ok(c.query_row(&format!("SELECT {USER_COLS} FROM users WHERE realm_id = 'default' AND oidc_issuer = ? AND oidc_subject = ?"), params![issuer, subject], user_row)
                .optional()?)
        })
    }

    pub fn user_count(&self) -> Result<u64> {
        self.read(|c| Ok(c.query_row("SELECT count(*) FROM users WHERE realm_id = 'default'", [], |r| r.get::<_, i64>(0))? as u64))
    }

    /// Create a user. Emails are unique (case-insensitively); so are identity-provider
    /// subjects per issuer.
    #[allow(clippy::too_many_arguments)]
    pub fn create_user(
        c: &Connection,
        id: &str,
        email: &str,
        name: &str,
        password_hash: Option<&str>,
        oidc: Option<(&str, &str)>,
        groups: &[String],
        instance_admin: bool,
    ) -> Result<User> {
        let email = email.trim().to_lowercase();
        if Self::user_by_email_in(c, &email)?.is_some() {
            bail!("a user with the email {email} already exists");
        }
        if let Some((iss, sub)) = oidc {
            let n: i64 = c.query_row("SELECT count(*) FROM users WHERE realm_id = 'default' AND oidc_issuer = ? AND oidc_subject = ?", params![iss, sub], |r| r.get(0))?;
            if n > 0 {
                bail!("this identity-provider account is already linked to a user");
            }
        }
        let t = now_ms();
        c.execute(
            "INSERT INTO users (id, email, name, password_hash, oidc_issuer, oidc_subject, groups, instance_admin, disabled, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, false, ?)",
            params![id, email, name, password_hash, oidc.map(|o| o.0), oidc.map(|o| o.1), serde_json::to_string(groups)?, instance_admin, t as i64],
        )?;
        Ok(User {
            id: id.to_string(),
            email,
            name: name.to_string(),
            password_hash: password_hash.map(str::to_string),
            oidc_issuer: oidc.map(|o| o.0.to_string()),
            oidc_subject: oidc.map(|o| o.1.to_string()),
            groups: groups.to_vec(),
            instance_admin,
            disabled: false,
            created_at: t,
            last_login: None,
        })
    }

    /// Record a sign-in: time, and for an identity-provider sign-in the groups it carried.
    pub fn record_login(&self, user: &str, groups: Option<&[String]>) -> Result<()> {
        self.txn(|c| {
            c.execute("UPDATE users SET last_login = ? WHERE realm_id = 'default' AND id = ?", params![now_ms() as i64, user])?;
            if let Some(g) = groups {
                // People provisioned by SCIM keep the groups SCIM gives them.
                c.execute("UPDATE users SET groups = ? WHERE realm_id = 'default' AND id = ? AND NOT coalesce(scim_managed, false)", params![serde_json::to_string(g)?, user])?;
            }
            Ok(())
        })
    }

    pub fn set_password(&self, user: &str, hash: &str) -> Result<()> {
        self.txn(|c| {
            c.execute("UPDATE users SET password_hash = ? WHERE realm_id = 'default' AND id = ?", params![hash, user])?;
            Ok(())
        })
    }

    pub fn set_user_name(&self, user: &str, name: &str) -> Result<()> {
        self.txn(|c| {
            c.execute("UPDATE users SET name = ? WHERE realm_id = 'default' AND id = ?", params![name, user])?;
            Ok(())
        })
    }

    /// Disable or re-enable a user; disabling also ends their sessions and forgets their
    /// assistant's key. The service tokens they made are refused while they are disabled
    /// (`Token::creator_disabled`).
    pub fn set_disabled(&self, user: &str, disabled: bool) -> Result<()> {
        self.txn(|c| {
            if c.execute("UPDATE users SET disabled = ? WHERE realm_id = 'default' AND id = ?", params![disabled, user])? == 0 {
                bail!("user not found");
            }
            if disabled {
                c.execute("DELETE FROM sessions WHERE realm_id = 'default' AND user_id = ?", params![user])?;
                c.execute("DELETE FROM assistant_keys WHERE actor = ?", params![format!("user:{user}")])?;
            }
            Ok(())
        })
    }

    // ----------------------------------------------------------- org members

    pub fn org_role(&self, org: &str, user: &str) -> Result<Option<OrgRole>> {
        self.read(|c| Self::org_role_in(c, org, user))
    }

    fn org_role_in(c: &Connection, org: &str, user: &str) -> Result<Option<OrgRole>> {
        let r: Option<String> = c.query_row("SELECT role FROM org_members WHERE org_id = ? AND user_id = ?", params![org, user], |r| r.get(0)).optional()?;
        Ok(r.and_then(|r| OrgRole::parse(&r)))
    }

    /// Whether `user` has any row in `org`'s members.
    pub fn is_org_member(c: &Connection, org: &str, user: &str) -> Result<bool> {
        let n: i64 = c.query_row("SELECT count(*) FROM org_members WHERE org_id = ? AND user_id = ?", params![org, user], |r| r.get(0))?;
        Ok(n > 0)
    }

    pub fn set_org_role(c: &Connection, org: &str, user: &str, role: OrgRole) -> Result<()> {
        if c.execute("UPDATE org_members SET role = ? WHERE org_id = ? AND user_id = ?", params![role.as_str(), org, user])? == 0 {
            c.execute("INSERT INTO org_members VALUES (?, ?, ?)", params![org, user, role.as_str()])?;
        }
        Ok(())
    }

    /// Change a member's role. The last admin of an organization cannot be demoted.
    pub fn change_org_role(&self, org: &str, user: &str, role: OrgRole) -> Result<()> {
        self.txn(|c| {
            if Self::org_role_in(c, org, user)?.is_none() {
                bail!("that user is not a member of this organization");
            }
            if role != OrgRole::Admin {
                Self::keep_an_admin(c, org, user)?;
            }
            Self::set_org_role(c, org, user, role)
        })
    }

    fn keep_an_admin(c: &Connection, org: &str, leaving: &str) -> Result<()> {
        let others: i64 = c.query_row(
            "SELECT count(*) FROM org_members m JOIN users u ON u.id = m.user_id AND u.realm_id = 'default' WHERE m.org_id = ? AND m.role = 'admin' AND m.user_id <> ? AND NOT u.disabled",
            params![org, leaving],
            |r| r.get(0),
        )?;
        let is_admin = Self::org_role_in(c, org, leaving)? == Some(OrgRole::Admin);
        if is_admin && others == 0 {
            bail!("an organization needs at least one admin; make someone else an admin first");
        }
        Ok(())
    }

    /// Remove a user from an organization, with their memberships of its spaces.
    pub fn remove_org_member(&self, org: &str, user: &str) -> Result<()> {
        self.txn(|c| {
            Self::keep_an_admin(c, org, user)?;
            c.execute("DELETE FROM org_members WHERE org_id = ? AND user_id = ?", params![org, user])?;
            c.execute(
                "DELETE FROM space_members WHERE kind = 'user' AND principal = ? AND space_id IN (SELECT id FROM spaces WHERE org_id = ?)",
                params![user, org],
            )?;
            Ok(())
        })
    }

    pub fn org_members(&self, org: &str) -> Result<Vec<OrgMember>> {
        self.read(|c| {
            let cols = USER_COLS.split(", ").map(|c| format!("u.{c}")).collect::<Vec<_>>().join(", ");
            let mut s = c.prepare(&format!("SELECT {cols}, m.role FROM org_members m JOIN users u ON u.id = m.user_id AND u.realm_id = 'default' WHERE m.org_id = ? ORDER BY u.email"))?;
            let rows = s.query_map(params![org], |r| {
                let u = user_row(r)?;
                let role: String = r.get(11)?;
                Ok(OrgMember { user: u.public(), role: OrgRole::parse(&role).unwrap_or(OrgRole::Member) })
            })?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        })
    }

    /// Organizations a user belongs to, with their role.
    pub fn orgs_of(&self, user: &str) -> Result<Vec<(Org, OrgRole)>> {
        self.read(|c| {
            let mut s = c.prepare("SELECT o.id, o.name, o.created_at, m.role FROM org_members m JOIN orgs o ON o.id = m.org_id AND o.realm_id = 'default' WHERE m.user_id = ? ORDER BY o.created_at")?;
            let rows = s.query_map(params![user], |r| {
                let role: String = r.get(3)?;
                Ok((Org { id: r.get(0)?, name: r.get(1)?, created_at: r.get::<_, i64>(2)? as u64 }, OrgRole::parse(&role).unwrap_or(OrgRole::Member)))
            })?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        })
    }

    // ---------------------------------------------------------------- spaces

    pub fn create_space(c: &Connection, id: &str, org: &str, name: &str) -> Result<Space> {
        let name = name.trim();
        let n: i64 = c.query_row("SELECT count(*) FROM spaces WHERE org_id = ? AND lower(name) = lower(?)", params![org, name], |r| r.get(0))?;
        if n > 0 {
            bail!("a space named {name:?} already exists");
        }
        let s = Space { id: id.to_string(), org_id: org.to_string(), name: name.to_string(), created_at: now_ms(), publish_role: SpaceRole::Editor, python: true, decide_role: SpaceRole::Owner, allow_self_approval: false, public_receipt_names: false };
        c.execute("INSERT INTO spaces (id, org_id, name, created_at, publish_role, python) VALUES (?, ?, ?, ?, 'editor', true)", params![s.id, s.org_id, s.name, s.created_at as i64])?;
        Ok(s)
    }

    pub fn space(&self, id: &str) -> Result<Option<Space>> {
        self.read(|c| Self::space_in(c, id))
    }

    pub fn space_in(c: &Connection, id: &str) -> Result<Option<Space>> {
        Ok(c.query_row("SELECT id, org_id, name, created_at, publish_role, python, decide_role, allow_self_approval, public_receipt_names FROM spaces WHERE id = ? AND org_id IN (SELECT id FROM orgs WHERE realm_id = 'default')", params![id], space_row).optional()?)
    }

    pub fn spaces(&self) -> Result<Vec<Space>> {
        self.read(|c| {
            let mut s = c.prepare("SELECT id, org_id, name, created_at, publish_role, python, decide_role, allow_self_approval, public_receipt_names FROM spaces WHERE org_id IN (SELECT id FROM orgs WHERE realm_id = 'default') ORDER BY lower(name), id")?;
            let rows = s.query_map([], space_row)?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        })
    }

    pub fn rename_space(&self, id: &str, name: &str) -> Result<Space> {
        self.txn(|c| {
            let Some(mut s) = Self::space_in(c, id)? else { bail!("space not found") };
            let name = name.trim();
            if name.is_empty() {
                bail!("name cannot be empty");
            }
            let n: i64 = c.query_row("SELECT count(*) FROM spaces WHERE org_id = ? AND lower(name) = lower(?) AND id <> ?", params![s.org_id, name, id], |r| r.get(0))?;
            if n > 0 {
                bail!("a space named {name:?} already exists");
            }
            c.execute("UPDATE spaces SET name = ? WHERE id = ?", params![name, id])?;
            s.name = name.to_string();
            Ok(s)
        })
    }

    pub fn set_space_python(&self, id: &str, allowed: bool) -> Result<()> {
        self.txn(|c| {
            c.execute("UPDATE spaces SET python = ? WHERE id = ?", params![allowed, id])?;
            Ok(())
        })
    }

    /// Who decides on agent proposals in a space, and whether self-approval is allowed.
    pub fn set_space_decisions(&self, id: &str, decide_role: Option<SpaceRole>, allow_self_approval: Option<bool>) -> Result<()> {
        self.txn(|c| {
            if let Some(r) = decide_role {
                c.execute("UPDATE spaces SET decide_role = ? WHERE id = ?", params![r.as_str(), id])?;
            }
            if let Some(a) = allow_self_approval {
                c.execute("UPDATE spaces SET allow_self_approval = ? WHERE id = ?", params![a, id])?;
            }
            Ok(())
        })
    }

    /// Whether the public receipt page names the space's workbooks, tables and rules.
    pub fn set_space_public_receipt_names(&self, id: &str, on: bool) -> Result<()> {
        self.txn(|c| {
            c.execute("UPDATE spaces SET public_receipt_names = ? WHERE id = ?", params![on, id])?;
            Ok(())
        })
    }

    pub fn set_publish_role(&self, id: &str, role: SpaceRole) -> Result<()> {
        self.txn(|c| {
            c.execute("UPDATE spaces SET publish_role = ? WHERE id = ?", params![role.as_str(), id])?;
            Ok(())
        })
    }

    /// Remove a space record with its memberships and tokens (the caller checked it holds
    /// no workbooks).
    pub fn delete_space(&self, id: &str) -> Result<()> {
        self.txn(|c| {
            c.execute("DELETE FROM space_members WHERE space_id = ?", params![id])?;
            c.execute("DELETE FROM space_quotas WHERE space_id = ?", params![id])?;
            c.execute("DELETE FROM space_profiles WHERE space_id = ?", params![id])?;
            c.execute("DELETE FROM library_versions WHERE entry_id IN (SELECT id FROM library_entries WHERE space_id = ?)", params![id])?;
            c.execute("DELETE FROM library_entries WHERE space_id = ?", params![id])?;
            c.execute("UPDATE tokens SET revoked_at = ? WHERE space_id = ? AND revoked_at IS NULL", params![now_ms() as i64, id])?;
            c.execute("UPDATE invites SET revoked_at = ? WHERE realm_id = 'default' AND space_id = ? AND accepted_at IS NULL AND revoked_at IS NULL", params![now_ms() as i64, id])?;
            c.execute("DELETE FROM spaces WHERE id = ?", params![id])?;
            Ok(())
        })
    }

    // ---------------------------------------------------------- space quotas

    /// A space's overrides of the default limits.
    pub fn space_quota(&self, space: &str) -> Result<crate::quota::QuotaLimits> {
        self.read(|c| {
            let q = c
                .query_row("SELECT storage_bytes, workbooks, jobs, open_workbooks, compute_memory_bytes FROM space_quotas WHERE space_id = ?", params![space], |r| {
                    let v = |i: usize| r.get::<_, Option<i64>>(i).map(|v| v.map(|v| v as u64));
                    Ok(crate::quota::QuotaLimits { storage_bytes: v(0)?, workbooks: v(1)?, jobs: v(2)?, open_workbooks: v(3)?, compute_memory_bytes: v(4)? })
                })
                .optional()?;
            Ok(q.unwrap_or_default())
        })
    }

    pub fn set_space_quota(&self, space: &str, q: &crate::quota::QuotaLimits) -> Result<()> {
        let v = |x: Option<u64>| x.map(|v| v.min(i64::MAX as u64) as i64);
        self.txn(|c| {
            let updated = c.execute(
                "UPDATE space_quotas SET storage_bytes = ?, workbooks = ?, jobs = ?, open_workbooks = ?, compute_memory_bytes = ? WHERE space_id = ?",
                params![v(q.storage_bytes), v(q.workbooks), v(q.jobs), v(q.open_workbooks), v(q.compute_memory_bytes), space],
            )?;
            if updated == 0 {
                c.execute(
                    "INSERT INTO space_quotas (space_id, storage_bytes, workbooks, jobs, open_workbooks, compute_memory_bytes) VALUES (?, ?, ?, ?, ?, ?)",
                    params![space, v(q.storage_bytes), v(q.workbooks), v(q.jobs), v(q.open_workbooks), v(q.compute_memory_bytes)],
                )?;
            }
            Ok(())
        })
    }

    /// Compute profiles granted to a space besides `standard` (7.13).
    pub fn space_profiles(&self, space: &str) -> Result<Vec<String>> {
        self.read(|c| {
            let mut stmt = c.prepare("SELECT profile FROM space_profiles WHERE space_id = ? ORDER BY profile")?;
            let rows = stmt.query_map(params![space], |r| r.get::<_, String>(0))?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        })
    }

    pub fn set_space_profiles(&self, space: &str, profiles: &[String]) -> Result<()> {
        self.txn(|c| {
            c.execute("DELETE FROM space_profiles WHERE space_id = ?", params![space])?;
            for p in profiles {
                c.execute("INSERT INTO space_profiles VALUES (?, ?)", params![space, p])?;
            }
            Ok(())
        })
    }

    // --------------------------------------------------------- space members

    pub fn set_space_member(c: &Connection, space: &str, kind: MemberKind, principal: &str, role: SpaceRole) -> Result<()> {
        if c.execute("UPDATE space_members SET role = ? WHERE space_id = ? AND kind = ? AND principal = ?", params![role.as_str(), space, kind.as_str(), principal])? == 0 {
            c.execute("INSERT INTO space_members VALUES (?, ?, ?, ?)", params![space, kind.as_str(), principal, role.as_str()])?;
        }
        Ok(())
    }

    pub fn remove_space_member(&self, space: &str, kind: MemberKind, principal: &str) -> Result<bool> {
        self.txn(|c| Ok(c.execute("DELETE FROM space_members WHERE space_id = ? AND kind = ? AND principal = ?", params![space, kind.as_str(), principal])? > 0))
    }

    /// Direct roles: `(kind, principal, role)` of a space.
    pub fn space_grants(&self, space: &str) -> Result<Vec<(MemberKind, String, SpaceRole)>> {
        self.read(|c| {
            let mut s = c.prepare("SELECT kind, principal, role FROM space_members WHERE space_id = ? ORDER BY kind DESC, principal")?;
            let rows = s.query_map(params![space], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
            Ok(rows
                .collect::<duckdb::Result<Vec<_>>>()?
                .into_iter()
                .filter_map(|(k, p, r)| SpaceRole::parse(&r).map(|r| (MemberKind::parse(&k), p, r)))
                .collect())
        })
    }

    // -------------------------------------------------------------- sessions

    pub fn create_session(&self, hash: &str, user: &str, expires_at: u64, via: &str) -> Result<()> {
        self.create_session_from(hash, user, expires_at, via, None)
    }

    /// [`Store::create_session`], with a label of the browser it was made from.
    pub fn create_session_from(&self, hash: &str, user: &str, expires_at: u64, via: &str, ua_label: Option<&str>) -> Result<()> {
        self.txn(|c| {
            let now = now_ms() as i64;
            c.execute(
                "INSERT INTO sessions (hash, user_id, created_at, expires_at, via, id, amr, auth_time, last_seen, ua_label) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![hash, user, now, expires_at as i64, via, super::random_id(), via, now, now, ua_label],
            )?;
            // Expired sessions are removed as new ones are made.
            c.execute("DELETE FROM sessions WHERE realm_id = 'default' AND expires_at < ?", params![now_ms() as i64])?;
            Ok(())
        })
    }

    pub fn session(&self, hash: &str) -> Result<Option<Session>> {
        self.read(|c| {
            Ok(c.query_row("SELECT user_id, created_at, expires_at, id, auth_time, amr, last_seen, ua_label FROM sessions WHERE realm_id = 'default' AND hash = ?", params![hash], |r| {
                Ok(Session {
                    user_id: r.get(0)?,
                    created_at: r.get::<_, i64>(1)? as u64,
                    expires_at: r.get::<_, i64>(2)? as u64,
                    id: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    auth_time: r.get::<_, Option<i64>>(4)?.unwrap_or(0) as u64,
                    amr: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    last_seen: r.get::<_, Option<i64>>(6)?.unwrap_or(0) as u64,
                    ua_label: r.get(7)?,
                })
            })
            .optional()?)
        })
    }

    pub fn delete_session(&self, hash: &str) -> Result<()> {
        self.txn(|c| {
            c.execute("DELETE FROM sessions WHERE realm_id = 'default' AND hash = ?", params![hash])?;
            Ok(())
        })
    }

    /// End every session of `user` but the one hashed `keep`.
    /// Note a request on a session, at most every [`TOUCH_MS`].
    pub fn touch_session(&self, hash: &str, last_seen: u64) -> Result<()> {
        let now = now_ms();
        if now.saturating_sub(last_seen) < TOUCH_MS {
            return Ok(());
        }
        self.txn(|c| {
            c.execute("UPDATE sessions SET last_seen = ? WHERE realm_id = 'default' AND hash = ?", params![now as i64, hash])?;
            Ok(())
        })
    }

    /// Set when the person behind a session last authenticated (ms).
    pub fn set_auth_time(&self, hash: &str, at: u64) -> Result<()> {
        self.txn(|c| {
            c.execute("UPDATE sessions SET auth_time = ? WHERE realm_id = 'default' AND hash = ?", params![at as i64, hash])?;
            Ok(())
        })
    }

    /// Record a re-authentication on a session (step-up).
    pub fn reauthenticated(&self, hash: &str, amr: &str) -> Result<()> {
        self.txn(|c| {
            c.execute("UPDATE sessions SET auth_time = ?, amr = ? WHERE realm_id = 'default' AND hash = ?", params![now_ms() as i64, amr, hash])?;
            Ok(())
        })
    }

    /// A user's live sessions, newest first; `current` marks the one with hash `mine`.
    pub fn sessions_of(&self, user: &str, mine: &str) -> Result<Vec<SessionListing>> {
        self.read(|c| {
            let mut s = c.prepare(
                "SELECT id, created_at, expires_at, auth_time, last_seen, amr, ua_label, hash = ? FROM sessions WHERE realm_id = 'default' AND user_id = ? AND expires_at > ? ORDER BY last_seen DESC",
            )?;
            let rows = s.query_map(params![mine, user, now_ms() as i64], |r| {
                Ok(SessionListing {
                    id: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    created_at: r.get::<_, i64>(1)? as u64,
                    expires_at: r.get::<_, i64>(2)? as u64,
                    auth_time: r.get::<_, Option<i64>>(3)?.unwrap_or(0) as u64,
                    last_seen: r.get::<_, Option<i64>>(4)?.unwrap_or(0) as u64,
                    amr: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    ua_label: r.get(6)?,
                    current: r.get(7)?,
                })
            })?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        })
    }

    /// End one of a user's sessions by its listed id; whether it existed.
    pub fn delete_session_by_id(&self, user: &str, id: &str) -> Result<bool> {
        self.txn(|c| Ok(c.execute("DELETE FROM sessions WHERE realm_id = 'default' AND user_id = ? AND id = ?", params![user, id])? > 0))
    }

    pub fn delete_sessions_except(&self, user: &str, keep: &str) -> Result<()> {
        self.txn(|c| {
            c.execute("DELETE FROM sessions WHERE realm_id = 'default' AND user_id = ? AND hash <> ?", params![user, keep])?;
            Ok(())
        })
    }

    // ---------------------------------------------------------------- tokens

    #[allow(clippy::too_many_arguments)]
    pub fn create_token(&self, id: &str, hash: &str, name: &str, space: &str, role: SpaceRole, by: &str, expires_at: u64) -> Result<Token> {
        self.txn(|c| {
            c.execute(
                "INSERT INTO tokens (id, hash, name, space_id, role, created_by, created_at, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                params![id, hash, name, space, role.as_str(), by, now_ms() as i64, expires_at as i64],
            )?;
            Ok(c.query_row(&format!("SELECT {TOKEN_COLS} FROM tokens WHERE id = ?"), params![id], token_row)?)
        })
    }

    /// A token and its secret's hash.
    pub fn token(&self, id: &str) -> Result<Option<(Token, String)>> {
        self.read(|c| {
            Ok(c.query_row(&format!("SELECT {TOKEN_COLS}, hash FROM tokens WHERE id = ?"), params![id], |r| Ok((token_row(r)?, r.get::<_, String>(10)?)))
                .optional()?)
        })
    }

    pub fn token_used(&self, id: &str) -> Result<()> {
        self.txn(|c| {
            c.execute("UPDATE tokens SET last_used = ? WHERE id = ?", params![now_ms() as i64, id])?;
            Ok(())
        })
    }

    pub fn tokens_of_space(&self, space: &str) -> Result<Vec<Token>> {
        self.read(|c| {
            let mut s = c.prepare(&format!("SELECT {TOKEN_COLS} FROM tokens WHERE space_id = ? ORDER BY created_at DESC"))?;
            let rows = s.query_map(params![space], token_row)?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        })
    }

    /// How many service tokens that are neither revoked nor expired were made as `editor`.
    pub fn writing_tokens(&self) -> Result<u64> {
        self.read(|c| Ok(c.query_row("SELECT count(*) FROM tokens WHERE role = 'editor' AND revoked_at IS NULL AND expires_at > ?", params![now_ms() as i64], |r| r.get::<_, i64>(0))? as u64))
    }

    /// Count a sign-in attempt for `key` (`email:<address>`) before it is checked, in one
    /// transaction, so attempts at the same time cannot all slip under the limit, and a restart
    /// does not reset the count. Refused when `key` already has `max` failures within the last
    /// `window_ms`. Rows whose window has passed are deleted as new ones are made.
    pub fn throttle_attempt(&self, key: &str, max: u32, window_ms: u64) -> Result<std::result::Result<(), Throttled>> {
        let key = &*throttle_key(key);
        self.txn(|c| {
            let now = now_ms();
            let row: Option<(i64, i64)> = c.query_row("SELECT failures, window_start FROM signin_throttle WHERE key = ?", params![key], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
            let (mut failures, mut start) = row.map(|(f, s)| (f as u32, s as u64)).unwrap_or((0, now));
            if now.saturating_sub(start) >= window_ms {
                (failures, start) = (0, now);
            }
            if failures >= max {
                let first = failures == max;
                if first {
                    c.execute("UPDATE signin_throttle SET failures = ? WHERE key = ?", params![max as i64 + 1, key])?;
                }
                return Ok(Err(Throttled { left_ms: window_ms.saturating_sub(now.saturating_sub(start)), first }));
            }
            failures += 1;
            start = now;
            if c.execute("UPDATE signin_throttle SET failures = ?, window_start = ? WHERE key = ?", params![failures as i64, start as i64, key])? == 0 {
                c.execute("DELETE FROM signin_throttle WHERE window_start <= ?", params![now.saturating_sub(window_ms) as i64])?;
                let kept: i64 = c.query_row("SELECT count(*) FROM signin_throttle", [], |r| r.get(0))?;
                if kept as usize >= MAX_THROTTLED {
                    c.execute(
                        "DELETE FROM signin_throttle WHERE key IN (SELECT key FROM signin_throttle ORDER BY failures, window_start LIMIT ?)",
                        params![kept - MAX_THROTTLED as i64 + 1],
                    )?;
                }
                c.execute("INSERT INTO signin_throttle VALUES (?, ?, ?)", params![key, failures as i64, start as i64])?;
            }
            Ok(Ok(()))
        })
    }

    /// Forget the attempts of `key` (a successful sign-in).
    pub fn throttle_clear(&self, key: &str) -> Result<()> {
        self.txn(|c| {
            c.execute("DELETE FROM signin_throttle WHERE key = ?", params![&*throttle_key(key)])?;
            Ok(())
        })
    }

    pub fn revoke_token(&self, id: &str) -> Result<()> {
        self.txn(|c| {
            c.execute("UPDATE tokens SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL", params![now_ms() as i64, id])?;
            Ok(())
        })
    }

    // --------------------------------------------------------------- invites

    pub fn create_invite(&self, inv: &Invite, hash: &str) -> Result<()> {
        self.txn(|c| {
            c.execute(
                "INSERT INTO invites (id, hash, org_id, email, org_role, space_id, space_role, created_by, created_at, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    inv.id,
                    hash,
                    inv.org_id,
                    inv.email,
                    inv.org_role.as_str(),
                    inv.space_id,
                    inv.space_role.map(|r| r.as_str()),
                    inv.created_by,
                    inv.created_at as i64,
                    inv.expires_at as i64
                ],
            )?;
            Ok(())
        })
    }

    pub fn invite(&self, id: &str) -> Result<Option<(Invite, String)>> {
        self.read(|c| {
            Ok(c.query_row(&format!("SELECT {INVITE_COLS}, hash FROM invites WHERE realm_id = 'default' AND id = ?"), params![id], |r| Ok((invite_row(r)?, r.get::<_, String>(11)?)))
                .optional()?)
        })
    }

    /// Open invitations for `email` (accepted, revoked and expired ones excluded).
    pub fn open_invites_for(&self, email: &str) -> Result<Vec<Invite>> {
        self.read(|c| {
            let mut s = c.prepare(&format!(
                "SELECT {INVITE_COLS} FROM invites WHERE realm_id = 'default' AND email = ? AND accepted_at IS NULL AND revoked_at IS NULL AND expires_at > ? ORDER BY created_at"
            ))?;
            let rows = s.query_map(params![email.to_lowercase(), now_ms() as i64], invite_row)?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        })
    }

    pub fn invites_of_org(&self, org: &str) -> Result<Vec<Invite>> {
        self.read(|c| {
            let mut s = c.prepare(&format!("SELECT {INVITE_COLS} FROM invites WHERE realm_id = 'default' AND org_id = ? ORDER BY created_at DESC"))?;
            let rows = s.query_map(params![org], invite_row)?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        })
    }

    /// Apply an invitation to `user` (memberships) and mark it used, in `c`'s transaction.
    pub fn accept_invite(c: &Connection, inv: &Invite, user: &str) -> Result<()> {
        let n = c.execute(
            "UPDATE invites SET accepted_by = ?, accepted_at = ? WHERE realm_id = 'default' AND id = ? AND accepted_at IS NULL AND revoked_at IS NULL AND expires_at > ?",
            params![user, now_ms() as i64, inv.id, now_ms() as i64],
        )?;
        if n == 0 {
            bail!("this invitation was already used, revoked or has expired");
        }
        // An existing membership keeps the higher role.
        let current = Self::org_role_in(c, &inv.org_id, user)?;
        if current.is_none_or(|r| r < inv.org_role) {
            Self::set_org_role(c, &inv.org_id, user, inv.org_role)?;
        }
        if let (Some(space), Some(role)) = (&inv.space_id, inv.space_role) {
            if Self::space_in(c, space)?.is_some() {
                Self::set_space_member(c, space, MemberKind::User, user, role)?;
            }
        }
        Ok(())
    }

    pub fn revoke_invite(&self, id: &str) -> Result<()> {
        self.txn(|c| {
            c.execute("UPDATE invites SET revoked_at = ? WHERE realm_id = 'default' AND id = ? AND accepted_at IS NULL AND revoked_at IS NULL", params![now_ms() as i64, id])?;
            Ok(())
        })
    }

    // ----------------------------------------------------------------- audit

    pub fn audit_in(c: &Connection, a: &Audit) -> Result<()> {
        let seq: i64 = c.query_row("SELECT coalesce(max(seq), 0) + 1 FROM audit", [], |r| r.get(0))?;
        c.execute(
            "INSERT INTO audit VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                seq,
                now_ms() as i64,
                a.actor,
                a.action,
                a.org_id,
                a.space_id,
                a.workbook,
                if a.denied { "denied" } else { "ok" },
                if a.detail.is_null() { "{}".to_string() } else { a.detail.to_string() }
            ],
        )?;
        Ok(())
    }

    pub fn audit(&self, a: &Audit) -> Result<()> {
        self.txn_retry(|c| Self::audit_in(c, a))
    }

    /// Append records in one transaction, keeping their order and times.
    pub fn audit_many(&self, records: &[AuditRecord]) -> Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        self.txn_retry(|c| {
            let base: i64 = c.query_row("SELECT coalesce(max(seq), 0) FROM audit", [], |r| r.get(0))?;
            let mut stmt = c.prepare("INSERT INTO audit VALUES (?, ?, ?, ?, ?, ?, ?, 'ok', ?)")?;
            for (i, r) in records.iter().enumerate() {
                let detail = if r.detail.is_null() { "{}".to_string() } else { r.detail.to_string() };
                stmt.execute(params![base + 1 + i as i64, r.at_ms as i64, r.actor, r.action, r.org_id, r.space_id, r.workbook, detail])?;
            }
            Ok(())
        })
    }

    /// Audit events, newest first: of one organization (and its spaces), or all with `None`.
    pub fn audit_events(&self, org: Option<&str>, workbook: Option<&str>, before: Option<u64>, limit: usize) -> Result<Vec<AuditEvent>> {
        self.read(|c| {
            let mut s = c.prepare(
                "SELECT seq, at_ms, actor, action, org_id, space_id, workbook, outcome, detail FROM audit
                 WHERE (?1 IS NULL OR org_id = ?1) AND (?2 IS NULL OR seq < ?2) AND (?4 IS NULL OR workbook = ?4) ORDER BY seq DESC LIMIT ?3",
            )?;
            let rows = s.query_map(params![org, before.map(|b| b as i64), limit as i64, workbook], |r| {
                let detail: String = r.get(8)?;
                Ok(AuditEvent {
                    seq: r.get::<_, i64>(0)? as u64,
                    at: r.get::<_, i64>(1)? as u64,
                    actor: r.get(2)?,
                    action: r.get(3)?,
                    org_id: r.get(4)?,
                    space_id: r.get(5)?,
                    workbook: r.get(6)?,
                    outcome: r.get(7)?,
                    detail: serde_json::from_str(&detail).unwrap_or(serde_json::Value::Null),
                })
            })?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        })
    }
}

/// L.04 / M.07: an agent connection: a read-only credential for the MCP endpoint, scoped to
/// one space and optionally to some of its workbooks. Its secret is shown once.
#[derive(Debug, Clone, Serialize, TS)]
pub struct AgentConnection {
    pub id: String,
    pub name: String,
    pub space_id: String,
    /// Workbooks it may read; absent: every workbook of the space.
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workbooks: Option<Vec<String>>,
    pub created_by: String,
    pub created_at: u64,
    pub expires_at: u64,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<u64>,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used: Option<u64>,
    /// `pat` (a token made in the UI), later `oauth`, `key`; `assistant`: the built-in one,
    /// which no token opens.
    pub kind: String,
    /// What it may do: `read`, `propose` (docs/AUTH_ARCHITECTURE.md §7.2). There is no
    /// `write` scope: whether a change applies at once is the policy's decision.
    pub scopes: Vec<String>,
    /// The person it acts for (a user id); absent for connections made in local mode.
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_behalf_of: Option<String>,
    /// Why it is suspended (the person lost access or was disabled); a suspended connection is
    /// refused until it is revoked or its person regains access.
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suspended_reason: Option<String>,
    /// The highest column label it may read (docs/MCP.md); columns above
    /// it reach the agent masked.
    pub max_label: alephgrid_core::Label,
    /// Rows its reads may return per day (UTC); absent: the server's default; 0: no limit.
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_rows_per_day: Option<u64>,
    /// Bytes its reads may return per day (UTC); absent: the server's default; 0: no limit.
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_bytes_per_day: Option<u64>,
}

/// What an agent connection read today (UTC) against its daily budget (C2). Budgets of 0
/// mean no limit.
#[derive(Debug, Clone, Default, Serialize, TS)]
pub struct AgentReadUsage {
    /// Start of the day counted, in milliseconds since the epoch (UTC midnight).
    pub day_start_ms: u64,
    pub rows: u64,
    pub bytes: u64,
    /// Read calls counted.
    pub reads: u64,
    pub rows_budget: u64,
    pub bytes_budget: u64,
    /// The budget is used up: further reads are refused until the day ends.
    pub exhausted: bool,
    /// When the alert for today was sent, if it was.
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alerted_at: Option<u64>,
}

impl AgentConnection {
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }
}

/// One tool call of an agent connection (M.07 activity, M.08 inspectable work).
#[derive(Debug, Clone, Serialize, TS)]
pub struct AgentActivity {
    pub at_ms: u64,
    pub tool: String,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workbook: Option<String>,
    pub ok: bool,
    /// What it did: SQL, rows, result handle, or the error.
    #[ts(type = "Record<string, unknown>")]
    pub detail: serde_json::Value,
}

const AGENT_COLS: &str = "id, name, space_id, workbooks, created_by, created_at, expires_at, revoked_at, last_used, kind, scopes, on_behalf_of, suspended_reason, max_label, read_rows_per_day, read_bytes_per_day";

fn agent_row(r: &duckdb::Row) -> duckdb::Result<AgentConnection> {
    let workbooks: Option<String> = r.get(3)?;
    Ok(AgentConnection {
        id: r.get(0)?,
        name: r.get(1)?,
        space_id: r.get(2)?,
        workbooks: workbooks.and_then(|w| serde_json::from_str(&w).ok()),
        created_by: r.get(4)?,
        created_at: r.get::<_, i64>(5)? as u64,
        expires_at: r.get::<_, i64>(6)? as u64,
        revoked_at: r.get::<_, Option<i64>>(7)?.map(|v| v as u64),
        last_used: r.get::<_, Option<i64>>(8)?.map(|v| v as u64),
        kind: r.get::<_, Option<String>>(9)?.unwrap_or_else(|| "pat".into()),
        scopes: r.get::<_, Option<String>>(10)?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(|| vec!["read".into()]),
        on_behalf_of: r.get(11)?,
        suspended_reason: r.get(12)?,
        // An unknown stored label reads as the lowest (fail closed).
        max_label: r.get::<_, Option<String>>(13)?.map(|l| alephgrid_core::Label::parse(&l).unwrap_or(alephgrid_core::Label::Public)).unwrap_or_default(),
        read_rows_per_day: r.get::<_, Option<i64>>(14)?.map(|v| v.max(0) as u64),
        read_bytes_per_day: r.get::<_, Option<i64>>(15)?.map(|v| v.max(0) as u64),
    })
}

/// Activity rows kept per connection (oldest dropped).
pub const AGENT_ACTIVITY_KEPT: i64 = 2_000;

impl Store {
    /// A new agent connection with explicit scopes. The person it acts for is its creator when
    /// that is a user.
    #[allow(clippy::too_many_arguments)]
    pub fn create_agent_scoped(&self, id: &str, hash: &str, name: &str, space: &str, workbooks: Option<&[String]>, by: &str, expires_at: u64, scopes: &[&str]) -> Result<AgentConnection> {
        self.create_agent_kind(id, "pat", hash, name, space, workbooks, by, expires_at, scopes)
    }

    /// [`Store::create_agent_scoped`] of another kind (`assistant`: the built-in one).
    #[allow(clippy::too_many_arguments)]
    pub fn create_agent_kind(&self, id: &str, kind: &str, hash: &str, name: &str, space: &str, workbooks: Option<&[String]>, by: &str, expires_at: u64, scopes: &[&str]) -> Result<AgentConnection> {
        let w = workbooks.map(serde_json::to_string).transpose()?;
        let scopes = serde_json::to_string(scopes)?;
        let person = by.strip_prefix("user:");
        self.txn(|c| {
            c.execute(
                "INSERT INTO agent_connections (id, hash, name, space_id, workbooks, created_by, created_at, expires_at, kind, scopes, on_behalf_of) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![id, hash, name, space, w, by, super::now_ms() as i64, expires_at as i64, kind, scopes, person],
            )?;
            Ok(c.query_row(&format!("SELECT {AGENT_COLS} FROM agent_connections WHERE realm_id = 'default' AND id = ?"), params![id], agent_row)?)
        })
    }

    pub fn agent(&self, id: &str) -> Result<Option<(AgentConnection, String)>> {
        self.read(|c| {
            Ok(c.query_row(&format!("SELECT {AGENT_COLS}, hash FROM agent_connections WHERE realm_id = 'default' AND id = ?"), params![id], |r| Ok((agent_row(r)?, r.get::<_, String>(16)?)))
                .optional()?)
        })
    }

    pub fn agents(&self) -> Result<Vec<AgentConnection>> {
        self.read(|c| {
            let mut s = c.prepare(&format!("SELECT {AGENT_COLS} FROM agent_connections WHERE realm_id = 'default' ORDER BY created_at DESC"))?;
            let rows = s.query_map([], agent_row)?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        })
    }

    /// Suspend a connection with a reason (or clear it with `None`).
    /// Note that the identity provider vouched for this user just now (EA.7.3).
    pub fn idp_seen(&self, user: &str) -> Result<()> {
        self.txn(|c| {
            c.execute("UPDATE users SET idp_seen_at = ? WHERE realm_id = 'default' AND id = ?", params![super::now_ms() as i64, user])?;
            Ok(())
        })
    }

    pub fn suspend_agent(&self, id: &str, reason: Option<&str>) -> Result<()> {
        self.txn(|c| {
            let at = reason.map(|_| now_ms() as i64);
            c.execute("UPDATE agent_connections SET suspended_at = ?, suspended_reason = ? WHERE realm_id = 'default' AND id = ?", params![at, reason, id])?;
            Ok(())
        })
    }

    /// Set what a connection may read: its highest label and its daily read budget (`None`:
    /// the server's default).
    pub fn set_agent_limits(&self, id: &str, max_label: alephgrid_core::Label, rows: Option<u64>, bytes: Option<u64>) -> Result<()> {
        self.txn(|c| {
            c.execute(
                "UPDATE agent_connections SET max_label = ?, read_rows_per_day = ?, read_bytes_per_day = ? WHERE realm_id = 'default' AND id = ?",
                params![max_label.as_str(), rows.map(|v| v.min(i64::MAX as u64) as i64), bytes.map(|v| v.min(i64::MAX as u64) as i64), id],
            )?;
            Ok(())
        })
    }

    /// Set a connection's scopes (`mcp::update` only ever takes some away).
    pub fn set_agent_scopes(&self, id: &str, scopes: &[String]) -> Result<()> {
        let scopes = serde_json::to_string(scopes)?;
        self.txn(|c| {
            c.execute("UPDATE agent_connections SET scopes = ? WHERE realm_id = 'default' AND id = ?", params![scopes, id])?;
            Ok(())
        })
    }

    /// Count one read of a connection on `day` (days since the epoch, UTC); returns the day's
    /// totals (rows, bytes, reads). Atomic across the nodes sharing this database.
    pub fn add_read_usage(&self, id: &str, day: u64, rows: u64, bytes: u64) -> Result<(u64, u64, u64)> {
        let (day, rows, bytes) = (day as i64, rows.min(i64::MAX as u64) as i64, bytes.min(i64::MAX as u64) as i64);
        self.txn_retry(|c| {
            let n = c.execute(
                "UPDATE agent_read_usage SET rows_read = rows_read + ?, bytes_read = bytes_read + ?, reads = reads + 1 WHERE connection_id = ? AND day = ?",
                params![rows, bytes, id, day],
            )?;
            if n == 0 {
                c.execute("INSERT INTO agent_read_usage (connection_id, day, rows_read, bytes_read, reads) VALUES (?, ?, ?, ?, 1)", params![id, day, rows, bytes])?;
            }
            let (r, b, k): (i64, i64, i64) = c.query_row("SELECT rows_read, bytes_read, reads FROM agent_read_usage WHERE connection_id = ? AND day = ?", params![id, day], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            Ok((r.max(0) as u64, b.max(0) as u64, k.max(0) as u64))
        })
    }

    /// A connection's usage on `day`: (rows, bytes, reads, when the day's alert was sent).
    pub fn read_usage(&self, id: &str, day: u64) -> Result<(u64, u64, u64, Option<u64>)> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT rows_read, bytes_read, reads, alerted_at FROM agent_read_usage WHERE connection_id = ? AND day = ?",
                params![id, day as i64],
                |r| Ok((r.get::<_, i64>(0)?.max(0) as u64, r.get::<_, i64>(1)?.max(0) as u64, r.get::<_, i64>(2)?.max(0) as u64, r.get::<_, Option<i64>>(3)?.map(|v| v as u64))),
            )
            .optional()?
            .unwrap_or((0, 0, 0, None)))
        })
    }

    /// Claim the one budget alert of `day` for a connection: true for exactly one caller,
    /// across every node.
    pub fn claim_read_alert(&self, id: &str, day: u64) -> Result<bool> {
        self.txn(|c| {
            let n = c.execute(
                "UPDATE agent_read_usage SET alerted_at = ? WHERE connection_id = ? AND day = ? AND alerted_at IS NULL",
                params![now_ms() as i64, id, day as i64],
            )?;
            Ok(n == 1)
        })
    }

    /// Give a connection another secret and end date; the rest of it stays. A revoked one stays
    /// revoked.
    pub fn renew_agent(&self, id: &str, hash: &str, expires_at: u64) -> Result<()> {
        self.txn(|c| {
            c.execute("UPDATE agent_connections SET hash = ?, expires_at = ? WHERE realm_id = 'default' AND id = ? AND revoked_at IS NULL", params![hash, expires_at as i64, id])?;
            Ok(())
        })
    }

    pub fn revoke_agent(&self, id: &str) -> Result<()> {
        self.txn(|c| {
            c.execute("UPDATE agent_connections SET revoked_at = ? WHERE realm_id = 'default' AND id = ? AND revoked_at IS NULL", params![super::now_ms() as i64, id])?;
            Ok(())
        })
    }

    /// Record one tool call (and that the connection was used).
    pub fn log_agent(&self, id: &str, tool: &str, workbook: Option<&str>, ok: bool, detail: &serde_json::Value) -> Result<()> {
        self.txn(|c| {
            let now = super::now_ms() as i64;
            c.execute("UPDATE agent_connections SET last_used = ? WHERE realm_id = 'default' AND id = ?", params![now, id])?;
            c.execute("INSERT INTO agent_activity VALUES (?, ?, ?, ?, ?, ?)", params![id, now, tool, workbook, ok, detail.to_string()])?;
            c.execute(
                "DELETE FROM agent_activity WHERE connection_id = ? AND at_ms < (SELECT min(at_ms) FROM (SELECT at_ms FROM agent_activity WHERE connection_id = ? ORDER BY at_ms DESC LIMIT ?))",
                params![id, id, AGENT_ACTIVITY_KEPT],
            )?;
            Ok(())
        })
    }

    pub fn agent_activity(&self, id: &str, limit: usize) -> Result<Vec<AgentActivity>> {
        self.read(|c| {
            let mut s = c.prepare("SELECT at_ms, tool, workbook, ok, detail FROM agent_activity WHERE connection_id = ? ORDER BY at_ms DESC LIMIT ?")?;
            let rows = s.query_map(params![id, limit as i64], |r| {
                let detail: String = r.get(4)?;
                Ok(AgentActivity { at_ms: r.get::<_, i64>(0)? as u64, tool: r.get(1)?, workbook: r.get(2)?, ok: r.get(3)?, detail: serde_json::from_str(&detail).unwrap_or_default() })
            })?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        })
    }
}

/// M.06: a change an agent asked for, waiting for a person to approve it. Nothing is written
/// to the workbook until then.
#[derive(Debug, Clone, Serialize, TS)]
pub struct AgentProposal {
    pub id: String,
    pub connection_id: String,
    pub workbook: String,
    /// What it would do: `saved_query`.
    pub kind: String,
    pub name: String,
    /// The SQL and parameters of a saved query.
    #[ts(type = "Record<string, unknown>")]
    pub payload: serde_json::Value,
    /// Workbook revision the agent read when it asked.
    pub revision: u64,
    pub created_at: u64,
    /// pending, approved, rejected or failed.
    pub status: String,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<u64>,
    #[ts(optional, type = "Record<string, unknown>")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
}

const PROPOSAL_COLS: &str = "id, connection_id, workbook, kind, name, payload, revision, created_at, status, decided_by, decided_at, result";

fn proposal_row(r: &duckdb::Row) -> duckdb::Result<AgentProposal> {
    let payload: String = r.get(5)?;
    let result: Option<String> = r.get(11)?;
    Ok(AgentProposal {
        id: r.get(0)?,
        connection_id: r.get(1)?,
        workbook: r.get(2)?,
        kind: r.get(3)?,
        name: r.get(4)?,
        payload: serde_json::from_str(&payload).unwrap_or_default(),
        revision: r.get::<_, i64>(6)? as u64,
        created_at: r.get::<_, i64>(7)? as u64,
        status: r.get(8)?,
        decided_by: r.get(9)?,
        decided_at: r.get::<_, Option<i64>>(10)?.map(|v| v as u64),
        result: result.and_then(|x| serde_json::from_str(&x).ok()),
    })
}

/// Pending proposals one connection may hold.
pub const MAX_PENDING_PROPOSALS: i64 = 50;

impl Store {
    /// Record a proposal; with `operation_id`, asking again returns the first one (idempotent).
    #[allow(clippy::too_many_arguments)]
    /// Update a proposal's status and payload (publish proposals move through stages).
    pub fn update_proposal_payload(&self, id: &str, status: &str, by: &str, payload: &serde_json::Value) -> Result<()> {
        self.txn(|c| {
            c.execute("UPDATE agent_proposals SET status = ?, payload = ?, decided_by = ?, decided_at = ? WHERE id = ?", params![status, payload.to_string(), by, now_ms() as i64, id])?;
            Ok(())
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_proposal(&self, id: &str, connection: &str, operation_id: Option<&str>, workbook: &str, kind: &str, name: &str, payload: &serde_json::Value, revision: u64) -> Result<AgentProposal> {
        self.txn(|c| {
            if let Some(op) = operation_id {
                let existing = c
                    .query_row(&format!("SELECT {PROPOSAL_COLS} FROM agent_proposals WHERE connection_id = ? AND operation_id = ?"), params![connection, op], proposal_row)
                    .optional()?;
                if let Some(p) = existing {
                    return Ok(p);
                }
            }
            let pending: i64 = c.query_row("SELECT count(*) FROM agent_proposals WHERE connection_id = ? AND status = 'pending'", params![connection], |r| r.get(0))?;
            if pending >= MAX_PENDING_PROPOSALS {
                bail!("this connection already has {MAX_PENDING_PROPOSALS} proposals waiting for approval");
            }
            c.execute(
                "INSERT INTO agent_proposals (id, connection_id, operation_id, workbook, kind, name, payload, revision, created_at, status) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending')",
                params![id, connection, operation_id, workbook, kind, name, payload.to_string(), revision as i64, super::now_ms() as i64],
            )?;
            Ok(c.query_row(&format!("SELECT {PROPOSAL_COLS} FROM agent_proposals WHERE id = ?"), params![id], proposal_row)?)
        })
    }

    pub fn proposal(&self, id: &str) -> Result<Option<AgentProposal>> {
        self.read(|c| Ok(c.query_row(&format!("SELECT {PROPOSAL_COLS} FROM agent_proposals WHERE id = ?"), params![id], proposal_row).optional()?))
    }

    pub fn proposals(&self, connection: &str) -> Result<Vec<AgentProposal>> {
        self.read(|c| {
            let mut s = c.prepare(&format!("SELECT {PROPOSAL_COLS} FROM agent_proposals WHERE connection_id = ? ORDER BY created_at DESC LIMIT 200"))?;
            let rows = s.query_map(params![connection], proposal_row)?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        })
    }

    /// Settle a pending proposal; false when it was no longer pending. A changeset's exposure
    /// usage follows its state whatever the proposal row says (a revert, too, gives the budget
    /// back): see `governance::exposure::follow`.
    pub fn decide_proposal(&self, id: &str, status: &str, by: &str, result: Option<&serde_json::Value>) -> Result<bool> {
        self.txn(|c| {
            let n = c.execute(
                "UPDATE agent_proposals SET status = ?, decided_by = ?, decided_at = ?, result = ? WHERE id = ? AND status IN ('pending', 'deciding')",
                params![status, by, super::now_ms() as i64, result.map(|r| r.to_string()), id],
            )?;
            crate::governance::exposure::follow(c, id, status)?;
            Ok(n > 0)
        })
    }

    /// Bring a proposal's status in line with what its workbook says, from `pending`,
    /// `deciding` or `unknown` (an apply whose outcome was not known), or from `applied` to
    /// `reverted` or `partly_reverted`: the reconciler's and revert's way to settle the index.
    /// False when it was in none of those.
    pub fn resettle_proposal(&self, id: &str, status: &str, by: &str, result: Option<&serde_json::Value>) -> Result<bool> {
        self.txn(|c| {
            let n = c.execute(
                "UPDATE agent_proposals SET status = ?, decided_by = ?, decided_at = ?, result = coalesce(?, result) WHERE id = ?
                   AND (status IN ('pending', 'deciding', 'unknown') OR (status = 'applied' AND ? IN ('reverted', 'partly_reverted')))",
                params![status, by, super::now_ms() as i64, result.map(|r| r.to_string()), id, status],
            )?;
            crate::governance::exposure::follow(c, id, status)?;
            Ok(n > 0)
        })
    }

    /// Claim a pending proposal for deciding (so two approvals cannot both apply it).
    pub fn claim_proposal(&self, id: &str) -> Result<bool> {
        self.txn(|c| Ok(c.execute("UPDATE agent_proposals SET status = 'deciding' WHERE id = ? AND status = 'pending'", params![id])? > 0))
    }
}
