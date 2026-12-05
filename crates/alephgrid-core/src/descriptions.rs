//! Table and column descriptions (backlog E2.3, docs/AGENT_ACCOUNTABILITY.md §8): the
//! semantic context agents read in schema cards. Each has a `source` (`person`, `agent` (through
//! an approved changeset), `dbt`, `catalog`), an author and a time.
//!
//! Stored in `_rf_descriptions`, keyed by `_rf_id` = `table` or `table.column`, so a proposed
//! change to descriptions is previewed and applied through the same changeset machinery as data.

use anyhow::{bail, Result};
use duckdb::params;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::workbook::{Reader, Workbook};

/// One description.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct Description {
    pub table: String,
    /// Absent: the table itself.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    pub text: String,
    #[serde(default = "default_source")]
    pub source: String,
    #[serde(default)]
    pub author: String,
    #[ts(type = "number")]
    #[serde(default)]
    pub updated_at: u64,
}

fn default_source() -> String {
    "person".into()
}

/// Longest description kept.
pub const MAX_TEXT: usize = 4_000;

fn key(table: &str, column: Option<&str>) -> String {
    match column {
        Some(c) => format!("{table}.{c}"),
        None => table.to_string(),
    }
}

fn rows(conn: &duckdb::Connection) -> Result<Vec<Description>> {
    let mut s = conn.prepare("SELECT table_name, column_name, description, source, author, updated_at FROM _rf_descriptions ORDER BY table_name, column_name NULLS FIRST")?;
    let r = s.query_map([], |r| {
        Ok(Description { table: r.get(0)?, column: r.get(1)?, text: r.get(2)?, source: r.get(3)?, author: r.get(4)?, updated_at: r.get::<_, i64>(5)? as u64 })
    })?;
    Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
}

impl Reader {
    pub fn descriptions(&self) -> Result<Vec<Description>> {
        rows(&self.conn)
    }
}

impl Workbook {
    pub fn descriptions(&self) -> Result<Vec<Description>> {
        rows(&self.conn)
    }

    /// Set (or, with empty text, remove) descriptions, as one change; `source` and `author`
    /// apply to all of them.
    pub fn set_descriptions(&mut self, items: &[Description], source: &str, author: &str) -> Result<Value> {
        if !matches!(source, "person" | "agent" | "dbt" | "catalog") {
            bail!("a description's source is person, agent, dbt or catalog");
        }
        let tables = crate::storage::user_tables(&self.conn)?;
        for d in items {
            if !tables.iter().any(|t| t == &d.table) {
                bail!("there is no table named {:?} in this workbook", d.table);
            }
            if d.text.chars().count() > MAX_TEXT {
                bail!("a description is at most {MAX_TEXT} characters");
            }
        }
        let (src, who) = (source.to_string(), author.to_string());
        let items = items.to_vec();
        self.mutating("set_descriptions", None, move |wb| {
            let now = crate::storage::now_ms() as i64;
            for d in &items {
                let k = key(&d.table, d.column.as_deref());
                wb.conn.execute("DELETE FROM _rf_descriptions WHERE _rf_id = ?", params![k])?;
                if !d.text.trim().is_empty() {
                    wb.conn.execute(
                        "INSERT INTO _rf_descriptions (_rf_id, _rf_ord, table_name, column_name, description, source, author, updated_at) VALUES (?, 0, ?, ?, ?, ?, ?, ?)",
                        params![k, d.table, d.column, d.text.trim(), src, who, now],
                    )?;
                }
            }
            Ok(serde_json::json!({ "descriptions": items.len() }))
        })
    }

    /// Descriptions from a dbt `manifest.json`: model and column descriptions for models
    /// whose name (or alias) is a table here. Returns how many were set.
    pub fn import_dbt_manifest(&mut self, manifest: &Value, author: &str) -> Result<usize> {
        let tables = crate::storage::user_tables(&self.conn)?;
        let mut items = Vec::new();
        let nodes = manifest.get("nodes").and_then(Value::as_object).cloned().unwrap_or_default();
        let sources = manifest.get("sources").and_then(Value::as_object).cloned().unwrap_or_default();
        for node in nodes.values().chain(sources.values()) {
            let kind = node.get("resource_type").and_then(Value::as_str).unwrap_or("");
            if !matches!(kind, "model" | "seed" | "snapshot" | "source") {
                continue;
            }
            let name = node.get("alias").and_then(Value::as_str).or_else(|| node.get("name").and_then(Value::as_str)).unwrap_or("");
            let Some(table) = tables.iter().find(|t| t.eq_ignore_ascii_case(name)) else { continue };
            if let Some(d) = node.get("description").and_then(Value::as_str).filter(|d| !d.trim().is_empty()) {
                items.push(Description { table: table.clone(), column: None, text: d.chars().take(MAX_TEXT).collect(), source: "dbt".into(), author: author.into(), updated_at: 0 });
            }
            for (col, c) in node.get("columns").and_then(Value::as_object).cloned().unwrap_or_default() {
                if let Some(d) = c.get("description").and_then(Value::as_str).filter(|d| !d.trim().is_empty()) {
                    items.push(Description { table: table.clone(), column: Some(col), text: d.chars().take(MAX_TEXT).collect(), source: "dbt".into(), author: author.into(), updated_at: 0 });
                }
            }
        }
        if !items.is_empty() {
            self.set_descriptions(&items, "dbt", author)?;
        }
        Ok(items.len())
    }
}
