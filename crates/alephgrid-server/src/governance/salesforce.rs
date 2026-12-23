//! Salesforce as a linked source and a change target, through the REST API
//! (docs/CHANGE_TARGETS.md).
//!
//! * **Connect**: the org's My Domain host only (`<name>.my.salesforce.com`), with tokens from
//!   the JWT bearer flow (a connected app's consumer key and private key, as a named user) or
//!   the client credentials flow. A token reply that names another instance is refused.
//! * **Read**: an object's describe for its fields (compound and binary fields are left out),
//!   then one SOQL query, paged by `nextRecordsUrl` (accepted only as a path under the
//!   instance). The key is `Id`, or an external id field the person chooses. The read is pinned
//!   by the largest `SystemModstamp` it saw and the row count; Salesforce has no time travel.
//! * **Write-back** ([`SalesforceTarget`]):
//!   1. every record the change touches is read again just before the write and compared,
//!      field by field, with its reviewed before-image (`SystemModstamp` and
//!      `LastModifiedDate` included, when linked): a record that moved stops the change;
//!   2. the write is one composite request with `allOrNone: true`, so it is all or nothing,
//!      for up to [`ATOMIC_RECORDS`] records. Up to [`CONDITIONAL_RECORDS`] records go one
//!      subrequest each with `If-Unmodified-Since` (the record's `SystemModstamp`, rounded up
//!      to the second): a record changed since fails with 412 and nothing is written. Larger
//!      chunks go through sObject Collections inside the composite request;
//!   3. the idempotency marker is a `Ledger_Apply__c` record whose unique external id
//!      (`Changeset_Key__c`) names the changeset, inserted in the same all-or-none request: a
//!      second attempt fails on it, when the owner made the object.
//!
//!   Changes over [`ATOMIC_RECORDS`] records are **not all or nothing**: they go in several
//!   requests. When a later request fails, the ones before are taken back with the same
//!   conditional path where the records still hold what the change wrote; what cannot be
//!   taken back is recorded as committed at the source and the table is read again.

use std::path::Path;

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use alephgrid_core::sources::{RowChange, RowKind, SourceCommitted, SourceMoved, SourceUnavailable, WritebackRows};
use alephgrid_core::SourceLink;

use super::connectors::{Bearer, Cred, RemoteColumn, RemoteRead, RemoteTable, RowSink};
use super::lake::{LakeConfig, LakeSecret};
use super::outbound::{self, Http, ValueKind};
use super::postgres::SourceEntry;
use super::targets::{check_reviewed, inverse, rows_digest, ChangeTarget, CommitStatus, InDoubt, Intent, TargetCommit, TargetPreview, TargetShape};

/// Most records one changeset writes back to Salesforce.
pub const MAX_ROWS: u64 = 2_000;
/// Records in one all-or-none composite request.
pub const ATOMIC_RECORDS: usize = 200;
/// Records written one subrequest each with `If-Unmodified-Since` (25 subrequests, one for
/// the marker).
pub const CONDITIONAL_RECORDS: usize = 24;
/// Fields one linked object reads at most.
const MAX_FIELDS: usize = 500;
const MARKER_OBJECT: &str = "Ledger_Apply__c";
const MOVED_SHOWN: usize = 5;

// ------------------------------------------------------------------ names

/// A My Domain host: `<name>.my.salesforce.com` (sandboxes included).
pub fn instance_ok(i: &str) -> Result<()> {
    if !outbound::host_with_suffix(i, &[".my.salesforce.com"]) {
        bail!(crate::auth::bad_request("instance is the org's My Domain host (….my.salesforce.com), not a URL"));
    }
    Ok(())
}

/// An API name of an object or field.
fn api_name_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 80 && s.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A record id (15 or 18 characters).
fn id_ok(s: &str) -> bool {
    (s.len() == 15 || s.len() == 18) && s.chars().all(|c| c.is_ascii_alphanumeric())
}

/// A SOQL string literal.
pub fn soql_lit(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// How a field is read, compared and kept, by its describe type; `None`: left out.
pub fn kind_of(sf_type: &str) -> Option<(ValueKind, &'static str)> {
    Some(match sf_type {
        "id" | "reference" | "string" | "picklist" | "multipicklist" | "combobox" | "textarea" | "email" | "phone" | "url" | "encryptedstring" | "time" => (ValueKind::Text, "VARCHAR"),
        "boolean" => (ValueKind::Bool, "BOOLEAN"),
        "int" => (ValueKind::Number, "BIGINT"),
        "double" | "currency" | "percent" => (ValueKind::Number, "DOUBLE"),
        "date" => (ValueKind::Date, "DATE"),
        "datetime" => (ValueKind::DateTime, "TIMESTAMP"),
        _ => return None,
    })
}

/// A field's JSON value as the server keeps it: text, datetimes as UTC `YYYY-MM-DD HH:MM:SS.mmm`.
pub fn text_of(v: &Value, kind: ValueKind) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) if kind == ValueKind::DateTime => Some(outbound::epoch_ms(s).map(outbound::utc_text).unwrap_or_else(|| s.clone())),
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        other => Some(other.to_string()),
    }
}

/// A text value as the JSON Salesforce takes for a field of `kind`.
pub fn json_of(v: Option<&str>, kind: ValueKind, field: &str) -> Result<Value> {
    let Some(s) = v else { return Ok(Value::Null) };
    Ok(match kind {
        ValueKind::Text => json!(s),
        ValueKind::Bool => match s.to_ascii_lowercase().as_str() {
            "true" => json!(true),
            "false" => json!(false),
            _ => bail!(crate::auth::bad_request(format!("{field} takes true or false, not {s:?}"))),
        },
        ValueKind::Number => {
            let f: f64 = s.trim().parse().map_err(|_| crate::auth::bad_request(format!("{field} takes a number, not {s:?}")))?;
            if f.fract() == 0.0 && f.abs() < 9e15 { json!(f as i64) } else { json!(f) }
        }
        ValueKind::Date => json!(s.get(..10).unwrap_or(s)),
        ValueKind::DateTime => json!(outbound::epoch_ms(s).map(outbound::utc_iso).ok_or_else(|| crate::auth::bad_request(format!("{field} takes a date and time, not {s:?}")))?),
    })
}

// ------------------------------------------------------------------ tokens

/// An access token for the read or write credential. Only the configured instance is trusted:
/// a reply naming another one is refused.
pub async fn token(config: &LakeConfig, secret: &LakeSecret, write: bool) -> Result<Zeroizing<String>> {
    let LakeConfig::Salesforce { instance, auth, login_host, user, write_user, .. } = config else { bail!("not a Salesforce connection") };
    let consumer = secret.client_id.clone().ok_or_else(|| crate::auth::conflict("the credential has no consumer key (client_id)"))?;
    let body = if auth == "jwt_bearer" {
        let who = if write { write_user } else { user }.clone().ok_or_else(|| crate::auth::conflict("the credential has no Salesforce user"))?;
        let pem = secret.secret.clone().ok_or_else(|| crate::auth::conflict("the credential has no private key"))?;
        let key = outbound::rsa_key(&pem)?;
        let login = login_host.clone().unwrap_or_else(|| instance.clone()).to_ascii_lowercase();
        let aud = if login == "test.salesforce.com" || instance.contains(".sandbox.") { "https://test.salesforce.com" } else { "https://login.salesforce.com" };
        let now = outbound::now_secs();
        let jwt = outbound::rs256_jwt(&key, &json!({ "alg": "RS256" }), &json!({ "iss": consumer, "sub": who, "aud": aud, "exp": now + 180 }))?;
        let http = Http::new(&login).await?;
        let (s, _, b) = outbound::send_json(http.client.post(http.url(&["services", "oauth2", "token"])?).form(&[("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"), ("assertion", &jwt)]), "getting a Salesforce token").await?;
        if !s.is_success() {
            return Err(outbound::refused(s, &b, "getting a Salesforce token", |b| b["error_description"].as_str().map(str::to_string)));
        }
        b
    } else {
        let cs = secret.client_secret.clone().ok_or_else(|| crate::auth::conflict("the credential has no consumer secret (client_secret)"))?;
        let http = Http::new(instance).await?;
        let (s, _, b) = outbound::send_json(http.client.post(http.url(&["services", "oauth2", "token"])?).form(&[("grant_type", "client_credentials"), ("client_id", consumer.as_str()), ("client_secret", cs.as_str())]), "getting a Salesforce token").await?;
        if !s.is_success() {
            return Err(outbound::refused(s, &b, "getting a Salesforce token", |b| b["error_description"].as_str().map(str::to_string)));
        }
        b
    };
    if let Some(u) = body["instance_url"].as_str() {
        let host = u.trim_start_matches("https://").split('/').next().unwrap_or("");
        if !host.eq_ignore_ascii_case(instance) {
            bail!(crate::auth::bad_request(format!("Salesforce answered for {host}, not the connection's instance {instance}")));
        }
    }
    Ok(Zeroizing::new(body["access_token"].as_str().ok_or_else(|| anyhow!("Salesforce returned no access token"))?.to_string()))
}

// ------------------------------------------------------------------ the REST API

/// What a field of the object is, now.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    pub ty: String,
    pub updateable: bool,
    pub createable: bool,
    pub external_id: bool,
}

/// An org over REST.
pub struct Client {
    http: Http,
    version: String,
    bearer: Bearer,
}

impl Client {
    pub async fn new(config: &LakeConfig, bearer: Bearer) -> Result<Client> {
        let LakeConfig::Salesforce { instance, api_version, .. } = config else { bail!("not a Salesforce connection") };
        Ok(Client { http: Http::new(&instance.to_ascii_lowercase()).await?, version: format!("v{api_version}"), bearer })
    }

    fn url(&self, rest: &[&str]) -> Result<reqwest::Url> {
        let mut segs = vec!["services", "data", self.version.as_str()];
        segs.extend_from_slice(rest);
        self.http.url(&segs)
    }

    async fn call(&self, method: reqwest::Method, url: reqwest::Url, body: Option<&Value>, doing: &str) -> Result<(reqwest::StatusCode, Value)> {
        let mut r = self.http.client.request(method, url).bearer_auth(self.bearer.token()?.as_str()).header("Accept", "application/json");
        if let Some(b) = body {
            r = r.json(b);
        }
        let (s, _, v) = outbound::send_json(r, doing).await?;
        Ok((s, v))
    }

    async fn ok(&self, method: reqwest::Method, url: reqwest::Url, body: Option<&Value>, doing: &str) -> Result<Value> {
        let (s, v) = self.call(method, url, body, doing).await?;
        if !s.is_success() {
            return Err(outbound::refused(s, &v, doing, |b| b[0]["message"].as_str().or(b["message"].as_str()).map(str::to_string)));
        }
        Ok(v)
    }

    /// Every record of a SOQL query (following `nextRecordsUrl` under this instance only), and
    /// the total size Salesforce reports.
    pub async fn soql(&self, q: &str, mut each: impl FnMut(&Value) -> Result<()>) -> Result<u64> {
        let mut u = self.url(&["query"])?;
        u.query_pairs_mut().append_pair("q", q);
        let mut v = self.ok(reqwest::Method::GET, u, None, "querying Salesforce").await?;
        let total = v["totalSize"].as_u64().unwrap_or(0);
        loop {
            for r in v["records"].as_array().into_iter().flatten() {
                each(r)?;
            }
            if v["done"] == true {
                break;
            }
            let next = v["nextRecordsUrl"].as_str().unwrap_or("").to_string();
            let path = next.strip_prefix('/').unwrap_or("");
            if !next.starts_with("/services/data/v") || next.contains("..") || next.contains("//") || !path.chars().all(|c| c.is_ascii_alphanumeric() || "/.-_".contains(c)) {
                bail!("Salesforce gave a next page outside its own API ({next:?})");
            }
            let segs: Vec<&str> = path.split('/').collect();
            v = self.ok(reqwest::Method::GET, self.http.url(&segs)?, None, "querying Salesforce").await?;
        }
        Ok(total)
    }

    pub async fn list(&mut self) -> Result<Vec<SourceEntry>> {
        let v = self.ok(reqwest::Method::GET, self.url(&["sobjects"])?, None, "listing Salesforce objects").await?;
        Ok(v["sobjects"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|o| o["queryable"] == true && o["name"].as_str().is_some_and(api_name_ok) && o["name"] != MARKER_OBJECT)
            .take(1000)
            .map(|o| SourceEntry {
                schema: "sobjects".into(),
                table: o["name"].as_str().unwrap_or("").into(),
                kind: if o["updateable"] == true { "table".into() } else { "view".into() },
                key: vec!["Id".into()],
                estimated_rows: -1,
            })
            .collect())
    }

    /// The object's fields now (kept kinds only).
    pub async fn fields(&self, object: &str) -> Result<(Vec<Field>, bool)> {
        if !api_name_ok(object) {
            bail!(crate::auth::bad_request(format!("{object:?} is not a Salesforce object name")));
        }
        let (s, v) = self.call(reqwest::Method::GET, self.url(&["sobjects", object, "describe"])?, None, "describing a Salesforce object").await?;
        if s.as_u16() == 404 {
            bail!(crate::auth::not_found(format!("Salesforce has no object {object} this connection may read")));
        }
        if !s.is_success() {
            return Err(outbound::refused(s, &v, "describing a Salesforce object", |b| b[0]["message"].as_str().map(str::to_string)));
        }
        let fields = v["fields"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|f| f["name"].as_str().is_some_and(api_name_ok) && kind_of(f["type"].as_str().unwrap_or("")).is_some())
            .take(MAX_FIELDS)
            .map(|f| Field {
                name: f["name"].as_str().unwrap_or("").into(),
                ty: f["type"].as_str().unwrap_or("").into(),
                updateable: f["updateable"] == true && f["calculated"] != true,
                createable: f["createable"] == true && f["calculated"] != true,
                external_id: f["externalId"] == true,
            })
            .collect();
        Ok((fields, v["updateable"] == true))
    }

    pub async fn describe(&mut self, _schema: &str, object: &str) -> Result<RemoteTable> {
        let (fields, updateable) = self.fields(object).await?;
        if !fields.iter().any(|f| f.name == "Id") {
            bail!(crate::auth::bad_request(format!("{object} has no Id field this connection may read")));
        }
        let columns = fields
            .iter()
            .map(|f| {
                let (_, duck) = kind_of(&f.ty).unwrap_or((ValueKind::Text, "VARCHAR"));
                RemoteColumn { name: f.name.clone(), ty: f.ty.clone(), key: f.name == "Id", writable: f.updateable, duck: duck.into() }
            })
            .collect();
        Ok(RemoteTable { schema: "sobjects".into(), table: object.into(), view: !updateable, columns })
    }

    pub async fn read(&mut self, t: &RemoteTable, out: &Path) -> Result<RemoteRead> {
        let kinds: Vec<(String, ValueKind)> = t.columns.iter().map(|c| (c.name.clone(), kind_of(&c.ty).map(|k| k.0).unwrap_or(ValueKind::Text))).collect();
        let q = format!("SELECT {} FROM {}", kinds.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", "), t.table);
        let ndjson = out.with_extension("ndjson");
        let mut sink = RowSink::create(&ndjson, t.columns.len())?;
        let modstamp = kinds.iter().position(|(n, _)| n == "SystemModstamp");
        let mut high: Option<String> = None;
        let total = self
            .soql(&q, |r| {
                let row = record_row(r, &kinds);
                if let Some(Some(m)) = modstamp.map(|i| row[i].clone()) {
                    if high.as_ref().is_none_or(|h| &m > h) {
                        high = Some(m);
                    }
                }
                sink.push(&row)
            })
            .await?;
        let rows = super::connectors::finish_read(sink, &ndjson, out, &t.columns).await?;
        Ok(RemoteRead {
            rows,
            source_rows: rows.max(total),
            snapshot: format!("modstamp:{}|rows:{total}", high.clone().unwrap_or_default()),
            high_water: high,
            replay: "a Salesforce read is pinned by the largest SystemModstamp it saw and the row count; Salesforce has no time travel".into(),
        })
    }

    /// The current rows of the records `ids`, by id, as the server keeps them.
    async fn current(&self, object: &str, kinds: &[(String, ValueKind)], field: &str, ids: &[String]) -> Result<std::collections::HashMap<String, Vec<Option<String>>>> {
        let at = kinds.iter().position(|(n, _)| n == field).ok_or_else(|| anyhow!("the link has no {field} column"))?;
        let mut out = std::collections::HashMap::new();
        for chunk in ids.chunks(200) {
            let list: Vec<String> = chunk.iter().map(|i| soql_lit(i)).collect();
            let q = format!("SELECT {} FROM {object} WHERE {field} IN ({})", kinds.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", "), list.join(", "));
            self.soql(&q, |r| {
                let row = record_row(r, kinds);
                if let Some(Some(k)) = row.get(at).cloned() {
                    out.insert(k, row);
                }
                Ok(())
            })
            .await?;
        }
        Ok(out)
    }

    /// Whether the owner made the marker object.
    async fn has_marker(&self) -> bool {
        match self.url(&["sobjects", MARKER_OBJECT, "describe"]) {
            Ok(u) => matches!(self.call(reqwest::Method::GET, u, None, "looking for the marker object").await, Ok((s, _)) if s.is_success()),
            Err(_) => false,
        }
    }
}

/// One record's values in `kinds` order.
fn record_row(r: &Value, kinds: &[(String, ValueKind)]) -> Vec<Option<String>> {
    kinds.iter().map(|(n, k)| text_of(&r[n.as_str()], *k)).collect()
}

// ------------------------------------------------------------------ the write

/// What a write needs to know: the object, its columns in the link's order, the key.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteSpec {
    pub object: String,
    pub version: String,
    pub columns: Vec<(String, ValueKind)>,
    /// The key column (`Id`, or an external id).
    pub key: usize,
    /// The `Id` column.
    pub id: usize,
    /// Columns that may be set on an update / given on an insert.
    pub updateable: Vec<bool>,
    pub createable: Vec<bool>,
    /// `SystemModstamp`, else `LastModifiedDate`: the precondition of each record.
    pub stamp: Option<usize>,
}

impl WriteSpec {
    pub fn of(link: &SourceLink, fields: &[Field], version: &str) -> Result<WriteSpec> {
        let mut columns = Vec::new();
        let (mut updateable, mut createable) = (Vec::new(), Vec::new());
        for c in &link.columns {
            let f = fields.iter().find(|f| f.name == c.source).ok_or_else(|| crate::auth::bad_request(format!("Salesforce's field {:?} is gone since {} was linked; link it again", c.source, link.qualified())))?;
            if f.ty != c.source_type {
                bail!(crate::auth::bad_request(format!("Salesforce's field {:?} is now {} (it was {}); link the object again", c.source, f.ty, c.source_type)));
            }
            columns.push((c.source.clone(), kind_of(&f.ty).map(|k| k.0).unwrap_or(ValueKind::Text)));
            updateable.push(f.updateable);
            createable.push(f.createable);
        }
        let keys: Vec<usize> = link.columns.iter().enumerate().filter(|(_, c)| c.key).map(|(i, _)| i).collect();
        let [key] = keys[..] else { bail!(crate::auth::bad_request("a Salesforce link writes back by one key field (Id or an external id)")) };
        let id = columns.iter().position(|(n, _)| n == "Id").ok_or_else(|| crate::auth::bad_request("the link has no Id column; link the object again"))?;
        if key != id && !fields.iter().any(|f| f.name == columns[key].0 && f.external_id) {
            bail!(crate::auth::bad_request(format!("{:?} is not an external id field; Salesforce writes back by Id or an external id", columns[key].0)));
        }
        let stamp = columns.iter().position(|(n, _)| n == "SystemModstamp").or_else(|| columns.iter().position(|(n, _)| n == "LastModifiedDate"));
        Ok(WriteSpec { object: link.source_table.clone(), version: version.into(), columns, key, id, updateable, createable, stamp })
    }

    fn path(&self, rest: &[&str]) -> String {
        let mut p = format!("/services/data/{}", self.version);
        for r in rest {
            p.push('/');
            p.push_str(r);
        }
        p
    }

    fn key_text(&self, r: &RowChange) -> String {
        let image = if r.kind == RowKind::Insert { &r.after } else { &r.before };
        format!("{}={}", self.columns[self.key].0, image.get(self.key).cloned().flatten().unwrap_or_else(|| "NULL".into()))
    }

    /// The fields an update sets (changed and updateable) as JSON; refused when one cannot be set.
    fn update_body(&self, r: &RowChange) -> Result<serde_json::Map<String, Value>> {
        let mut m = serde_json::Map::new();
        for (i, (name, kind)) in self.columns.iter().enumerate() {
            if r.before.get(i) != r.after.get(i) {
                if !self.updateable[i] {
                    bail!(crate::auth::bad_request(format!("this change sets {name}, which Salesforce does not let this user change")));
                }
                m.insert(name.clone(), json_of(r.after.get(i).and_then(|v| v.as_deref()), *kind, name)?);
            }
        }
        Ok(m)
    }

    /// The fields a new record gives (createable and not empty).
    fn insert_body(&self, r: &RowChange) -> Result<serde_json::Map<String, Value>> {
        let mut m = serde_json::Map::new();
        for (i, (name, kind)) in self.columns.iter().enumerate() {
            let v = r.after.get(i).and_then(|v| v.as_deref());
            if v.is_some() && self.createable[i] {
                m.insert(name.clone(), json_of(v, *kind, name)?);
            }
        }
        Ok(m)
    }

    /// `If-Unmodified-Since` of a record: its stamp rounded up to the next whole second.
    fn precondition(&self, r: &RowChange) -> Option<String> {
        let ms = outbound::epoch_ms(r.before.get(self.stamp?)?.as_deref()?)?;
        Some(outbound::http_date((ms + 999).div_euclid(1000)))
    }

    fn record_id<'a>(&self, r: &'a RowChange) -> Option<&'a str> {
        r.before.get(self.id).and_then(|v| v.as_deref()).filter(|i| id_ok(i))
    }
}

/// The marker record of one write.
pub struct Marker {
    pub key: String,
    pub attempt: String,
    pub digest: String,
    pub workbook: String,
}

/// One all-or-none composite request for `rows` (positions `ords` in the change): per-record
/// subrequests with `If-Unmodified-Since` when `conditional`, else sObject Collections.
pub fn composite_body(spec: &WriteSpec, rows: &[(usize, &RowChange)], marker: Option<&Marker>, conditional: bool) -> Result<Value> {
    let mut subs = Vec::new();
    if let Some(m) = marker {
        subs.push(json!({ "method": "POST", "url": spec.path(&["sobjects", MARKER_OBJECT]), "referenceId": "marker",
                          "body": { "Changeset_Key__c": m.key, "Attempt__c": m.attempt, "Digest__c": m.digest, "Workbook__c": m.workbook } }));
    }
    let missing_id = |r: &RowChange| crate::auth::bad_request(format!("the record {} has no Id in the link; refresh the table", spec.key_text(r)));
    if conditional {
        for (ord, r) in rows {
            let mut sub = match r.kind {
                RowKind::Update => {
                    let id = spec.record_id(r).ok_or_else(|| missing_id(r))?;
                    json!({ "method": "PATCH", "url": spec.path(&["sobjects", &spec.object, id]), "body": Value::Object(spec.update_body(r)?) })
                }
                RowKind::Delete => {
                    let id = spec.record_id(r).ok_or_else(|| missing_id(r))?;
                    json!({ "method": "DELETE", "url": spec.path(&["sobjects", &spec.object, id]) })
                }
                RowKind::Insert => json!({ "method": "POST", "url": spec.path(&["sobjects", &spec.object]), "body": Value::Object(spec.insert_body(r)?) }),
            };
            sub["referenceId"] = json!(format!("r{ord}"));
            if r.kind != RowKind::Insert {
                if let Some(h) = spec.precondition(r) {
                    sub["httpHeaders"] = json!({ "If-Unmodified-Since": h });
                }
            }
            subs.push(sub);
        }
    } else {
        let attrs = json!({ "type": spec.object });
        let mut updates = Vec::new();
        let mut inserts = Vec::new();
        let mut deletes = Vec::new();
        for (_, r) in rows {
            match r.kind {
                RowKind::Update => {
                    let mut m = spec.update_body(r)?;
                    m.insert("attributes".into(), attrs.clone());
                    m.insert("Id".into(), json!(spec.record_id(r).ok_or_else(|| missing_id(r))?));
                    updates.push(Value::Object(m));
                }
                RowKind::Insert => {
                    let mut m = spec.insert_body(r)?;
                    m.insert("attributes".into(), attrs.clone());
                    inserts.push(Value::Object(m));
                }
                RowKind::Delete => deletes.push(spec.record_id(r).ok_or_else(|| missing_id(r))?.to_string()),
            }
        }
        if !updates.is_empty() {
            subs.push(json!({ "method": "PATCH", "url": spec.path(&["composite", "sobjects"]), "referenceId": "updates", "body": { "allOrNone": true, "records": updates } }));
        }
        if !inserts.is_empty() {
            subs.push(json!({ "method": "POST", "url": spec.path(&["composite", "sobjects"]), "referenceId": "inserts", "body": { "allOrNone": true, "records": inserts } }));
        }
        if !deletes.is_empty() {
            subs.push(json!({ "method": "DELETE", "url": format!("{}?ids={}&allOrNone=true", spec.path(&["composite", "sobjects"]), deletes.join(",")), "referenceId": "deletes" }));
        }
    }
    Ok(json!({ "allOrNone": true, "compositeRequest": subs }))
}

/// How a composite request ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// Every subrequest succeeded: the new records' ids, by position in the request's rows.
    Done(Vec<Option<String>>),
    Moved(String),
    Already,
    Busy(String),
    Failed(String),
}

/// Read a composite reply.
pub fn outcome(reply: &Value, rows: &[(usize, &RowChange)], conditional: bool) -> Outcome {
    let subs: Vec<&Value> = reply["compositeResponse"].as_array().map(|a| a.iter().collect()).unwrap_or_default();
    if subs.is_empty() {
        return Outcome::Failed("Salesforce gave no composite reply".into());
    }
    let mut codes: Vec<(String, String, String)> = Vec::new(); // (reference, code, message)
    let mut precondition = false;
    for s in &subs {
        let reference = s["referenceId"].as_str().unwrap_or("").to_string();
        if s["httpStatusCode"].as_u64() == Some(412) {
            precondition = true;
        }
        let errors: Vec<&Value> = match &s["body"] {
            Value::Array(items) => items.iter().flat_map(|i| if i.get("errors").is_some() { i["errors"].as_array().map(|e| e.iter().collect::<Vec<_>>()).unwrap_or_default() } else if i.get("errorCode").is_some() { vec![i] } else { vec![] }).collect(),
            _ => vec![],
        };
        for e in errors {
            let code = e["errorCode"].as_str().or(e["statusCode"].as_str()).unwrap_or("").to_string();
            codes.push((reference.clone(), code, e["message"].as_str().unwrap_or("").to_string()));
        }
    }
    let real: Vec<&(String, String, String)> = codes.iter().filter(|(_, c, _)| !matches!(c.as_str(), "PROCESSING_HALTED" | "ALL_OR_NONE_OPERATION_ROLLED_BACK")).collect();
    if precondition || real.iter().any(|(r, c, _)| r != "marker" && matches!(c.as_str(), "ENTITY_IS_DELETED" | "NOT_FOUND" | "INVALID_CROSS_REFERENCE_KEY" | "DUPLICATE_VALUE" | "PRECONDITION_FAILED")) {
        return Outcome::Moved(real.first().map(|x| x.2.clone()).unwrap_or_else(|| "a record changed since it was checked (412)".into()));
    }
    if real.iter().any(|(r, c, _)| r == "marker" && c == "DUPLICATE_VALUE") {
        return Outcome::Already;
    }
    if let Some((_, c, m)) = real.iter().find(|(_, c, _)| matches!(c.as_str(), "UNABLE_TO_LOCK_ROW" | "REQUEST_LIMIT_EXCEEDED" | "SERVER_UNAVAILABLE")) {
        return Outcome::Busy(format!("{c}: {m}"));
    }
    if let Some((_, c, m)) = real.first() {
        return Outcome::Failed(format!("{c}: {m}"));
    }
    if subs.iter().any(|s| s["httpStatusCode"].as_u64().unwrap_or(500) >= 300) {
        return Outcome::Failed("a subrequest failed without a reason".into());
    }
    // The new records' ids.
    let mut ids = vec![None; rows.len()];
    if conditional {
        for (n, (ord, r)) in rows.iter().enumerate() {
            if r.kind == RowKind::Insert {
                ids[n] = subs.iter().find(|s| s["referenceId"] == format!("r{ord}")).and_then(|s| s["body"]["id"].as_str().map(str::to_string));
            }
        }
    } else if let Some(s) = subs.iter().find(|s| s["referenceId"] == "inserts") {
        let made: Vec<Option<String>> = s["body"].as_array().into_iter().flatten().map(|x| x["id"].as_str().map(str::to_string)).collect();
        let mut it = made.into_iter();
        for (n, (_, r)) in rows.iter().enumerate() {
            if r.kind == RowKind::Insert {
                ids[n] = it.next().flatten();
            }
        }
    }
    Outcome::Done(ids)
}

/// The requests a change goes in: one when it is small enough to be all or nothing.
pub fn chunks(rows: &WritebackRows) -> Vec<Vec<(usize, &RowChange)>> {
    let all: Vec<(usize, &RowChange)> = rows.rows.iter().enumerate().collect();
    all.chunks(ATOMIC_RECORDS).map(|c| c.to_vec()).collect()
}

/// A linked Salesforce object as a [`ChangeTarget`].
pub struct SalesforceTarget {
    cred: Cred,
    link: SourceLink,
    client: Option<Client>,
}

impl SalesforceTarget {
    pub fn new(cred: Cred, link: SourceLink, _local_types: Vec<String>) -> SalesforceTarget {
        SalesforceTarget { cred, link, client: None }
    }

    async fn client(&mut self) -> Result<&mut Client> {
        if self.client.is_none() {
            let bearer = self.cred.bearer().await?;
            self.client = Some(Client::new(&self.cred.config, bearer).await?);
        }
        self.client.as_mut().ok_or_else(|| anyhow!("no client"))
    }

    async fn spec(&mut self) -> Result<WriteSpec> {
        let object = self.link.source_table.clone();
        let c = self.client().await?;
        let (fields, _) = c.fields(&object).await?;
        let version = c.version.clone();
        WriteSpec::of(&self.link, &fields, &version)
    }

    /// The records of `rows` that moved: changed since their before-image, gone, or (new
    /// records) a key already taken.
    async fn moved(&mut self, spec: &WriteSpec, rows: &[RowChange]) -> Result<Vec<usize>> {
        let ids: Vec<String> = rows.iter().filter(|r| r.kind != RowKind::Insert).filter_map(|r| spec.record_id(r).map(str::to_string)).collect();
        let new_keys: Vec<String> = rows.iter().filter(|r| r.kind == RowKind::Insert).filter_map(|r| r.after.get(spec.key).cloned().flatten()).collect();
        let c = self.client().await?;
        let now = c.current(&spec.object, &spec.columns, "Id", &ids).await?;
        let taken = if new_keys.is_empty() { Default::default() } else { c.current(&spec.object, &spec.columns, &spec.columns[spec.key].0, &new_keys).await? };
        let mut moved = Vec::new();
        for (i, r) in rows.iter().enumerate() {
            let ok = match r.kind {
                RowKind::Insert => r.after.get(spec.key).cloned().flatten().is_some_and(|k| !taken.contains_key(&k)),
                _ => match spec.record_id(r).and_then(|id| now.get(id)) {
                    None => false,
                    Some(cur) => spec.columns.iter().enumerate().all(|(j, (_, kind))| outbound::same_value(*kind, r.before.get(j).and_then(|v| v.as_deref()), cur.get(j).and_then(|v| v.as_deref()), false)),
                },
            };
            if !ok {
                moved.push(i);
            }
        }
        Ok(moved)
    }

    fn moved_reason(&self, spec: &WriteSpec, rows: &[RowChange], moved: &[usize]) -> String {
        let shown: Vec<String> = moved.iter().take(MOVED_SHOWN).map(|&i| spec.key_text(&rows[i])).collect();
        format!(
            "Salesforce moved since this change was reviewed: in {} records changed, went, or a new record's key is taken ({}{}). Nothing was written, there or here. Refresh the table and ask for the change again.",
            spec.object,
            shown.join(", "),
            if moved.len() > MOVED_SHOWN { " and more" } else { "" }
        )
    }

    /// Write one composite request; `Ok(ids)` when it committed.
    async fn send(&mut self, body: &Value, rows: &[(usize, &RowChange)], conditional: bool) -> Result<Outcome> {
        let c = self.client().await?;
        let (s, reply) = c.call(reqwest::Method::POST, c.url(&["composite"])?, Some(body), "writing to Salesforce").await?;
        if !s.is_success() {
            return Err(outbound::refused(s, &reply, "writing to Salesforce", |b| b[0]["message"].as_str().map(str::to_string)));
        }
        Ok(outcome(&reply, rows, conditional))
    }

    /// The rows as Salesforce holds them now, for the records `rows` wrote (`new_ids` for the
    /// new ones); deletes keep their before-image.
    async fn images(&mut self, spec: &WriteSpec, rows: &[RowChange], new_ids: &[Option<String>]) -> Result<Vec<Option<Vec<Option<String>>>>> {
        let mut ids: Vec<String> = Vec::new();
        for (i, r) in rows.iter().enumerate() {
            match r.kind {
                RowKind::Update => ids.extend(spec.record_id(r).map(str::to_string)),
                RowKind::Insert => ids.extend(new_ids.get(i).cloned().flatten()),
                RowKind::Delete => {}
            }
        }
        let c = self.client().await?;
        let now = c.current(&spec.object, &spec.columns, "Id", &ids).await?;
        Ok(rows
            .iter()
            .enumerate()
            .map(|(i, r)| match r.kind {
                RowKind::Delete => Some(r.before.clone()),
                RowKind::Update => spec.record_id(r).and_then(|id| now.get(id).cloned()),
                RowKind::Insert => new_ids.get(i).cloned().flatten().and_then(|id| now.get(&id).cloned()),
            })
            .collect())
    }

    async fn marker_keys(&mut self, like: &str) -> Result<Vec<(String, String)>> {
        let c = self.client().await?;
        if !c.has_marker().await {
            return Ok(vec![]);
        }
        let mut out = Vec::new();
        c.soql(&format!("SELECT Changeset_Key__c, Attempt__c FROM {MARKER_OBJECT} WHERE Changeset_Key__c LIKE {}", soql_lit(like)), |r| {
            out.push((r["Changeset_Key__c"].as_str().unwrap_or("").to_string(), r["Attempt__c"].as_str().unwrap_or("").to_string()));
            Ok(())
        })
        .await?;
        Ok(out)
    }
}

/// Whether marker keys `<changeset>#i/n` cover every part 1..=n.
pub fn complete(keys: &[String]) -> bool {
    let parts: Vec<(usize, usize)> = keys.iter().filter_map(|k| k.rsplit_once('#')).filter_map(|(_, p)| p.split_once('/')).filter_map(|(i, n)| Some((i.parse().ok()?, n.parse().ok()?))).collect();
    let Some(&(_, n)) = parts.first() else { return false };
    n > 0 && (1..=n).all(|i| parts.iter().any(|&(j, m)| j == i && m == n))
}

impl ChangeTarget for SalesforceTarget {
    fn kind(&self) -> &'static str {
        "salesforce"
    }

    async fn describe(&mut self) -> Result<TargetShape> {
        let object = self.link.source_table.clone();
        let t = self.client().await?.describe("sobjects", &object).await?;
        Ok(TargetShape { columns: t.columns.iter().map(|c| (c.name.clone(), c.ty.clone(), c.key)).collect(), snapshot: None })
    }

    async fn preview(&mut self, rows: &WritebackRows) -> Result<TargetPreview> {
        let digest = rows_digest(rows);
        let spec = self.spec().await?;
        let checked = rows.rows.len().min(ATOMIC_RECORDS * 5);
        let moved = self.moved(&spec, &rows.rows[..checked]).await?;
        Ok(TargetPreview { digest, moved, checked })
    }

    async fn applied(&mut self, workbook: &str, changeset: &str) -> Result<Option<String>> {
        let found = self.marker_keys(&format!("{workbook}:{changeset}#%")).await?;
        let keys: Vec<String> = found.iter().map(|(k, _)| k.clone()).collect();
        Ok(if complete(&keys) { found.first().map(|(_, a)| format!("sf:{a}")) } else { None })
    }

    async fn status(&mut self, commit_id: &str) -> Result<CommitStatus> {
        let Some(attempt) = commit_id.strip_prefix("sf:").filter(|a| !a.is_empty() && a.chars().all(|c| c.is_ascii_alphanumeric())) else { return Ok(CommitStatus::Unknown) };
        if !self.client().await?.has_marker().await {
            return Ok(CommitStatus::Unknown);
        }
        let mut keys = Vec::new();
        self.client()
            .await?
            .soql(&format!("SELECT Changeset_Key__c FROM {MARKER_OBJECT} WHERE Attempt__c = {}", soql_lit(attempt)), |r| {
                keys.push(r["Changeset_Key__c"].as_str().unwrap_or("").to_string());
                Ok(())
            })
            .await?;
        // The id is recorded before the first request: no marker, nothing committed; some of
        // the parts only, partly committed (the table is read again).
        Ok(if keys.is_empty() { CommitStatus::Aborted } else if complete(&keys) { CommitStatus::Committed } else { CommitStatus::Unknown })
    }

    async fn apply(&mut self, rows: &WritebackRows, reviewed: Option<&str>, intent: &mut Intent<'_>) -> Result<TargetCommit> {
        let digest = check_reviewed(rows, reviewed)?;
        let spec = self.spec().await?;
        if rows.rows.iter().any(|r| r.kind == RowKind::Insert) && spec.key == spec.id {
            bail!(crate::auth::bad_request(format!("new {} records need an external id key; link the object with one to add records", spec.object)));
        }
        // Read every touched record again and compare it with what was reviewed.
        let moved = self.moved(&spec, &rows.rows).await?;
        if !moved.is_empty() {
            bail!(SourceMoved(self.moved_reason(&spec, &rows.rows, &moved)));
        }
        let marker = self.client().await?.has_marker().await;
        let parts = chunks(rows);
        let n = parts.len();
        let conditional = rows.rows.len() <= CONDITIONAL_RECORDS;
        let commit_id = format!("sf:{}", intent.attempt);
        if let Err(e) = (intent.record)(&commit_id) {
            bail!(SourceUnavailable(format!("The ledger could not record this attempt ({e:#}), so nothing was written to Salesforce. Try again.")));
        }
        let mut new_ids: Vec<Option<String>> = vec![None; rows.rows.len()];
        let mut done_parts = 0usize;
        for (i, part) in parts.iter().enumerate() {
            let m = marker.then(|| Marker { key: format!("{}:{}#{}/{n}", intent.workbook, intent.changeset, i + 1), attempt: intent.attempt.to_string(), digest: digest.clone(), workbook: intent.workbook.to_string() });
            let body = composite_body(&spec, part, m.as_ref(), conditional)?;
            let sent = self.send(&body, part, conditional).await;
            let fail = match sent {
                Ok(Outcome::Done(ids)) => {
                    for (k, (ord, _)) in part.iter().enumerate() {
                        new_ids[*ord] = ids.get(k).cloned().flatten();
                    }
                    done_parts += 1;
                    continue;
                }
                Ok(Outcome::Moved(why)) => anyhow!(SourceMoved(format!("Salesforce refused the change: a record changed since it was checked ({why}). Refresh the table and ask for the change again."))),
                Ok(Outcome::Already) => anyhow!(SourceUnavailable("Salesforce already holds this change: an earlier attempt committed it. Approve it again to finish recording it here.".into())),
                Ok(Outcome::Busy(why)) => anyhow!(SourceUnavailable(format!("Salesforce is busy ({why}); nothing more was written. Try again."))),
                Ok(Outcome::Failed(why)) => anyhow!("Salesforce refused the change: {why}"),
                Err(e) if done_parts == 0 && outbound::maybe_sent(&e) => return Err(e.context(InDoubt(commit_id))),
                Err(e) => e,
            };
            if done_parts == 0 {
                return Err(fail);
            }
            // A saga: take back the parts that committed, newest first, each only where the
            // records still hold what the change wrote.
            let wrote: Vec<RowChange> = parts[..done_parts].iter().flatten().map(|(_, r)| (*r).clone()).collect();
            let ids: Vec<Option<String>> = parts[..done_parts].iter().flatten().map(|(o, _)| new_ids[*o].clone()).collect();
            let back = match self.images(&spec, &wrote, &ids).await {
                Ok(images) => {
                    let mut held = WritebackRows { table: rows.table.clone(), columns: rows.columns.clone(), key: rows.key.clone(), rows: wrote.clone() };
                    for (r, img) in held.rows.iter_mut().zip(images) {
                        if let Some(img) = img {
                            if r.kind == RowKind::Delete { r.before = img } else { r.after = img }
                        }
                    }
                    let undo = inverse(&held);
                    let mut ok = true;
                    for part in chunks(&undo) {
                        let body = composite_body(&spec, &part, None, part.len() <= CONDITIONAL_RECORDS)?;
                        if !matches!(self.send(&body, &part, part.len() <= CONDITIONAL_RECORDS).await, Ok(Outcome::Done(_))) {
                            ok = false;
                            break;
                        }
                    }
                    ok
                }
                Err(_) => false,
            };
            if back {
                return Err(fail.context(format!("Salesforce took {done_parts} of {n} requests before refusing the rest; they were taken back, so nothing remains written")));
            }
            bail!(SourceCommitted {
                source: json!({ "transaction": commit_id, "parts": n, "committed_parts": done_parts, "table": spec.object }),
                error: format!("Salesforce took {done_parts} of {n} requests of this change before refusing the rest ({fail:#}), and taking them back was refused. The table is read again."),
            });
        }
        let images = self.images(&spec, &rows.rows, &new_ids).await.unwrap_or_else(|_| vec![None; rows.rows.len()]);
        let (inserted, updated, deleted) = rows.counts();
        let records: Vec<String> = rows.rows.iter().enumerate().filter_map(|(i, r)| spec.record_id(r).map(str::to_string).or(new_ids[i].clone())).take(50).collect();
        let details = json!({ "evidence": if marker { "marker records and record ids" } else { "record ids" }, "records": records, "requests": n, "all_or_nothing": n == 1,
                              "conditional_headers": conditional && spec.stamp.is_some() });
        let mut commit = TargetCommit {
            id: commit_id,
            at: Some(outbound::utc_iso(crate::auth::now_ms() as i64)),
            inserted,
            updated,
            deleted,
            method: if n > 1 { "composite_parts".into() } else if conditional { "composite_conditional".into() } else { "composite_collections".into() },
            digest,
            returned_digest: None,
            marker,
            log_position: None,
            images,
            details,
        };
        commit.returned_digest = Some(rows_digest(&super::targets::target_images(rows, &commit)));
        Ok(commit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> Option<String> {
        Some(v.into())
    }

    fn spec(key: usize) -> WriteSpec {
        WriteSpec {
            object: "Account".into(),
            version: "v62.0".into(),
            columns: vec![("Id".into(), ValueKind::Text), ("Name".into(), ValueKind::Text), ("AnnualRevenue".into(), ValueKind::Number), ("SystemModstamp".into(), ValueKind::DateTime), ("Ext__c".into(), ValueKind::Text)],
            key,
            id: 0,
            updateable: vec![false, true, true, false, true],
            createable: vec![false, true, true, false, true],
            stamp: Some(3),
        }
    }

    fn update() -> RowChange {
        RowChange {
            kind: RowKind::Update,
            before: vec![s("001000000000001AAA"), s("Acme"), s("1000.0"), s("2026-12-01 10:00:00.250"), s("A-1")],
            after: vec![s("001000000000001AAA"), s("Acme Ltd"), s("1000.0"), s("2026-12-01 10:00:00.250"), s("A-1")],
        }
    }

    #[test]
    fn names_literals_and_values() {
        assert!(instance_ok("acme.my.salesforce.com").is_ok() && instance_ok("acme--dev.sandbox.my.salesforce.com").is_ok());
        assert!(instance_ok("evil.example").is_err() && instance_ok("acme.salesforce.com").is_err());
        assert_eq!(soql_lit("O'Brien\\"), "'O\\'Brien\\\\'");
        assert!(api_name_ok("Ledger_Apply__c") && !api_name_ok("1x") && !api_name_ok("a b"));
        assert_eq!(text_of(&json!("2026-12-01T10:00:00.250+0000"), ValueKind::DateTime).as_deref(), Some("2026-12-01 10:00:00.250"));
        assert_eq!(text_of(&json!(true), ValueKind::Bool).as_deref(), Some("true"));
        assert_eq!(json_of(Some("1000.0"), ValueKind::Number, "x").unwrap(), json!(1000));
        assert_eq!(json_of(Some("2026-12-01 10:00:00.250"), ValueKind::DateTime, "x").unwrap(), json!("2026-12-01T10:00:00.250Z"));
        assert!(json_of(Some("maybe"), ValueKind::Bool, "x").is_err());
        assert_eq!(kind_of("address"), None);
    }

    #[test]
    fn small_changes_are_one_request_with_a_precondition_per_record() {
        let r = update();
        let m = Marker { key: "wb:cs#1/1".into(), attempt: "a1".into(), digest: "d".into(), workbook: "wb".into() };
        let body = composite_body(&spec(0), &[(0, &r)], Some(&m), true).unwrap();
        assert_eq!(body["allOrNone"], true);
        let subs = body["compositeRequest"].as_array().unwrap();
        assert_eq!(subs[0]["url"], "/services/data/v62.0/sobjects/Ledger_Apply__c");
        assert_eq!(subs[0]["body"]["Changeset_Key__c"], "wb:cs#1/1");
        assert_eq!(subs[1]["method"], "PATCH");
        assert_eq!(subs[1]["url"], "/services/data/v62.0/sobjects/Account/001000000000001AAA");
        assert_eq!(subs[1]["body"], json!({ "Name": "Acme Ltd" }), "only the changed field");
        // 10:00:00.250 rounds up to 10:00:01.
        assert_eq!(subs[1]["httpHeaders"]["If-Unmodified-Since"], "Tue, 01 Dec 2026 10:00:01 GMT");
    }

    #[test]
    fn larger_changes_use_collections_and_over_200_are_several_requests() {
        let r = update();
        let del = RowChange { kind: RowKind::Delete, before: update().before, after: vec![] };
        let body = composite_body(&spec(0), &[(0, &r), (1, &del)], None, false).unwrap();
        let subs = body["compositeRequest"].as_array().unwrap();
        assert_eq!(subs[0]["url"], "/services/data/v62.0/composite/sobjects");
        assert_eq!(subs[0]["body"]["allOrNone"], true);
        assert_eq!(subs[0]["body"]["records"][0]["attributes"]["type"], "Account");
        assert_eq!(subs[1]["method"], "DELETE");
        assert!(subs[1]["url"].as_str().unwrap().ends_with("?ids=001000000000001AAA&allOrNone=true"));
        let many = WritebackRows { table: "t".into(), columns: vec![], key: vec![0], rows: vec![update(); 450] };
        let parts = chunks(&many);
        assert_eq!(parts.iter().map(|p| p.len()).collect::<Vec<_>>(), vec![200, 200, 50]);
        assert_eq!(parts[1][0].0, 200, "positions follow the change");
        // A change to a field Salesforce does not let the user set is refused.
        let mut bad = update();
        bad.after[3] = s("2027-01-01 00:00:00.000");
        assert!(composite_body(&spec(0), &[(0, &bad)], None, true).is_err());
    }

    #[test]
    fn replies_keep_their_meaning() {
        let r = update();
        let rows = [(0usize, &r)];
        let ok = json!({ "compositeResponse": [{ "referenceId": "marker", "httpStatusCode": 201, "body": { "id": "a01", "success": true } }, { "referenceId": "r0", "httpStatusCode": 204, "body": null }] });
        assert_eq!(outcome(&ok, &rows, true), Outcome::Done(vec![None]));
        let stale = json!({ "compositeResponse": [{ "referenceId": "r0", "httpStatusCode": 412, "body": [{ "errorCode": "PRECONDITION_FAILED", "message": "changed" }] }] });
        assert!(matches!(outcome(&stale, &rows, true), Outcome::Moved(_)));
        let twice = json!({ "compositeResponse": [{ "referenceId": "marker", "httpStatusCode": 400, "body": [{ "errorCode": "DUPLICATE_VALUE", "message": "duplicate" }] }, { "referenceId": "r0", "httpStatusCode": 400, "body": [{ "errorCode": "PROCESSING_HALTED", "message": "" }] }] });
        assert_eq!(outcome(&twice, &rows, true), Outcome::Already);
        let locked = json!({ "compositeResponse": [{ "referenceId": "updates", "httpStatusCode": 200, "body": [{ "success": false, "errors": [{ "statusCode": "UNABLE_TO_LOCK_ROW", "message": "locked" }] }] }] });
        assert!(matches!(outcome(&locked, &rows, false), Outcome::Busy(_)));
        let ins = RowChange { kind: RowKind::Insert, before: vec![], after: vec![None, s("New"), None, None, s("A-9")] };
        let made = json!({ "compositeResponse": [{ "referenceId": "inserts", "httpStatusCode": 200, "body": [{ "id": "001N", "success": true }] }] });
        assert_eq!(outcome(&made, &[(0, &ins)], false), Outcome::Done(vec![Some("001N".into())]));
    }

    #[test]
    fn markers_count_only_when_every_part_is_there() {
        assert!(complete(&["wb:cs#1/1".into()]));
        assert!(complete(&["wb:cs#2/2".into(), "wb:cs#1/2".into()]));
        assert!(!complete(&["wb:cs#1/3".into(), "wb:cs#3/3".into()]));
        assert!(!complete(&[]));
    }

    /// End to end against a Salesforce org, when `ALEPHGRID_TEST_SALESFORCE` is set to a JSON
    /// object: `{"instance", "user", "consumer_key", "private_key_file"}` (JWT bearer flow; a
    /// user that may edit Accounts). It changes one Account's Description and puts it back.
    #[tokio::test]
    async fn round_trip_against_a_real_org() {
        let Ok(spec_json) = std::env::var("ALEPHGRID_TEST_SALESFORCE") else { return };
        let v: Value = serde_json::from_str(&spec_json).expect("ALEPHGRID_TEST_SALESFORCE is JSON");
        let pem = std::fs::read_to_string(v["private_key_file"].as_str().expect("private_key_file")).expect("the key file");
        let config: LakeConfig = serde_json::from_value(json!({ "kind": "salesforce", "instance": v["instance"], "auth": "jwt_bearer", "user": v["user"], "write_user": v["user"] })).unwrap();
        let cred = Cred { config: config.clone(), secret: Some(LakeSecret { client_id: v["consumer_key"].as_str().map(str::to_string), secret: Some(pem), ..Default::default() }), write: true, subject: None, state: None, connection: "c".into() };
        let mut c = Client::new(&config, cred.bearer().await.unwrap()).await.unwrap();
        let t = c.describe("sobjects", "Account").await.unwrap();
        let wanted = ["Id", "Name", "Description", "SystemModstamp"];
        let cols: Vec<RemoteColumn> = t.columns.iter().filter(|x| wanted.contains(&x.name.as_str())).cloned().collect();
        let link = SourceLink {
            id: "l".into(), table: "accounts".into(), connection: "c".into(), kind: "salesforce".into(), schema: "sobjects".into(), source_table: "Account".into(), view: false,
            columns: cols.iter().map(|x| alephgrid_core::SourceColumn { name: x.name.clone(), source: x.name.clone(), source_type: x.ty.clone(), key: x.key }).collect(),
            updated_column: None, snapshot: None, high_water: None, source_rows: 0, refreshed_at: 0, refreshed_by: "t".into(), refresh_mode: "link".into(), created_at: 0, created_by: "t".into(), query: None,
        };
        let kinds: Vec<(String, ValueKind)> = cols.iter().map(|x| (x.name.clone(), kind_of(&x.ty).unwrap().0)).collect();
        let mut first = None;
        c.soql(&format!("SELECT {} FROM Account ORDER BY CreatedDate LIMIT 1", kinds.iter().map(|k| k.0.as_str()).collect::<Vec<_>>().join(", ")), |r| {
            first = Some(record_row(r, &kinds));
            Ok(())
        })
        .await
        .unwrap();
        let before = first.expect("the org has an Account");
        let mut after = before.clone();
        let d = kinds.iter().position(|k| k.0 == "Description").unwrap();
        after[d] = s("alephgrid test");
        let rows = WritebackRows { table: "accounts".into(), columns: vec![], key: vec![0], rows: vec![RowChange { kind: RowKind::Update, before, after }] };
        let mut target = SalesforceTarget::new(cred, link, vec![]);
        let mut rec = |_x: &str| -> Result<()> { Ok(()) };
        let mut intent = Intent { workbook: "wb", changeset: &crate::auth::random_id(), attempt: &crate::auth::random_id(), record: &mut rec };
        let done = target.apply(&rows, None, &mut intent).await.unwrap();
        assert_eq!(done.updated, 1);
        assert!(target.apply(&rows, None, &mut intent).await.unwrap_err().downcast_ref::<SourceMoved>().is_some(), "the record moved");
        let held = super::super::targets::target_images(&rows, &done);
        target.revert(&held, &mut intent).await.unwrap();
    }
}
