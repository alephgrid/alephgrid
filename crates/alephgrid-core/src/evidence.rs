//! What a workbook holds for an auditor's evidence pack over a period (docs/SECURITY.md,
//! "Evidence packs"): its changesets with their effects and redline samples, its change
//! history, and the workbook-local records of checks and period locks when the workbook has
//! them. Read on a reader connection, so writers are never held up.
//!
//! Changesets are read as their stored rows (every column, JSON columns parsed), so columns
//! added later, such as check results, are carried without changes here.

use anyhow::Result;
use serde_json::Value;

use crate::sql::ident;
use crate::storage::HistoryEntry;
use crate::workbook::Reader;

/// What one workbook contributes to an evidence pack.
#[derive(Debug, Clone, Default)]
pub struct WorkbookEvidence {
    /// The workbook's revision when it was read.
    pub revision: u64,
    /// Changesets created or decided in the period, oldest first, as stored.
    pub changesets: Vec<Value>,
    /// Committed changes in the period, oldest first (the workbook keeps the newest 10,000).
    pub history: Vec<HistoryEntry>,
    /// Workbook-local tables about checks and period locks (`_rf_*check*`, `_rf_*lock*`), by
    /// name, when the workbook has any: every row, up to the limit.
    pub records: Vec<(String, Vec<Value>)>,
    /// Whether a list stopped at the limit.
    pub truncated: bool,
}

/// A JSON text column becomes its value; anything else stays as it is.
fn parse_json_strings(row: Value) -> Value {
    match row {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| {
                    let v = match &v {
                        Value::String(s) if (s.starts_with('{') && s.ends_with('}')) || (s.starts_with('[') && s.ends_with(']')) => serde_json::from_str(s).unwrap_or(v),
                        _ => v,
                    };
                    (k, v)
                })
                .collect(),
        ),
        other => other,
    }
}

fn json_rows(conn: &duckdb::Connection, sql: &str, params: &[&dyn duckdb::ToSql]) -> Result<Vec<Value>> {
    let mut s = conn.prepare(sql)?;
    let rows = s.query_map(params, |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(parse_json_strings(serde_json::from_str(&r?)?));
    }
    Ok(out)
}

impl Reader {
    /// The evidence of this workbook between `from_ms` and `to_ms` (inclusive), at most
    /// `limit` items per list.
    pub fn evidence(&self, from_ms: u64, to_ms: u64, limit: usize) -> Result<WorkbookEvidence> {
        let conn = self.connection();
        let (from, to, lim) = (from_ms as i64, to_ms as i64, limit as i64 + 1);
        let mut out = WorkbookEvidence { revision: crate::storage::revision(conn)?, ..Default::default() };
        let has = |name: &str| -> Result<bool> {
            Ok(conn.query_row(
                "SELECT count(*) FROM duckdb_tables() WHERE schema_name = 'main' AND database_name = current_database() AND NOT temporary AND table_name = ?",
                [name],
                |r| r.get::<_, i64>(0),
            )? > 0)
        };
        if has("_rf_changesets")? {
            out.changesets = json_rows(
                conn,
                "SELECT CAST(to_json(c) AS VARCHAR) FROM _rf_changesets c
                 WHERE created_at BETWEEN ? AND ? OR decided_at BETWEEN ? AND ? ORDER BY created_at, id LIMIT ?",
                &[&from, &to, &from, &to, &lim],
            )?;
        }
        let mut s = conn.prepare(
            "SELECT h.revision, h.mutation_id, h.op, h.actor, h.at_ms, h.summary FROM _rf_history h
             WHERE h.at_ms BETWEEN ? AND ? ORDER BY h.revision LIMIT ?",
        )?;
        let rows = s.query_map(duckdb::params![from, to, lim], |r| {
            Ok(HistoryEntry {
                revision: r.get::<_, i64>(0)? as u64,
                mutation_id: r.get(1)?,
                op: r.get(2)?,
                actor: r.get(3)?,
                at_ms: r.get::<_, i64>(4)? as u64,
                summary: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                undo: None,
                step: None,
            })
        })?;
        out.history = rows.collect::<Result<_, _>>()?;
        let mut s = conn.prepare(
            "SELECT table_name FROM duckdb_tables()
             WHERE schema_name = 'main' AND database_name = current_database() AND NOT temporary
               AND starts_with(table_name, '_rf_') AND (contains(table_name, 'check') OR contains(table_name, 'lock'))
             ORDER BY table_name",
        )?;
        let names: Vec<String> = s.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        for name in names {
            let rows = json_rows(conn, &format!("SELECT CAST(to_json(t) AS VARCHAR) FROM {} t LIMIT ?", ident(&name)), &[&lim])?;
            out.records.push((name, rows));
        }
        for list in [&mut out.changesets].into_iter().chain(out.records.iter_mut().map(|(_, r)| r)) {
            if list.len() > limit {
                list.truncate(limit);
                out.truncated = true;
            }
        }
        if out.history.len() > limit {
            out.history.truncate(limit);
            out.truncated = true;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_text_columns_are_parsed() {
        let row = serde_json::json!({ "id": "c1", "effect": "{\"digest\":\"d\"}", "taint": "[]", "title": "{not json" });
        let parsed = parse_json_strings(row);
        assert_eq!(parsed["effect"]["digest"], "d");
        assert!(parsed["taint"].as_array().unwrap().is_empty());
        assert_eq!(parsed["title"], "{not json");
    }
}
