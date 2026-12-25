//! S.11: comments on sheet cells. Each comment is anchored to a cell of a sheet (by the
//! sheet's stable id, so renames and moves of the sheet keep it), with its author and time;
//! replies point at their thread's first comment. Inserting or deleting rows and columns
//! moves the anchors with the cells (comments on deleted cells are removed with them).

use anyhow::{anyhow, bail, Result};
use duckdb::{Connection, OptionalExt};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::workbook::Workbook;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS _rf_comments (
    id VARCHAR PRIMARY KEY, sheet BIGINT NOT NULL, row_ix BIGINT NOT NULL, col_ix BIGINT NOT NULL,
    author VARCHAR NOT NULL, created_ms BIGINT NOT NULL, edited_ms BIGINT, body VARCHAR NOT NULL,
    resolved BOOLEAN NOT NULL DEFAULT false, parent VARCHAR);";

/// The longest comment, in bytes.
pub const MAX_COMMENT_BYTES: usize = 10_000;

/// A comment on a sheet cell (row and column 0-based).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct CellComment {
    pub id: String,
    pub row: u32,
    pub column: u32,
    pub author: String,
    pub created_ms: u64,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_ms: Option<u64>,
    pub text: String,
    pub resolved: bool,
    /// The thread's first comment, for a reply.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// People the comment names (`user:<id>`). They were checked when it was written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<String>>")]
    pub mentions: Vec<String>,
    /// Who the thread is assigned to, on its first comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub assignee: Option<String>,
}

/// A thread as a file holds it: the author and the text of each comment, the first one first.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FiledThread {
    pub row: u32,
    pub column: u32,
    pub resolved: bool,
    pub comments: Vec<(String, String)>,
}

/// Which way rows or columns moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    Rows,
    Columns,
}

/// People comments name, beside them.
const PEOPLE: &str = "CREATE TABLE IF NOT EXISTS _rf_comment_people (comment VARCHAR NOT NULL, person VARCHAR NOT NULL, assigned BOOLEAN NOT NULL);";

/// Most people one comment names.
const MAX_MENTIONS: usize = 20;

fn has_table(conn: &Connection, name: &str) -> Result<bool> {
    let n: i64 = conn.query_row("SELECT count(*) FROM duckdb_tables() WHERE table_name = ? AND database_name = current_database()", [name], |r| r.get(0))?;
    Ok(n > 0)
}

/// Put the people of comments on them.
fn with_people(conn: &Connection, mut list: Vec<CellComment>) -> Result<Vec<CellComment>> {
    if list.is_empty() || !has_table(conn, "_rf_comment_people")? {
        return Ok(list);
    }
    let mut stmt = conn.prepare("SELECT comment, person, assigned FROM _rf_comment_people ORDER BY person")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?)))?.collect::<duckdb::Result<Vec<_>>>()?;
    for (comment, person, assigned) in rows {
        let Some(c) = list.iter_mut().find(|c| c.id == comment) else { continue };
        if assigned { c.assignee = Some(person) } else { c.mentions.push(person) }
    }
    Ok(list)
}

/// Replace who a comment names, or who it is assigned to.
fn put_people(conn: &Connection, comment: &str, people: &[String], assigned: bool) -> Result<()> {
    if people.len() > MAX_MENTIONS || people.iter().any(|p| p.is_empty() || p.len() > 200) {
        bail!("a comment names at most {MAX_MENTIONS} people");
    }
    conn.execute_batch(PEOPLE)?;
    conn.execute("DELETE FROM _rf_comment_people WHERE comment = ? AND assigned = ?", duckdb::params![comment, assigned])?;
    let each: std::collections::BTreeSet<&String> = people.iter().collect();
    for p in each {
        conn.execute("INSERT INTO _rf_comment_people VALUES (?, ?, ?)", duckdb::params![comment, p, assigned])?;
    }
    Ok(())
}

fn ensure(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA)?;
    Ok(())
}

/// A random id (the engine's UUID generator).
pub(crate) fn new_id(conn: &Connection) -> Result<String> {
    let id: String = conn.query_row("SELECT replace(gen_random_uuid()::VARCHAR, '-', '')", [], |r| r.get(0))?;
    Ok(id[..16].to_string())
}

fn list(conn: &Connection, key: i64) -> Result<Vec<CellComment>> {
    let exists: i64 = conn.query_row("SELECT count(*) FROM duckdb_tables() WHERE table_name = '_rf_comments' AND database_name = current_database()", [], |r| r.get(0))?;
    if exists == 0 {
        return Ok(vec![]);
    }
    let mut stmt = conn.prepare(
        "SELECT id, row_ix, col_ix, author, created_ms, edited_ms, body, resolved, parent FROM _rf_comments WHERE sheet = ? ORDER BY created_ms, id",
    )?;
    let rows = stmt.query_map([key], |r| {
        Ok(CellComment {
            id: r.get(0)?,
            row: r.get::<_, i64>(1)? as u32,
            column: r.get::<_, i64>(2)? as u32,
            author: r.get(3)?,
            created_ms: r.get::<_, i64>(4)? as u64,
            edited_ms: r.get::<_, Option<i64>>(5)?.map(|v| v as u64),
            text: r.get(6)?,
            resolved: r.get(7)?,
            parent: r.get(8)?,
            mentions: vec![],
            assignee: None,
        })
    })?;
    with_people(conn, rows.collect::<Result<_, _>>()?)
}

impl crate::workbook::Reader {
    /// The comments of a sheet, oldest first (S.11).
    pub fn comments(&self, sheet: u32) -> Result<Vec<CellComment>> {
        let key = {
            let s = self.sheets();
            s.info(sheet)?;
            s.sheet_id(sheet)? as i64
        };
        list(&self.conn, key)
    }
}

impl Workbook {
    fn sheet_key(&self, index: u32) -> Result<i64> {
        let s = self.sheets();
        s.info(index)?;
        s.sheet_id(index).map(|id| id as i64)
    }

    /// The comments of a sheet, oldest first.
    pub fn comments(&self, sheet: u32) -> Result<Vec<CellComment>> {
        let key = self.sheet_key(sheet)?;
        list(&self.conn, key)
    }

    /// Add a comment (or, with `parent`, a reply) on a cell.
    pub fn add_comment(&mut self, sheet: u32, row: u32, column: u32, text: &str, parent: Option<&str>) -> Result<CellComment> {
        let text = text.trim();
        if text.is_empty() || text.len() > MAX_COMMENT_BYTES {
            bail!("a comment is 1 to {MAX_COMMENT_BYTES} bytes");
        }
        if row >= crate::sheets::MAX_ROWS || column >= crate::sheets::MAX_COLUMNS {
            bail!("the cell is outside the sheet");
        }
        let key = self.sheet_key(sheet)?;
        self.mutating("add_comment", None, |wb| {
            ensure(&wb.conn)?;
            if let Some(p) = parent {
                let n: i64 = wb.conn.query_row("SELECT count(*) FROM _rf_comments WHERE id = ? AND parent IS NULL AND sheet = ?", duckdb::params![p, key], |r| r.get(0))?;
                if n == 0 {
                    bail!("the comment being replied to no longer exists");
                }
            }
            let c = CellComment {
                id: new_id(&wb.conn)?,
                row,
                column,
                author: wb.txn_actor.clone().or_else(|| wb.actor.clone()).unwrap_or_else(|| "Someone".into()),
                created_ms: crate::storage::now_ms(),
                edited_ms: None,
                text: text.to_string(),
                resolved: false,
                parent: parent.map(str::to_string),
                mentions: vec![],
                assignee: None,
            };
            wb.conn.execute(
                "INSERT INTO _rf_comments VALUES (?, ?, ?, ?, ?, ?, NULL, ?, false, ?)",
                duckdb::params![c.id, key, row as i64, column as i64, c.author, c.created_ms as i64, c.text, c.parent],
            )?;
            Ok(c)
        })
    }

    /// Add the threads of an imported file as one undo step. The importing person adds them; a
    /// comment by someone else keeps that name in front of its text.
    pub(crate) fn add_filed_threads(&mut self, sheet: u32, threads: &[FiledThread]) -> Result<()> {
        let key = self.sheet_key(sheet)?;
        self.mutating("import_comments", None, |wb| {
            ensure(&wb.conn)?;
            let before = wb.comments(sheet)?;
            let me = wb.txn_actor.clone().or_else(|| wb.actor.clone()).unwrap_or_else(|| "Someone".into());
            // Comments are listed by time: one millisecond apart, they keep their order.
            let mut at = crate::storage::now_ms().saturating_sub(threads.iter().map(|t| t.comments.len() as u64).sum());
            for t in threads {
                let mut root: Option<String> = None;
                for (author, text) in &t.comments {
                    let author = author.trim();
                    let mut text = if author.is_empty() || author == me { text.trim().to_string() } else { format!("{author}: {}", text.trim()) };
                    let mut end = MAX_COMMENT_BYTES.min(text.len());
                    while !text.is_char_boundary(end) { end -= 1; }
                    text.truncate(end);
                    let id = new_id(&wb.conn)?;
                    wb.conn.execute(
                        "INSERT INTO _rf_comments VALUES (?, ?, ?, ?, ?, ?, NULL, ?, ?, ?)",
                        duckdb::params![id, key, t.row as i64, t.column as i64, me, at as i64, text, t.resolved, root],
                    )?;
                    at += 1;
                    root.get_or_insert(id);
                }
            }
            wb.note_comment_step(vec![(sheet, before)])
        })
    }

    /// Say who a comment names. Returns the comment with only the people it did not name before.
    /// The caller has checked that each of them can open the workbook.
    pub fn set_comment_mentions(&mut self, sheet: u32, id: &str, people: &[String]) -> Result<CellComment> {
        self.mutating("edit_comment", None, |wb| {
            let mut c = wb.comment(sheet, id)?;
            if !people.is_empty() || !c.mentions.is_empty() {
                put_people(&wb.conn, id, people, false)?;
            }
            let before = std::mem::take(&mut c.mentions);
            c.mentions = people.iter().filter(|p| !before.contains(p)).cloned().collect();
            Ok(c)
        })
    }

    /// Assign a thread to one person, or to nobody. Checked by the caller, as mentions are.
    pub fn assign_comment(&mut self, sheet: u32, id: &str, person: Option<&str>) -> Result<CellComment> {
        self.mutating("assign_comment", None, |wb| {
            let mut c = wb.comment(sheet, id)?;
            if c.parent.is_some() {
                bail!("a thread is assigned by its first comment");
            }
            let people: Vec<String> = person.map(str::to_string).into_iter().collect();
            put_people(&wb.conn, id, &people, true)?;
            c.assignee = people.into_iter().next();
            Ok(c)
        })
    }

    fn comment(&self, sheet: u32, id: &str) -> Result<CellComment> {
        self.comments(sheet)?.into_iter().find(|c| c.id == id).ok_or_else(|| anyhow!("no such comment"))
    }

    /// Change a comment's text. Only its author may: the text is shown under their name.
    /// (Any editor may resolve or delete a thread.)
    pub fn edit_comment(&mut self, id: &str, text: &str) -> Result<()> {
        let text = text.trim();
        if text.is_empty() || text.len() > MAX_COMMENT_BYTES {
            bail!("a comment is 1 to {MAX_COMMENT_BYTES} bytes");
        }
        self.mutating("edit_comment", None, |wb| {
            ensure(&wb.conn)?;
            let author: Option<String> = wb.conn.query_row("SELECT author FROM _rf_comments WHERE id = ?", [id], |r| r.get(0)).optional()?;
            let Some(author) = author else { bail!("no such comment") };
            if wb.txn_actor.as_ref().or(wb.actor.as_ref()).is_some_and(|me| *me != author) {
                bail!("only the comment's author can change its text");
            }
            wb.conn.execute("UPDATE _rf_comments SET body = ?, edited_ms = ? WHERE id = ?", duckdb::params![text, crate::storage::now_ms() as i64, id])?;
            Ok(())
        })
    }

    /// Resolve (or reopen) a thread.
    pub fn resolve_comment(&mut self, id: &str, resolved: bool) -> Result<()> {
        self.mutating("resolve_comment", None, |wb| {
            ensure(&wb.conn)?;
            let n = wb.conn.execute("UPDATE _rf_comments SET resolved = ? WHERE id = ? OR parent = ?", duckdb::params![resolved, id, id])?;
            if n == 0 { bail!("no such comment"); }
            Ok(())
        })
    }

    /// Delete a comment; deleting a thread's first comment deletes its replies.
    pub fn delete_comment(&mut self, id: &str) -> Result<()> {
        self.mutating("delete_comment", None, |wb| {
            ensure(&wb.conn)?;
            let n = wb.conn.execute("DELETE FROM _rf_comments WHERE id = ? OR parent = ?", duckdb::params![id, id])?;
            if n == 0 { bail!("no such comment"); }
            Ok(())
        })
    }

    /// Move comment anchors after `count` rows or columns were inserted (`count > 0`) or
    /// deleted (`count < 0`) at `at` on a sheet. Comments on deleted cells go with them.
    pub fn shift_comments(&mut self, sheet: u32, axis: Axis, at: u32, count: i64) -> Result<()> {
        let key = self.sheet_key(sheet)?;
        let set = if axis == Axis::Rows { "row_ix" } else { "col_ix" };
        // Ordinary rows move beside a table; the table's own cells stay where they are.
        let mut keep = String::new();
        if axis == Axis::Rows {
            for (_, first, end) in self.table_spans(sheet)? {
                keep += &format!("NOT (col_ix >= {first} AND col_ix < {end}) AND ");
            }
        }
        let col = format!("{keep}{set}");
        self.mutating("shift_comments", None, |wb| {
            ensure(&wb.conn)?;
            if count < 0 {
                let end = at as i64 - count;
                wb.conn.execute(&format!("DELETE FROM _rf_comments WHERE sheet = ? AND {col} >= ? AND {set} < ?"), duckdb::params![key, at as i64, end])?;
                wb.conn.execute(&format!("UPDATE _rf_comments SET {set} = {set} + ? WHERE sheet = ? AND {col} >= ?"), duckdb::params![count, key, end])?;
            } else {
                wb.conn.execute(&format!("UPDATE _rf_comments SET {set} = {set} + ? WHERE sheet = ? AND {col} >= ?"), duckdb::params![count, key, at as i64])?;
            }
            Ok(())
        })
        .map_err(|e| anyhow!(e))
    }

    /// Comments follow a block of cells that made room or closed a gap; those on deleted cells
    /// go with them.
    pub(crate) fn shift_block_comments(&mut self, sheet: u32, block: &crate::cellshift::Block) -> Result<()> {
        let key = self.sheet_key(sheet)?;
        let (along, across) = if block.rows() { ("row_ix", "col_ix") } else { ("col_ix", "row_ix") };
        let (at, n, band) = (block.at() as i64, block.count() as i64, block.band());
        let place = format!("sheet = {key} AND {across} >= {} AND {across} < {}", band.0, band.1);
        ensure(&self.conn)?;
        if block.inserts() {
            self.conn.execute(&format!("UPDATE _rf_comments SET {along} = {along} + {n} WHERE {place} AND {along} >= {at}"), [])?;
        } else {
            self.conn.execute(&format!("DELETE FROM _rf_comments WHERE {place} AND {along} >= {at} AND {along} < {}", at + n), [])?;
            self.conn.execute(&format!("UPDATE _rf_comments SET {along} = {along} - {n} WHERE {place} AND {along} >= {}", at + n), [])?;
        }
        Ok(())
    }

    /// Cells of `source` on sheet `from` moved to `to` on sheet `sheet` (cut and paste, on
    /// the same sheet or onto another one): their comments go with them, and comments on the
    /// cells they cover are removed with the values they annotated.
    pub fn move_comments(&mut self, from: u32, source: crate::sheets::CellArea, sheet: u32, to: (u32, u32)) -> Result<()> {
        let from_key = self.sheet_key(from)?;
        let key = self.sheet_key(sheet)?;
        let (dr, dc) = (to.0 as i64 - source.row as i64, to.1 as i64 - source.column as i64);
        if dr == 0 && dc == 0 && from_key == key {
            return Ok(());
        }
        let (r0, c0) = (source.row as i64, source.column as i64);
        let (r1, c1) = (r0 + source.rows as i64, c0 + source.columns as i64);
        self.mutating("move_comments", None, |wb| {
            ensure(&wb.conn)?;
            // The covered cells' comments, except (same sheet) those on cells that move.
            let (sr0, sr1, sc0, sc1) = if from_key == key { (r0, r1, c0, c1) } else { (0, 0, 0, 0) };
            wb.conn.execute(
                "DELETE FROM _rf_comments WHERE sheet = ? AND row_ix >= ? AND row_ix < ? AND col_ix >= ? AND col_ix < ?
                 AND NOT (row_ix >= ? AND row_ix < ? AND col_ix >= ? AND col_ix < ?)",
                duckdb::params![key, r0 + dr, r1 + dr, c0 + dc, c1 + dc, sr0, sr1, sc0, sc1],
            )?;
            wb.conn.execute(
                "UPDATE _rf_comments SET sheet = ?, row_ix = row_ix + ?, col_ix = col_ix + ? WHERE sheet = ? AND row_ix >= ? AND row_ix < ? AND col_ix >= ? AND col_ix < ?",
                duckdb::params![key, dr, dc, from_key, r0, r1, c0, c1],
            )?;
            Ok(())
        })
        .map_err(|e| anyhow!(e))
    }

    /// Attach sheets' comments from before a change that moved cells (and as they are now)
    /// to that change's undo step, so undo and redo move them back and forth too. A cut to
    /// another sheet passes both sheets.
    pub fn note_comment_step(&mut self, sheets: Vec<(u32, Vec<CellComment>)>) -> Result<()> {
        let mut steps = Vec::new();
        for (sheet, before) in sheets {
            let after = self.comments(sheet)?;
            if before != after {
                steps.push(AnchorStep { key: self.sheet_key(sheet)?, before, after });
            }
        }
        if steps.is_empty() {
            return Ok(());
        }
        self.note_part(crate::steps::Part::Comments { steps });
        Ok(())
    }

    /// After undoing (or redoing) a step that moved comments: put them where they were before
    /// (or after) it. Comments added since stay; text edited since is kept.
    pub(crate) fn restore_comment_step(&mut self, steps: &[AnchorStep], undo: bool) -> Result<()> {
        self.mutating("restore_comments", None, |wb| {
            ensure(&wb.conn)?;
            // Removals first: a comment moving between sheets leaves one before it lands on the other.
            for step in steps {
                let (target, other) = if undo { (&step.before, &step.after) } else { (&step.after, &step.before) };
                for c in other.iter().filter(|c| !target.iter().any(|t| t.id == c.id)) {
                    wb.conn.execute("DELETE FROM _rf_comments WHERE id = ? AND sheet = ?", duckdb::params![c.id, step.key])?;
                }
            }
            for step in steps {
                let target = if undo { &step.before } else { &step.after };
                let key = step.key;
                for c in target {
                    let n = wb.conn.execute("UPDATE _rf_comments SET row_ix = ?, col_ix = ? WHERE id = ? AND sheet = ?", duckdb::params![c.row as i64, c.column as i64, c.id, key])?;
                    if n == 0 {
                        wb.conn.execute(
                            "INSERT INTO _rf_comments (id, sheet, row_ix, col_ix, author, created_ms, edited_ms, body, resolved, parent) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                            duckdb::params![c.id, key, c.row as i64, c.column as i64, c.author, c.created_ms as i64, c.edited_ms.map(|v| v as i64), c.text, c.resolved, c.parent],
                        )?;
                    }
                }
            }
            Ok(())
        })
        .map_err(|e| anyhow!(e))
    }
}

/// Comment anchors around one sheet change (part of its undo step).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct AnchorStep {
    key: i64,
    before: Vec<CellComment>,
    after: Vec<CellComment>,
}
