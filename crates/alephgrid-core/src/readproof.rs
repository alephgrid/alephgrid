//! Read proof (docs/GOVERNED_SCALE_PLAN.md H1): a commitment to exactly which rows an agent
//! read in a run, bound to what it proposes.
//!
//! Every read an agent makes becomes a leaf: the tool, the SHA-256 of the request, the
//! workbook revision, and per table the rows it returned as a compressed bitmap of `_rf_id`s
//! (a roaring bitmap; its SHA-256 is in the leaf). Leaves hold no value, so masked values never
//! enter the commitment, in clear or otherwise. The leaves of a run are hashed into a Merkle
//! tree shaped like RFC 9162's: a leaf hashes as `SHA-256(0x00 || leaf)`, a node as
//! `SHA-256(0x01 || left || right)`, the tree split at the largest power of two below its size.
//! The root goes into the changeset's digest inputs (so an approval, and a passkey signature
//! over the digest, covers it) and into its receipt.
//!
//! Which rows a read returned ([`Reader::rows_read_by_query`]):
//!
//! * a table page: the ids of the rows on the page (the caller has them);
//! * a query without aggregates, `DISTINCT` or `GROUP BY`: its parse tree gets each base
//!   table's `_rf_id` added to the select list, so exactly the returned rows' ids come out
//!   (`rows` coverage), up to as many rows as the agent was given;
//! * a query with aggregates, `DISTINCT` or `GROUP BY`: the ids of the rows that pass its
//!   joins and `WHERE`, the rows its result is computed from (`filter` coverage);
//! * anything else (CTEs, subqueries in `FROM`, set operations, table functions), tables a
//!   subquery reads, and reads of more than [`MAX_IDS`] rows: the tables whole (`table`
//!   coverage). This is honest and coarse: such a read counts as having read every row.
//!
//! The rewritten query runs under the same masked views as the read, so a filter on a masked
//! column selects the same rows it did for the agent. It runs in a snapshot of its own; when
//! the workbook moved since the read, the read counts its tables whole.

use std::collections::{BTreeMap, HashMap};

use anyhow::{anyhow, Result};
pub use roaring::RoaringTreemap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use ts_rs::TS;

use crate::labels::Label;
use crate::sqlpolicy::{self, CheckedSelect, QueryParam};
use crate::storage;
use crate::workbook::Reader;

/// Most row ids one read commits to per table; above it the read counts its tables whole.
pub const MAX_IDS: u64 = 1_000_000;
/// Rows of a change the proof names when the agent never read them (the count is exact).
pub const MAX_NAMED: usize = 20;

/// How a read's rows were found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Coverage {
    /// The ids of exactly the rows returned.
    Rows,
    /// The ids of the rows an aggregate was computed from.
    Filter,
    /// The whole table (the read could not be narrowed to rows).
    Table,
}

/// The rows of one table one read returned.
#[derive(Debug, Clone)]
pub struct TableRead {
    pub table: String,
    pub coverage: Coverage,
    pub ids: RoaringTreemap,
    /// `rows` coverage: the id behind each returned row, in result order (-1: none), so the
    /// proof follows a result the server cut shorter afterwards ([`TableRead::keep_first`]).
    pub aligned: Vec<i64>,
}

impl TableRead {
    pub fn whole(table: &str) -> TableRead {
        TableRead { table: table.to_string(), coverage: Coverage::Table, ids: RoaringTreemap::new(), aligned: vec![] }
    }

    pub fn rows(table: &str, ids: impl IntoIterator<Item = i64>) -> TableRead {
        let aligned: Vec<i64> = ids.into_iter().collect();
        TableRead { table: table.to_string(), coverage: Coverage::Rows, ids: aligned.iter().filter(|i| **i >= 0).map(|i| *i as u64).collect(), aligned }
    }

    /// Only the first `n` returned rows reached the agent.
    pub fn keep_first(&mut self, n: usize) {
        if self.coverage == Coverage::Rows && self.aligned.len() > n {
            self.aligned.truncate(n);
            self.ids = self.aligned.iter().filter(|i| **i >= 0).map(|i| *i as u64).collect();
        }
    }
}

/// The portable serialization of a bitmap (the roaring format other implementations read).
pub fn bitmap_bytes(ids: &RoaringTreemap) -> Vec<u8> {
    let mut out = Vec::with_capacity(ids.serialized_size());
    ids.serialize_into(&mut out).expect("writing to memory");
    out
}

pub fn bitmap_from(bytes: &[u8]) -> Result<RoaringTreemap> {
    RoaringTreemap::deserialize_from(bytes).map_err(|e| anyhow!("a row bitmap could not be read: {e}"))
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// One table of a leaf.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct LeafTable {
    pub table: String,
    #[ts(type = "number")]
    pub data_rev: u64,
    pub coverage: Coverage,
    /// Row ids in the bitmap (0 for `table` coverage).
    #[ts(type = "number")]
    pub rows: u64,
    /// SHA-256 of the bitmap's portable bytes ("" for `table` coverage).
    pub bitmap_sha256: String,
}

/// One read of a run, as committed (no values, no request text).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ReadLeaf {
    /// Order of the read in the run.
    #[ts(type = "number")]
    pub seq: u64,
    pub tool: String,
    /// SHA-256 of the request as the server recorded it.
    pub request_sha256: String,
    #[ts(type = "number")]
    pub revision: u64,
    pub tables: Vec<LeafTable>,
    #[ts(type = "number")]
    pub at_ms: u64,
}

impl ReadLeaf {
    /// The leaf's hash in the tree: `SHA-256(0x00 || canonical JSON)`.
    pub fn hash(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update([0u8]);
        h.update(serde_json::to_vec(self).unwrap_or_default());
        h.finalize().into()
    }
}

fn node(l: &[u8; 32], r: &[u8; 32]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update([1u8]);
    h.update(l);
    h.update(r);
    h.finalize().into()
}

/// The largest power of two smaller than `n` (n > 1).
fn split(n: usize) -> usize {
    let mut k = 1;
    while k * 2 < n {
        k *= 2;
    }
    k
}

/// The Merkle tree hash of `leaves` (already leaf-hashed); the empty tree is `SHA-256("")`.
pub fn root(leaves: &[[u8; 32]]) -> [u8; 32] {
    match leaves.len() {
        0 => Sha256::digest([]).into(),
        1 => leaves[0],
        n => {
            let k = split(n);
            node(&root(&leaves[..k]), &root(&leaves[k..]))
        }
    }
}

/// The audit path of leaf `index` (RFC 9162 §2.1.3.1), from the leaf up.
pub fn inclusion_proof(leaves: &[[u8; 32]], index: usize) -> Vec<[u8; 32]> {
    fn path(leaves: &[[u8; 32]], m: usize, out: &mut Vec<[u8; 32]>) {
        let n = leaves.len();
        if n <= 1 {
            return;
        }
        let k = split(n);
        if m < k {
            path(&leaves[..k], m, out);
            out.push(root(&leaves[k..]));
        } else {
            path(&leaves[k..], m - k, out);
            out.push(root(&leaves[..k]));
        }
    }
    let mut out = Vec::new();
    if index < leaves.len() {
        path(leaves, index, &mut out);
    }
    out
}

/// Check an audit path (RFC 9162 §2.1.3.2).
pub fn verify_inclusion(leaf: &[u8; 32], index: usize, size: usize, proof: &[[u8; 32]], want: &[u8; 32]) -> bool {
    if index >= size {
        return false;
    }
    let (mut fnode, mut snode) = (index, size - 1);
    let mut r = *leaf;
    for p in proof {
        if snode == 0 {
            return false;
        }
        if fnode & 1 == 1 || fnode == snode {
            r = node(p, &r);
            if fnode & 1 == 0 {
                while fnode & 1 == 0 && fnode != 0 {
                    fnode >>= 1;
                    snode >>= 1;
                }
            }
        } else {
            r = node(&r, p);
        }
        fnode >>= 1;
        snode >>= 1;
    }
    snode == 0 && &r == want
}

/// What a run read of each table, all its reads together.
#[derive(Debug, Clone, Default)]
pub struct ReadScope {
    /// The Merkle root of the run's reads (hex): part of the change's digest inputs.
    pub root: String,
    /// Per table (lower case): None when some read covered it whole, else the rows read. None
    /// for the whole map when only the root matters (an apply).
    pub coverage: Option<HashMap<String, Option<RoaringTreemap>>>,
}

impl ReadScope {
    /// Whether row `id` of `table` was read.
    pub fn read(&self, table: &str, id: i64) -> bool {
        match self.coverage.as_ref().and_then(|c| c.get(&table.to_lowercase())) {
            Some(None) => true,
            Some(Some(ids)) => id >= 0 && ids.contains(id as u64),
            None => false,
        }
    }
}

/// Rows of one table a change updates or deletes that no read of its run returned.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct UnreadRows {
    pub table: String,
    #[ts(type = "number")]
    pub rows: u64,
    /// Up to [`MAX_NAMED`] of their ids.
    #[ts(type = "number[]")]
    pub ids: Vec<i64>,
}

/// Rows the agent cited as what it relied on ("because"), checked against the proof.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct CitedRows {
    pub table: String,
    #[ts(type = "number[]")]
    pub ids: Vec<i64>,
    /// The cited ids no read of the run returned.
    #[ts(type = "number[]")]
    pub unread: Vec<i64>,
}

/// What one table's reads covered, for people.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct CoveredTable {
    pub table: String,
    /// Some read counted the table whole.
    pub whole: bool,
    /// Distinct rows read (when not whole).
    #[ts(type = "number")]
    pub rows: u64,
}

/// The read proof a changeset carries (in its effect; the root is in the digest inputs).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, TS)]
pub struct ReadProof {
    /// Merkle root (hex) over the leaves.
    pub root: String,
    /// The run the reads belong to.
    #[serde(default)]
    pub run: String,
    /// The leaves, in order: anyone can recompute the root from them.
    #[serde(default)]
    pub leaves: Vec<ReadLeaf>,
    /// Older reads of the run left out (only the newest are committed).
    #[serde(default)]
    #[ts(type = "number")]
    pub dropped: u64,
    /// What the reads covered, per table.
    #[serde(default)]
    pub tables: Vec<CoveredTable>,
    /// Rows the change updates or deletes that the agent never read, per table.
    #[serde(default)]
    pub unread: Vec<UnreadRows>,
    /// Rows the agent cited.
    #[serde(default)]
    pub because: Vec<CitedRows>,
}

impl ReadProof {
    /// Whether the change touches rows its agent never read (rows it adds do not count).
    pub fn unread_rows(&self) -> Option<bool> {
        Some(self.unread.iter().any(|u| u.rows > 0))
    }

    /// Rows touched but never read, in all.
    pub fn unread_count(&self) -> u64 {
        self.unread.iter().map(|u| u.rows).sum()
    }
}

/// Recompute the root of `leaves` (hex).
pub fn root_of(leaves: &[ReadLeaf]) -> String {
    let hashes: Vec<[u8; 32]> = leaves.iter().map(ReadLeaf::hash).collect();
    hex(&root(&hashes))
}

// ------------------------------------------------------------------ rows a query read

/// The name of the id column added for base table `i`.
fn id_alias(i: usize) -> String {
    format!("_rf_read_{i}")
}

fn column_ref(qualifier: &str, alias: &str) -> Value {
    json!({ "class": "COLUMN_REF", "type": "COLUMN_REF", "alias": alias, "column_names": [qualifier, storage::ID] })
}

/// The base tables of a `FROM` tree as (qualifier, stored name); None when it holds anything
/// but tables and joins.
fn bases(from: &Value, lower: &HashMap<String, String>, out: &mut Vec<(String, String)>) -> bool {
    match from.get("type").and_then(Value::as_str) {
        Some("BASE_TABLE") => {
            let name = from.get("table_name").and_then(Value::as_str).unwrap_or_default();
            let schema = from.get("schema_name").and_then(Value::as_str).unwrap_or_default();
            let catalog = from.get("catalog_name").and_then(Value::as_str).unwrap_or_default();
            let Some(stored) = lower.get(&name.to_lowercase()) else { return false };
            if !(schema.is_empty() || schema.eq_ignore_ascii_case("main")) || !catalog.is_empty() {
                return false;
            }
            let alias = from.get("alias").and_then(Value::as_str).unwrap_or_default();
            out.push((if alias.is_empty() { name.to_string() } else { alias.to_string() }, stored.clone()));
            true
        }
        Some("JOIN") => bases(&from["left"], lower, out) && bases(&from["right"], lower, out),
        Some("EMPTY") => true,
        _ => false,
    }
}

/// Every user table a parse tree names anywhere (lower case → stored).
fn named_tables(v: &Value, lower: &HashMap<String, String>, out: &mut BTreeMap<String, String>) {
    match v {
        Value::Object(o) => {
            if o.get("type").and_then(Value::as_str) == Some("BASE_TABLE") {
                if let Some(t) = o.get("table_name").and_then(Value::as_str).and_then(|n| lower.get(&n.to_lowercase())) {
                    out.insert(t.to_lowercase(), t.clone());
                }
            }
            o.values().for_each(|c| named_tables(c, lower, out));
        }
        Value::Array(a) => a.iter().for_each(|c| named_tables(c, lower, out)),
        _ => {}
    }
}

/// Whether a select node aggregates (by its shape; aggregate functions without `GROUP BY` are
/// found when the rows form fails to bind).
fn aggregates(node: &Value) -> bool {
    node["group_expressions"].as_array().is_some_and(|g| !g.is_empty())
        || !node["having"].is_null()
        || node["aggregate_handling"].as_str().is_some_and(|h| h != "STANDARD_HANDLING")
        || node["modifiers"].as_array().is_some_and(|m| m.iter().any(|x| x["type"] == "DISTINCT_MODIFIER"))
}

impl Reader {
    /// The rows a query read for an agent reading up to `max` (see the module docs). `returned`
    /// is how many rows the agent was given; `revision` the revision its read saw. Never fails:
    /// what cannot be narrowed counts its tables whole.
    pub fn rows_read_by_query(&self, max: Label, sql: &str, params: &[QueryParam], returned: usize, revision: u64) -> Vec<TableRead> {
        let db = self.agent_db(max);
        let Ok(checked) = db.check(sql) else { return vec![] };
        let wholes = |names: &[String]| names.iter().map(|t| TableRead::whole(t)).collect::<Vec<_>>();
        let out = db.snapshot(|| {
            if storage::revision(db.conn)? != revision {
                return Ok(None);
            }
            let lower: HashMap<String, String> = storage::user_tables(db.conn)?.into_iter().map(|t| (t.to_lowercase(), t)).collect();
            let tree = sqlpolicy::parse(db.conn, &checked.sql)?;
            let node = &tree["statements"][0]["node"];
            let mut named = BTreeMap::new();
            named_tables(node, &lower, &mut named);
            if node["type"] != "SELECT_NODE" || node["cte_map"]["map"].as_array().is_some_and(|m| !m.is_empty()) {
                return Ok(None);
            }
            let mut found = Vec::new();
            if !bases(&node["from_table"], &lower, &mut found) || found.is_empty() {
                return Ok(None);
            }
            let run = |rewritten: &Value, limit: Option<usize>| -> Result<Vec<(RoaringTreemap, Vec<i64>)>> {
                let mut t = tree.clone();
                t["statements"][0]["node"] = rewritten.clone();
                let text: String = db.conn.query_row("SELECT json_deserialize_sql(?::JSON)", [serde_json::to_string(&t)?], |r| r.get(0))?;
                let q = db.expand_query(&CheckedSelect { sql: text, sources: checked.sources.clone(), params: checked.params.clone() })?;
                let cols: Vec<String> = (0..found.len()).map(|i| crate::sql::ident(&id_alias(i))).collect();
                let cap = limit.map(|l| l as u64).unwrap_or(MAX_IDS + 1);
                let mut stmt = db.conn.prepare(&format!("SELECT {} FROM (\n{}\n) AS _rf_r LIMIT {cap}", cols.join(", "), q.sql))?;
                sqlpolicy::bind(&mut stmt, params)?;
                stmt.raw_execute()?;
                let mut rows = stmt.raw_query();
                let mut sets = vec![(RoaringTreemap::new(), Vec::new()); found.len()];
                let mut n = 0u64;
                while let Some(row) = rows.next()? {
                    n += 1;
                    for (i, (set, aligned)) in sets.iter_mut().enumerate() {
                        let id = row.get::<_, Option<i64>>(i)?.unwrap_or(-1);
                        if id >= 0 {
                            set.insert(id as u64);
                        }
                        if limit.is_some() {
                            aligned.push(id);
                        }
                    }
                }
                if limit.is_none() && n > MAX_IDS {
                    anyhow::bail!("too many rows to name");
                }
                Ok(sets)
            };
            let add_ids = |n: &mut Value, replace: bool| {
                let refs: Vec<Value> = found.iter().enumerate().map(|(i, (q, _))| column_ref(q, &id_alias(i))).collect();
                if replace {
                    n["select_list"] = Value::Array(refs);
                } else if let Some(list) = n["select_list"].as_array_mut() {
                    list.extend(refs);
                }
            };
            // The rows form first, unless the shape aggregates.
            let mut coverage = Coverage::Rows;
            let mut sets = None;
            if !aggregates(node) {
                let mut n = node.clone();
                add_ids(&mut n, false);
                sets = run(&n, Some(returned)).ok();
            }
            if sets.is_none() {
                coverage = Coverage::Filter;
                let mut n = node.clone();
                add_ids(&mut n, true);
                n["group_expressions"] = json!([]);
                n["group_sets"] = json!([]);
                n["having"] = Value::Null;
                n["qualify"] = Value::Null;
                n["modifiers"] = json!([]);
                n["aggregate_handling"] = json!("STANDARD_HANDLING");
                sets = run(&n, None).ok();
            }
            let Some(sets) = sets else { return Ok(None) };
            let mut by_table: BTreeMap<String, TableRead> = BTreeMap::new();
            for ((_, table), (ids, aligned)) in found.iter().zip(sets) {
                let key = table.to_lowercase();
                match by_table.get_mut(&key) {
                    // The same table twice (a self-join): its rows together, no longer aligned.
                    Some(e) => {
                        e.ids |= ids;
                        e.aligned.clear();
                        if e.coverage == Coverage::Rows {
                            e.coverage = Coverage::Filter;
                        }
                    }
                    None => {
                        by_table.insert(key, TableRead { table: table.clone(), coverage, ids, aligned });
                    }
                }
            }
            // Tables only a subquery reads count whole.
            for (k, t) in &named {
                by_table.entry(k.clone()).or_insert_with(|| TableRead::whole(t));
            }
            Ok(Some(by_table.into_values().collect::<Vec<_>>()))
        });
        match out {
            Ok(Some(reads)) => reads,
            _ => wholes(&checked.sources),
        }
    }
}

/// The rows of `table` a change updates or deletes, from the capture's queries of the updated
/// rows before the change (`upd_b`) and the deleted rows (`del`), checked against `scope`.
pub(crate) fn unread_in_capture(conn: &duckdb::Connection, scope: &ReadScope, table: &str, upd_b: &str, del: &str) -> Result<Option<UnreadRows>> {
    if scope.coverage.is_none() || table.starts_with("_rf_") {
        return Ok(None);
    }
    let id = storage::ID;
    let mut s = conn.prepare(&format!("SELECT {id} FROM ({upd_b}) UNION ALL SELECT {id} FROM ({del})"))?;
    let rows = s.query_map([], |r| r.get::<_, i64>(0))?;
    let mut n = 0u64;
    let mut named = Vec::new();
    for r in rows {
        let id = r?;
        if !scope.read(table, id) {
            n += 1;
            if named.len() < MAX_NAMED {
                named.push(id);
            }
        }
    }
    Ok((n > 0).then(|| UnreadRows { table: table.to_string(), rows: n, ids: named }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(seq: u64) -> ReadLeaf {
        ReadLeaf { seq, tool: "run_query".into(), request_sha256: format!("{seq:064x}"), revision: seq, tables: vec![], at_ms: 0 }
    }

    #[test]
    fn every_leaf_proves_its_place_under_the_root() {
        for n in 1..=9usize {
            let leaves: Vec<[u8; 32]> = (0..n as u64).map(|i| leaf(i).hash()).collect();
            let r = root(&leaves);
            for i in 0..n {
                let p = inclusion_proof(&leaves, i);
                assert!(verify_inclusion(&leaves[i], i, n, &p, &r), "n={n} i={i}");
                // Another leaf at this place does not verify.
                assert!(!verify_inclusion(&leaf(99).hash(), i, n, &p, &r));
            }
        }
        assert_eq!(hex(&root(&[])), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    }

    #[test]
    fn bitmaps_round_trip_and_scopes_answer_by_table() {
        let t = TableRead::rows("Orders", [1, 2, 3, 1_000_000_007]);
        let back = bitmap_from(&bitmap_bytes(&t.ids)).unwrap();
        assert_eq!(back, t.ids);
        let mut cov = HashMap::new();
        cov.insert("orders".to_string(), Some(back));
        cov.insert("customers".to_string(), None);
        let scope = ReadScope { root: String::new(), coverage: Some(cov) };
        assert!(scope.read("ORDERS", 2) && !scope.read("orders", 4));
        assert!(scope.read("customers", 12345), "a table read whole covers every row");
        assert!(!scope.read("payments", 1));
    }

    #[test]
    fn a_proof_says_whether_unread_rows_are_touched() {
        let mut p = ReadProof::default();
        assert_eq!(p.unread_rows(), Some(false));
        p.unread.push(UnreadRows { table: "t".into(), rows: 3, ids: vec![1, 2, 3] });
        assert_eq!(p.unread_rows(), Some(true));
        assert_eq!(p.unread_count(), 3);
        let leaves = vec![leaf(1), leaf(2)];
        assert_eq!(root_of(&leaves), hex(&root(&[leaves[0].hash(), leaves[1].hash()])));
    }
}
