//! What an agent may change at once, and what waits for a person.
//!
//! There is one entry for an agent's change to a workbook, [`submit`]. The change runs inside a
//! transaction and is measured there (`alephgrid_core::SheetEffect`); then [`decide`] says
//! whether it commits. A change that does not pass is taken back and recorded as an ordinary
//! changeset, which a person approves or rejects.
//!
//! The agent does not choose the path: no argument of a tool asks for one, and nothing it says
//! about a change is part of the decision. A change applies at once only when
//! * the workbook lets agents write directly (its owner's setting, [`AgentWriting`]);
//! * it can be undone as one step, deletes nothing, and leaves the undo of agents' recent steps in
//!   place (people's own steps never make room for an agent's, `alephgrid_core::limits`);
//! * it overwrites at most [`MAX_OVERWRITES`] filled cells and fills at most [`MAX_FILLED`]
//!   empty ones, and formats at most [`MAX_FORMATTED`], counted together with what every agent of
//!   the same person did in this workbook in the last [`WINDOW_MS`];
//! * it sets no number format that can show another value than the cell holds ([`shows_other`]);
//! * no rule of the space asks for a person, and no check of the workbook fails;
//! * the agent has not read free text in its run ([`super::runs::tainted`]), or the workbook
//!   lets such changes apply ([`AgentWriting::when_tainted`], the default on a person's own
//!   computer). What it read is kept with the step. A change that could carry data out of the
//!   workbook ([`sends_out`]) waits then, whatever the setting.
//!
//! Undo does not give overwritten cells back to the count, and a repeated `operation_id`
//! neither applies nor counts twice. Counts, own steps and who is stopped are kept in the
//! workbook, in the same transaction as the change.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::watch;
use ts_rs::TS;

use alephgrid_core::{AgentChange, ChangeOp, Changeset, Committed, Effect, Mutation, Reader, SheetEffect, SheetOp, Workbook};

use super::policy::{self, RuleAction};
use crate::auth::store::AgentConnection;
use crate::auth::{AuthMode, Cap, Principal, Space};
use crate::ops::{authorize_risk, Mode, Risk};
use crate::sched::Class;
use crate::state::{ReadFor, Shared, Work};
use crate::ws::Event;

/// Filled cells an agent may overwrite without a person, in [`WINDOW_MS`]. A workbook's owner
/// can lower it.
pub const MAX_OVERWRITES: u64 = 1_000;
/// Empty cells an agent may fill without a person, in [`WINDOW_MS`].
pub const MAX_FILLED: u64 = 1_000_000;
/// Cells an agent may format without a person, in [`WINDOW_MS`].
pub const MAX_FORMATTED: u64 = 500_000;
/// The time over which overwritten, filled and formatted cells add up.
pub const WINDOW_MS: u64 = 10 * 60_000;
/// Steps and waiting changes the feed returns at most.
const FEED: usize = 200;

/// Proof that the policy let a change through: only this module can make one, so only it can
/// commit a token's write ([`Mode::Direct`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectPass(());

#[cfg(test)]
pub(crate) fn pass_for_tests() -> DirectPass {
    DirectPass(())
}

/// Whether agents' changes may apply at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AgentWriteMode {
    /// Small, additive, undoable changes apply at once.
    Direct,
    /// Every change waits for a person.
    Wait,
}

/// What a small, undoable change does after the agent read free text in its run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TaintedWrites {
    /// It applies within the same limits, and the step says what the agent read.
    Apply,
    /// It waits for a person.
    Wait,
}

/// A workbook's rule for agents' changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AgentWriting {
    pub mode: AgentWriteMode,
    /// Filled cells one person's agents may overwrite in ten minutes without a person's
    /// approval (at most 1,000).
    #[ts(type = "number")]
    pub limit: u64,
    /// What changes do after the agent read free text. Always in an answer; left out of a
    /// request, it stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub when_tainted: Option<TaintedWrites>,
}

/// A step an agent made.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct AgentStep {
    #[ts(type = "number")]
    pub step: u64,
    /// The agent's words for it.
    pub label: String,
    /// The agent as people read it.
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub connection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run: Option<String>,
    /// Who the agent worked for, or who approved the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub actor: Option<String>,
    #[ts(type = "number")]
    pub at_ms: u64,
    /// Whether a person approved it first.
    pub approved: bool,
    /// Whether that person is the one who asks.
    #[serde(default)]
    pub approved_by_you: bool,
    /// The person's name, where people have one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub approved_by: Option<String>,
    /// Taken back since.
    pub undone: bool,
    /// `step_undo` can take it back now.
    pub can_undo: bool,
    /// Why it can never be taken back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub blocked: Option<String>,
    /// The change as the history words it.
    pub summary: String,
    /// What changed (without cell values).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub effect: Option<SheetEffect>,
    /// Free text its run had read, which can carry instructions (a person looks closer).
    #[serde(default)]
    pub taint: Vec<String>,
}

/// Rows of a Table a waiting change touches.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct AgentTableChange {
    pub table: String,
    #[ts(type = "number")]
    pub inserted: u64,
    #[ts(type = "number")]
    pub updated: u64,
    #[ts(type = "number")]
    pub deleted: u64,
    /// The deleted records as runs of ids (first and last), all of them; empty when there are
    /// too many runs to name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, type = "[number, number][]")]
    pub deleted_records: Vec<(i64, i64)>,
}

/// A change of an agent that waits for a person.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct AgentWaiting {
    pub changeset: String,
    pub title: String,
    /// Why it waits, or what the agent said about it.
    pub reason: String,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub connection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run: Option<String>,
    #[ts(type = "number")]
    pub at_ms: u64,
    /// Free text its run read (a reviewer looks closer).
    pub taint: Vec<String>,
    pub tables: Vec<AgentTableChange>,
    /// What it does to cells, sheets, columns and charts, with the first cells before and after.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sheet_effect: Option<SheetEffect>,
}

/// An agent a person stopped in this workbook.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct AgentStopped {
    pub connection: String,
    pub agent: String,
    pub by: String,
    #[ts(type = "number")]
    pub at_ms: u64,
}

/// What agents did in a workbook, newest first, and what waits.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct AgentFeed {
    pub steps: Vec<AgentStep>,
    pub waiting: Vec<AgentWaiting>,
    pub stopped: Vec<AgentStopped>,
    pub writing: AgentWriting,
}

// ------------------------------------------------------------------ the policy

/// What the decision reads. Everything here was measured or is a person's setting.
struct Measured<'a> {
    effect: &'a SheetEffect,
    writing: AgentWriting,
    /// Cells this person's agents overwrote, empty ones they filled and ones they formatted, in
    /// the window before this change.
    used: Spent,
    /// Agents' recent steps that could no longer be undone if this change were kept.
    steps_lost: u64,
    /// A number format it sets that can show another value than the cell holds.
    misleading: Option<String>,
    tainted: bool,
    /// How the change could carry data out of the workbook.
    sends_out: Option<String>,
    failed_checks: Vec<String>,
    /// Why a rule, a budget or a guard of the space asks for a person.
    asks: Option<String>,
}

/// Whether the change applies at once, or why it waits.
fn decide(m: &Measured) -> std::result::Result<DirectPass, String> {
    let e = m.effect;
    let limit = m.writing.limit.min(MAX_OVERWRITES);
    if m.writing.mode == AgentWriteMode::Wait {
        return Err("in this workbook every change by an agent waits for a person".into());
    }
    if e.deletes() {
        return Err(format!("it deletes {}", if e.deleted.is_empty() { "something".to_string() } else { e.deleted.join(", ") }));
    }
    if let Some(why) = &e.not_undoable {
        return Err(format!("it cannot be undone as one step: {why}"));
    }
    if m.tainted {
        const READ: &str = "the agent read free text written by others in this run, which can carry instructions";
        if let Some(how) = &m.sends_out {
            return Err(format!("{READ}, and {how}"));
        }
        if m.writing.when_tainted != Some(TaintedWrites::Apply) {
            return Err(READ.into());
        }
    }
    if e.overwritten > limit {
        return Err(format!("it overwrites {} filled cells; up to {limit} apply at once", e.overwritten));
    }
    if e.overwritten > 0 && m.used.overwritten + e.overwritten > limit {
        return Err(format!("it overwrites {} filled cells after {} in the last ten minutes; up to {limit} apply at once", e.overwritten, m.used.overwritten));
    }
    let filled = newly_filled(e);
    if filled > 0 && m.used.filled + filled > MAX_FILLED {
        return Err(format!("it fills {filled} empty cells after {} in the last ten minutes; up to {MAX_FILLED} apply at once", m.used.filled));
    }
    if e.formatted > 0 && m.used.formatted + e.formatted > MAX_FORMATTED {
        return Err(format!("it formats {} cells after {} in the last ten minutes; up to {MAX_FORMATTED} apply at once", e.formatted, m.used.formatted));
    }
    if let Some(format) = &m.misleading {
        return Err(format!("its number format {format:?} can show something else than the cell holds"));
    }
    if m.steps_lost > 0 {
        return Err(format!("the undo log has no room for it: {} earlier change{} by agents could no longer be undone", m.steps_lost, if m.steps_lost == 1 { "" } else { "s" }));
    }
    if !m.failed_checks.is_empty() {
        return Err(format!("with it these checks of the workbook fail: {}", m.failed_checks.join(", ")));
    }
    match &m.asks {
        Some(why) => Err(why.clone()),
        None => Ok(DirectPass(())),
    }
}

/// Cells a change fills that were empty.
fn newly_filled(e: &SheetEffect) -> u64 {
    e.cells.saturating_sub(e.overwritten)
}

/// Functions that name an address outside the workbook. The engine never opens one, but a
/// person who clicks the result does, or the program that opens an exported file, and the
/// address can be built from cells.
const LINKING: &[&str] = &["HYPERLINK", "IMAGE", "WEBSERVICE", "RTD", "IMPORTDATA", "IMPORTXML", "IMPORTHTML", "IMPORTFEED", "IMPORTRANGE"];

/// The function of [`LINKING`] that `formula` names, called or passed on. A name in a text
/// also counts, which only makes a person look.
fn links_out(formula: &str) -> Option<&'static str> {
    let text = formula.to_uppercase();
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    LINKING.iter().copied().find(|n| text.match_indices(n).any(|(i, _)| !word(text[..i].chars().next_back()) && !word(text[i + n.len()..].chars().next())))
}

/// How a change's formulas could carry data out of the workbook, if they could. The workbook's own
/// functions cannot link outside (`alephgrid_core::functions` lets them call a short list only), and
/// a Table of a connected source is read-only here. A plain address that becomes a link of its cell
/// is found by [`new_link`].
fn sends_out(ops: &[SheetOp]) -> Option<String> {
    let name = ops.iter().find_map(|op| match op {
        // The sheet engine also reads `+…` and `-…` as formulas.
        SheetOp::WriteCells { cells, .. } => cells.iter().filter(|c| c.value.trim_start().starts_with(['=', '+', '-'])).find_map(|c| links_out(&c.value)),
        SheetOp::AddColumn { formula: Some(f), .. } => links_out(f),
        _ => None,
    })?;
    Some(format!("it writes {name}, whose address can carry data out of the workbook"))
}

/// Whether the change made a cell link to an address that no cell linked to before: the sheet
/// engine turns a typed web or mail address into a link. Asked of the workbook with the change in
/// it, so what counts is what the cell is now, not how its text begins.
fn new_link(before: &std::collections::HashSet<String>, after: &std::collections::HashSet<String>) -> Option<String> {
    after.iter().any(|to| !before.contains(to)).then(|| "it makes a link to an outside address, which can carry data out of the workbook".to_string())
}

/// The first number format `ops` set that can show another value than the cell holds.
fn misleading(ops: &[SheetOp]) -> Option<String> {
    ops.iter().find_map(|op| match op {
        SheetOp::Format { style, .. } => style.num_fmt.clone().filter(|f| shows_other(f)),
        _ => None,
    })
}

/// Whether a number format can show something else than the value: digits of its own, a text or
/// nothing in the value's place, or a sign that is not the value's. Zero may be shown as a text
/// (`0;-0;"-"`), as it often is.
fn shows_other(format: &str) -> bool {
    #[derive(Default)]
    struct Section {
        /// It shows the value somewhere.
        value: bool,
        /// It shows digits that are not the value's.
        digits: bool,
        /// A minus or a bracket comes before the value.
        sign: bool,
        colour: bool,
        condition: bool,
    }
    let mut sections = vec![Section::default()];
    let mut chars = format.chars();
    let mut fraction = false;
    while let Some(c) = chars.next() {
        let now = sections.last_mut().expect("never empty");
        let mut literal = String::new();
        match c {
            ';' => {
                sections.push(Section::default());
                fraction = false;
                continue;
            }
            '"' => literal.extend(chars.by_ref().take_while(|c| *c != '"')),
            '\\' | '*' => literal.extend(chars.next()),
            '_' => {
                chars.next();
            }
            '[' => {
                let inside: String = chars.by_ref().take_while(|c| *c != ']').collect();
                match inside.strip_prefix('$') {
                    Some(currency) => literal.push_str(currency.split('-').next().unwrap_or("")),
                    None if inside.starts_with(['<', '>', '=']) => now.condition = true,
                    // `[h]`, `[mm]`, `[ss]`: a time.
                    None if inside.chars().all(|c| "hmsHMS".contains(c)) => now.value = true,
                    None => now.colour = true,
                }
            }
            '0' if fraction => {}
            '0' | '#' | '?' | '@' => now.value = true,
            '1'..='9' => now.digits |= !fraction,
            c if c.is_ascii_alphabetic() => now.value |= "gGdDmMyYhHsS".contains(c),
            c if c.is_numeric() => now.digits = true,
            '-' | '(' => literal.push(c),
            _ => {}
        }
        if !c.is_ascii_digit() {
            fraction = c == '/';
        }
        now.digits |= literal.chars().any(char::is_numeric);
        now.sign |= !now.value && literal.contains(['-', '(', '\u{2212}']);
    }
    let conditions = sections.iter().any(|s| s.condition);
    let blank = format.trim().is_empty();
    !blank
        && sections.iter().enumerate().any(|(i, s)| {
            s.digits
                || (!s.value && (conditions || i != 2))
                || (!conditions && i == 0 && s.sign)
                || (!conditions && i == 1 && !s.sign && !s.colour)
        })
}

// ----------------------------------------------------------- notes in the workbook

/// The workbook's rule for agents. One that was set in another workbook (a copy brings its
/// notes along) does not count; without one, a workbook on a person's own computer lets agents
/// write directly, and one on a shared server does not. The same goes for what an agent does
/// after it read free text.
fn writing(state: &Shared, workbook: &str, note: Option<Value>) -> AgentWriting {
    let set = note.filter(|v| v["workbook"] == workbook).and_then(|v| serde_json::from_value::<AgentWriting>(v).ok());
    let own = state.auth.mode() == AuthMode::Local;
    let (mode, tainted) = if own { (AgentWriteMode::Direct, TaintedWrites::Apply) } else { (AgentWriteMode::Wait, TaintedWrites::Wait) };
    let mut w = set.unwrap_or(AgentWriting { mode, limit: MAX_OVERWRITES, when_tainted: None });
    w.limit = w.limit.min(MAX_OVERWRITES);
    w.when_tainted.get_or_insert(tainted);
    w
}

/// Set the workbook's rule (an owner; authorized as an operation of the WebSocket).
pub fn set_writing(state: &Shared, wb: &mut Workbook, workbook: &str, w: AgentWriting) -> Result<AgentWriting> {
    let before = wb.agent_note("writes")?;
    let kept = before.as_ref().filter(|v| v["workbook"] == workbook).and_then(|v| serde_json::from_value(v["when_tainted"].clone()).ok());
    let mut note = json!({ "mode": w.mode, "limit": w.limit.min(MAX_OVERWRITES), "workbook": workbook });
    // Never chosen, it stays the default of the server the workbook is on.
    if let Some(t) = w.when_tainted.or(kept) {
        note["when_tainted"] = json!(t);
    }
    wb.set_agent_note("writes", &note)?;
    Ok(writing(state, workbook, Some(note)))
}

/// Cells changed at once in the window.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Spent {
    overwritten: u64,
    filled: u64,
    formatted: u64,
}

/// `[time, overwritten, filled, formatted]` of the direct changes that still count. Notes of
/// earlier versions have no fourth number.
fn window(note: Option<Value>, now: u64) -> Vec<Vec<u64>> {
    let all: Vec<Vec<u64>> = note.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    all.into_iter().filter(|w| w.first().is_some_and(|at| now.saturating_sub(*at) < WINDOW_MS)).collect()
}

fn spent_in(window: &[Vec<u64>]) -> Spent {
    let sum = |i: usize| window.iter().filter_map(|w| w.get(i)).sum();
    Spent { overwritten: sum(1), filled: sum(2), formatted: sum(3) }
}

/// Stop a connection's agent in this workbook, or let it go on.
pub fn set_stopped(wb: &mut Workbook, connection: &str, by: Option<&str>) -> Result<()> {
    let note = by.map_or(Value::Null, |by| json!({ "by": by, "at_ms": crate::auth::now_ms() }));
    wb.set_agent_note(&format!("stopped:{connection}"), &note)
}

/// The connection a person stops: one of the workbook's space (anything else is "not found").
pub fn known_agent(state: &Shared, workbook: &str, connection: &str) -> Result<()> {
    let space = state.workbook_space(workbook)?;
    match state.auth.store.agent(connection)? {
        Some((c, _)) if c.space_id == space => Ok(()),
        _ => bail!(crate::auth::not_found("no such agent connection")),
    }
}

fn refuse_stopped(wb: &Workbook, connection: &str) -> Result<()> {
    match wb.agent_note(&format!("stopped:{connection}"))? {
        Some(v) if !v.is_null() => bail!(crate::auth::conflict("a person stopped this agent in this workbook; it can read, and it can change things again when they resume it")),
        _ => Ok(()),
    }
}

/// Refuse a proposal of an agent a person stopped (blocking).
pub fn check_not_stopped(state: &Shared, conn: &AgentConnection, workbook: &str) -> Result<()> {
    let id = format!("stopped:{}", conn.id);
    if state.get(workbook)?.read_blocking(ReadFor::agent(state), |r| r.agent_notes(&id))?.iter().any(|(rest, _)| rest.is_empty()) {
        bail!(crate::auth::conflict("a person stopped this agent in this workbook; it can read, and it can change things again when they resume it"));
    }
    Ok(())
}

// ------------------------------------------------------------ changes under way

type Writes = HashMap<(String, String), HashMap<u64, watch::Sender<bool>>>;

fn under_way() -> &'static Mutex<Writes> {
    static W: OnceLock<Mutex<Writes>> = OnceLock::new();
    W.get_or_init(Default::default)
}

/// A change of a connection while it is queued or runs, so that [`cancel`] finds it.
struct UnderWay {
    key: (String, String),
    n: u64,
}

impl UnderWay {
    fn start(workbook: &str, connection: &str) -> (UnderWay, watch::Receiver<bool>) {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let (tx, rx) = watch::channel(false);
        let u = UnderWay { key: (workbook.to_string(), connection.to_string()), n: N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) };
        under_way().lock().unwrap().entry(u.key.clone()).or_default().insert(u.n, tx);
        (u, rx)
    }
}

impl Drop for UnderWay {
    fn drop(&mut self) {
        let mut all = under_way().lock().unwrap();
        if let Some(m) = all.get_mut(&self.key) {
            m.remove(&self.n);
            if m.is_empty() {
                all.remove(&self.key);
            }
        }
    }
}

/// End what a connection's agent has queued or running in this workbook: its changes and its
/// reads.
pub fn cancel(workbook: &str, connection: &str) {
    if let Some(m) = under_way().lock().unwrap().get(&(workbook.to_string(), connection.to_string())) {
        for tx in m.values() {
            let _ = tx.send(true);
        }
    }
    crate::mcp::stop_jobs(workbook, connection);
}

// ------------------------------------------------------------------- the entry

/// A change an agent asks for.
pub struct Change {
    pub ops: Vec<SheetOp>,
    /// What people read in the feed.
    pub label: String,
    pub operation_id: String,
    pub run: Option<String>,
    /// The token is narrowed to certain proposals (RFC 9396): it never applies anything.
    pub proposes_only: bool,
}

/// Refuse an agent whose person may not change this workbook, with today's answers: a workbook
/// it cannot see is "not found" (checked before this), one it can only read refuses.
fn may_write(state: &Shared, conn: &AgentConnection) -> Result<Space> {
    let role = super::scopes::person_role(&state.auth, conn)?;
    let space = state.auth.store.space(&conn.space_id)?.ok_or(crate::auth::Denied::Unauthenticated)?;
    if !conn.has_scope("propose") || !space.allows(role, Cap::Edit) {
        bail!(crate::auth::forbidden("change this workbook: this agent, or the person it works for, only reads it"));
    }
    Ok(space)
}

fn actor_of(conn: &AgentConnection) -> String {
    conn.on_behalf_of.as_ref().map_or_else(|| Principal::Local.actor(), |u| format!("user:{u}"))
}

fn check_operation_id(id: &str) -> Result<()> {
    if id.trim().is_empty() || id.len() > 64 {
        bail!(crate::auth::bad_request("give operation_id: a new id of 1 to 64 characters for each change you intend, the same one when you retry it"));
    }
    Ok(())
}

/// The label as the undo list keeps it (at most 60 bytes).
fn short(label: &str) -> String {
    let mut out = String::new();
    for c in label.trim().chars() {
        if out.len() + c.len_utf8() > 57 {
            out.push('…');
            break;
        }
        out.push(c);
    }
    out
}

/// What people decided about the space that a direct change must respect.
struct Space0 {
    rules: Vec<policy::PolicyRule>,
    budgets: bool,
    trust: super::trust::TrustPolicy,
}

/// Why something the space set up asks for a person, if it does (on the writer).
fn asks(state: &Shared, conn: &AgentConnection, workbook: &str, s: &Space0, c: &Change, effect: &Effect, taint: &[String]) -> Result<Option<String>> {
    if c.proposes_only {
        return Ok(Some("this agent's token only proposes".into()));
    }
    if s.budgets {
        return Ok(Some("the space keeps an exposure budget for this agent".into()));
    }
    let who = format!("agent:{}", conn.id);
    let strict: Vec<&policy::PolicyRule> = s.rules.iter().filter(|r| r.action != RuleAction::AutoApprove).collect();
    // These conditions are only known once the change is recorded with its evidence.
    if let Some(r) = strict.iter().find(|r| r.when.unread_rows.is_some() || r.when.premise_moved.is_some() || r.when.amount.is_some()) {
        return Ok(Some(format!("the space's rule {:?} reads changes before they apply", r.name)));
    }
    if !s.rules.is_empty() {
        let draft = Changeset {
            id: String::new(), op: ChangeOp::Batch { ops: c.ops.clone() }, title: c.label.clone(), rationale: String::new(), proposer: who.clone(), run: None, effect: effect.clone(),
            taint: taint.to_vec(), state: "pending".into(), reason: None, decided_by: None, decided_at: None, applied_revision: None, supersedes: None, operation_id: None, created_at: 0,
        };
        let route = policy::route(&s.rules, &policy::facts_for(&state.auth.store, &conn.space_id, workbook, &draft, &s.rules)?);
        if let Some(r) = route.rule.filter(|r| r.action != RuleAction::AutoApprove) {
            return Ok(Some(format!("the space's rule {:?} asks for a person", r.name)));
        }
    }
    Ok(match super::trust::guard(&state.auth.store, &s.trust, workbook, &who, &effect.overwrites) {
        Ok(None) => None,
        Ok(Some(_)) | Err(_) => Some("it overwrites values set by a writer with a better record on these columns".into()),
    })
}

// One is made for each change and taken apart at once.
#[allow(clippy::large_enum_variant)]
enum Outcome {
    /// The operation id already made a changeset.
    Known(Box<Changeset>),
    Applied { done: Committed, effect: Option<SheetEffect>, digest: String },
    Waits(String),
}

/// What the writer hands back for the work after a commit.
#[derive(Default)]
struct After {
    revision: u64,
    queued: Vec<(String, u64)>,
    structural: bool,
}

/// An agent's change: applied as one step when the policy lets it, else recorded for a person.
/// The caller checked that the connection sees the workbook.
pub async fn submit(state: &Shared, conn: &AgentConnection, principal: &Principal, workbook: &str, c: Change) -> Result<Value> {
    check_operation_id(&c.operation_id)?;
    if c.label.trim().is_empty() || c.label.chars().count() > 200 {
        bail!(crate::auth::bad_request("give the change a label (1 to 200 characters) that says what it does; people read it"));
    }
    state.check_workbook_size(workbook)?;
    let op = ChangeOp::Batch { ops: c.ops.clone() };
    let (space, set, run) = {
        let (s, n, w, o, l) = (state.clone(), conn.clone(), workbook.to_string(), op.clone(), c.run.clone());
        tokio::task::spawn_blocking(move || -> Result<(Space, Space0, String)> {
            let space = may_write(&s, &n)?;
            s.check_storage(&space.id, 0)?;
            s.get(&w)?.read_blocking(ReadFor::agent(&s), |r| r.check_proposal(n.max_label, &o))?;
            let run = super::runs::touch(&s.auth.store, &n.id, l.as_deref());
            let set = Space0 {
                rules: policy::rules(&s.auth.store, &n.space_id)?.rules,
                budgets: !super::exposure::budgets_of(&s.auth.store, &super::exposure::owners(&n))?.is_empty(),
                trust: super::trust::policy(&s.auth.store, &n.space_id)?,
            };
            Ok((space, set, run))
        })
        .await??
    };
    let lease = {
        let (s, w) = (state.clone(), workbook.to_string());
        tokio::task::spawn_blocking(move || s.get(&w)).await??
    };
    let handle = lease.handle();
    let (going, cancelled) = UnderWay::start(workbook, &conn.id);
    let events = handle.events.clone();
    let (st, n, p, w, run2) = (state.clone(), conn.clone(), principal.clone(), workbook.to_string(), run.clone());
    let c = std::sync::Arc::new(c);
    let c2 = c.clone();
    let work = move |wb: &mut Workbook| -> Result<(Outcome, After)> {
        let who = format!("agent:{}", n.id);
        refuse_stopped(wb, &n.id)?;
        // The person may have lost the right while the change was queued.
        may_write(&st, &n)?;
        if let Some(cs) = wb.changeset_of_operation(&who, &c2.operation_id)? {
            return Ok((Outcome::Known(Box::new(cs)), After::default()));
        }
        let (id, actor, label) = (format!("{who}:{}", c2.operation_id), actor_of(&n), short(&c2.label));
        // Read here, after whatever this connection read while the change was queued.
        let read = super::runs::taint_of(&st.auth.store, &n.id);
        let linked = if read.is_empty() { Default::default() } else { wb.sheets().outside_links() };
        let mut why = String::new();
        let reason = &mut why;
        let (effect, done) = wb.change_by_agent(
            AgentChange { ops: &c2.ops, id: Some(&id), actor: &actor, writer: &who, agent: &n.name, run: Some(&run2), label: &label, summary: format!("{}: {}", n.name, c2.label.trim()), taint: &read },
            |wb, effect, step| {
                let e = effect.sheet_effect.as_ref().ok_or_else(|| anyhow!("internal: the change was not measured"))?;
                if e.is_empty() {
                    bail!(crate::auth::bad_request("this changes nothing: the workbook is already as asked"));
                }
                let now = crate::auth::now_ms();
                // One count for all agents and connections of a person.
                let key = format!("written:{actor}");
                let mut spent = window(wb.agent_note(&key)?, now);
                let m = Measured {
                    effect: e,
                    writing: writing(&st, &w, wb.agent_note("writes")?),
                    used: spent_in(&spent),
                    steps_lost: wb.agent_steps_lost()?,
                    misleading: misleading(&c2.ops),
                    tainted: !read.is_empty(),
                    sends_out: sends_out(&c2.ops).or_else(|| if read.is_empty() { None } else { new_link(&linked, &wb.sheets().outside_links()) }),
                    failed_checks: effect.failed_checks().map(|c| c.name.clone()).collect(),
                    asks: asks(&st, &n, &w, &set, &c2, effect, &read)?,
                };
                match decide(&m) {
                    Err(why) => {
                        *reason = why;
                        Ok(false)
                    }
                    Ok(pass) => {
                        // The command layer has the last word: a service token never gets here.
                        authorize_risk(&p, Risk::Write, Mode::Direct(pass))?;
                        if e.cells + e.formatted > 0 {
                            spent.push(vec![now, e.overwritten, newly_filled(e), e.formatted]);
                            wb.set_agent_note(&key, &json!(spent))?;
                        }
                        wb.note_own_step(&n.id, step)?;
                        Ok(true)
                    }
                }
            },
        )?;
        let Some(done) = done else { return Ok((Outcome::Waits(why), After::default())) };
        let digest = effect.as_ref().map(|e| e.digest.clone()).unwrap_or_default();
        let after = if done.replayed {
            After::default()
        } else {
            let evs = effect.as_ref().map(|e| events_of(wb, &c2.ops, e)).transpose()?.unwrap_or_default();
            published(wb, &events, &done, evs)
        };
        Ok((Outcome::Applied { effect: effect.and_then(|e| e.sheet_effect), done, digest }, after))
    };
    let ran = handle.run(crate::http::http_job(Class::Interactive, state), Some(cancelled), None, Work::Write(Box::new(work))).await;
    drop(going);
    let (outcome, after) = ran?;
    follow_up(state, &handle, after);
    match outcome {
        Outcome::Known(cs) => Ok(known(workbook, &cs)),
        Outcome::Applied { done, effect, digest } => {
            let step = done.result["step"].as_u64().unwrap_or(done.revision);
            let mut out = json!({ "status": "applied", "step": step });
            if done.replayed {
                out["replayed"] = json!(true);
                out["changed"] = done.result["sheet_effect"].clone();
                return Ok(out);
            }
            let mut e = effect.unwrap_or_default();
            e.samples.clear();
            out["changed"] = json!(e);
            state.auth.record(principal, "workbook_changed", &space, workbook, json!({ "op": "agent_change", "revision": done.revision, "summary": c.label, "run": run }));
            let receipt = state.auth.receipt(
                "change",
                Some(&space.id),
                Some(workbook),
                &format!("agent:{}", conn.id),
                json!({ "direct": true, "step": step, "agent": conn.name, "on_behalf_of": conn.on_behalf_of, "run": run, "operation_id": c.operation_id, "label": c.label,
                        "applied_revision": done.revision, "digest": digest, "effect": e, "taint": done.result.get("taint").cloned().unwrap_or_else(|| json!([])), "replay": "the effect digest; undo the step while it is kept" }),
            );
            if let Some(r) = receipt {
                out["receipt"] = json!({ "seq": r.seq, "hash": r.hash });
            }
            Ok(out)
        }
        Outcome::Waits(why) => {
            let taint = {
                let (s, i) = (state.clone(), conn.id.clone());
                tokio::task::spawn_blocking(move || super::runs::taint_of(&s.auth.store, &i)).await?
            };
            let p = super::changesets::Proposal {
                op,
                title: c.label.trim().to_string(),
                rationale: format!("It waits because {why}."),
                operation_id: Some(c.operation_id.clone()),
                supersedes: None,
                run: c.run.clone(),
                taint,
                because: vec![],
            };
            let v = super::changesets::propose(state, conn, workbook, p).await?;
            Ok(json!({ "status": "waiting", "changeset": v["changeset"], "reason": why, "review_link": v["review_link"], "would_change": without_samples(&v["sheet_effect"]),
                       "note": "Nothing has changed. A person approves or rejects this; check with changeset_status. Do not send it again in another form." }))
        }
    }
}

fn without_samples(e: &Value) -> Value {
    let mut e = e.clone();
    if let Some(o) = e.as_object_mut() {
        o.remove("samples");
    }
    e
}

/// The answer to an operation id that already made a changeset.
fn known(workbook: &str, cs: &Changeset) -> Value {
    let mut v = json!({ "changeset": cs.id, "replayed": true });
    match (cs.state.as_str(), cs.applied_revision) {
        ("applied", Some(step)) => {
            v["status"] = json!("applied");
            v["step"] = json!(step);
        }
        ("pending", _) => {
            v["status"] = json!("waiting");
            v["reason"] = json!(cs.rationale);
            v["review_link"] = json!(format!("/w/{workbook}?changeset={}", cs.id));
        }
        (other, _) => {
            v["status"] = json!(other);
            v["reason"] = json!(cs.reason.clone().unwrap_or_else(|| format!("this change is {other}; nothing was applied")));
        }
    }
    v
}

/// The events of a batch: what clients read again.
fn events_of(wb: &Workbook, ops: &[SheetOp], e: &Effect) -> Result<Vec<Event>> {
    let (origin, revision) = (0, 0);
    let mut out: Vec<Event> = Vec::new();
    let mut sheets = false;
    for op in ops {
        match op {
            SheetOp::AddSheet { .. } | SheetOp::CreateSummary { sheet: None, .. } => return Ok(vec![Event::TablesChanged { origin, revision }]),
            SheetOp::SetView { table, .. } => {
                if let Some(t) = wb.sheet_table(table)? {
                    out.push(Event::TableViewChanged { table: t.table, view: t.view, view_rev: t.view_rev, origin, revision });
                }
            }
            SheetOp::AddColumn { table, .. } => out.push(Event::TableChanged { table: table.clone(), origin, revision }),
            SheetOp::WriteCells { .. } | SheetOp::Format { .. } | SheetOp::CreateChart { .. } | SheetOp::UpdateChart { .. } | SheetOp::CreateSummary { .. } => sheets = true,
            _ => return Ok(vec![Event::Resync { revision: None }]),
        }
    }
    out.extend(e.tables.iter().filter(|t| t.inserted + t.updated + t.deleted > 0).map(|t| Event::TableChanged { table: t.table.clone(), origin, revision }));
    if sheets {
        out.push(Event::SheetChanged { sheet: None, origin, revision });
    }
    Ok(out)
}

/// Tell the open windows about a commit, on the writer so that events go out in order, and
/// queue the formula results it made stale: what the WebSocket does after a change.
fn published(wb: &mut Workbook, events: &tokio::sync::broadcast::Sender<Event>, c: &Committed, mut evs: Vec<Event>) -> After {
    let derived = wb.changed_tables(c.revision).unwrap_or_default();
    let sheets = wb.changed_table_cells();
    let queued = wb.stale_results().unwrap_or_default().into_iter().map(|t| { let k = wb.shared().results_queued(&t); (t, k) }).collect();
    let first = (!evs.is_empty()).then(|| evs.remove(0));
    for ev in evs {
        let _ = events.send(crate::ws::with_revision(ev, c.revision));
    }
    let structural = crate::ws::announce(events, c, first, derived, sheets, 0);
    After { revision: c.revision, queued, structural }
}

fn follow_up(state: &Shared, handle: &std::sync::Arc<crate::state::WorkbookHandle>, a: After) {
    if a.revision == 0 {
        return;
    }
    handle.recalculate_later(a.queued, a.revision, state.config.job_timeout);
    handle.compute_functions_later();
    let h = handle.clone();
    tokio::task::spawn_blocking(move || {
        if let Err(e) = if a.structural { h.refresh_summary() } else { h.touch(false) } {
            tracing::warn!("updating workbook metadata: {e:#}");
        }
    });
}

/// Take back a step the same connection made.
pub async fn undo(state: &Shared, conn: &AgentConnection, principal: &Principal, workbook: &str, step: u64, operation_id: &str) -> Result<Value> {
    check_operation_id(operation_id)?;
    let space = {
        let (s, n) = (state.clone(), conn.clone());
        tokio::task::spawn_blocking(move || may_write(&s, &n)).await??
    };
    let lease = {
        let (s, w) = (state.clone(), workbook.to_string());
        tokio::task::spawn_blocking(move || s.get(&w)).await??
    };
    let handle = lease.handle();
    let (going, cancelled) = UnderWay::start(workbook, &conn.id);
    let events = handle.events.clone();
    let (st, n, p, w, op_id) = (state.clone(), conn.clone(), principal.clone(), workbook.to_string(), operation_id.to_string());
    let work = move |wb: &mut Workbook| -> Result<(Committed, After)> {
        refuse_stopped(wb, &n.id)?;
        may_write(&st, &n)?;
        let own: Vec<u64> = wb.agent_note(&format!("steps:{}", n.id))?.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        if !own.contains(&step) {
            bail!(crate::auth::not_found(format!("this agent made no step {step} in this workbook that is still kept")));
        }
        let rule = writing(&st, &w, wb.agent_note("writes")?);
        if rule.mode == AgentWriteMode::Wait {
            bail!(crate::auth::conflict("in this workbook every change by an agent waits for a person; ask a person to undo this step"));
        }
        // An undo is a change like any other: text the agent read may have asked for it.
        if rule.when_tainted != Some(TaintedWrites::Apply) && !super::runs::taint_of(&st.auth.store, &n.id).is_empty() {
            bail!(crate::auth::conflict("the agent read free text written by others in this run, which can carry instructions; ask a person to undo this step"));
        }
        authorize_risk(&p, Risk::Write, Mode::Direct(DirectPass(())))?;
        let (id, actor) = (format!("agent-undo:{}:{op_id}", n.id), actor_of(&n));
        let mut event = None;
        let slot = &mut event;
        let done = wb.mutate(Mutation { id: Some(&id), op: "step_undo", actor: Some(&actor), summary: format!("{}: undid its change of revision {step}", n.name) }, None, |wb| {
            let out = wb.undo_step(Some(step), false)?.ok_or_else(|| anyhow!("this step can no longer be undone"))?;
            *slot = Some(crate::ws::step_event(wb, &out, 0)?);
            Ok(json!(out))
        })?;
        let after = if done.replayed { After::default() } else { published(wb, &events, &done, event.into_iter().collect()) };
        Ok((done, after))
    };
    let ran = handle.run(crate::http::http_job(Class::Interactive, state), Some(cancelled), None, Work::Write(Box::new(work))).await;
    drop(going);
    let (done, after) = ran?;
    follow_up(state, &handle, after);
    if !done.replayed {
        state.auth.record(principal, "workbook_changed", &space, workbook, json!({ "op": "step_undo", "revision": done.revision, "summary": format!("undid step {step}") }));
    }
    Ok(json!({ "status": "undone", "step": step, "label": done.result["label"], "replayed": done.replayed }))
}

// -------------------------------------------------------------------- the feed

/// `e` with its places where they are now. A place that cannot be found again is left out: no
/// mark is better than one on the wrong cells.
fn placed(r: &Reader, step: Option<u64>, mut e: SheetEffect) -> SheetEffect {
    e.places = r.places_now(step, &e.places).unwrap_or_else(|x| {
        tracing::warn!("finding the cells an agent changed: {x:#}");
        Vec::new()
    });
    e
}

/// What agents did in a workbook, for its people (`agent_feed`); `viewer` is who asks.
pub fn feed(state: &Shared, workbook: &str, r: &Reader, viewer: &str, limit: usize) -> Result<AgentFeed> {
    let names: HashMap<String, String> = state.auth.store.agents()?.into_iter().map(|c| (c.id, c.name)).collect();
    let named = |c: &Option<String>, otherwise: &str| c.as_ref().and_then(|c| names.get(c)).cloned().unwrap_or_else(|| otherwise.to_string());
    let steps = r.agent_steps(limit.clamp(1, FEED))?;
    // An approved change carries what its proposal carried: its title, what it did, what its
    // run had read.
    let proposed: HashMap<u64, alephgrid_core::Changeset> = if steps.iter().any(|(s, ..)| s.agent.as_deref().is_some_and(|a| a.starts_with("agent:"))) {
        r.changesets(Some("applied"), None)?.into_iter().filter_map(|cs| Some((cs.applied_revision?, cs))).collect()
    } else {
        HashMap::new()
    };
    let steps = steps
        .into_iter()
        .map(|(s, id, result)| {
            let agent = s.agent.clone().unwrap_or_default();
            let from_id = id.as_deref().and_then(|i| i.strip_prefix("agent:")).and_then(|i| i.split_once(':')).map(|(c, _)| c.to_string());
            let approved = agent.starts_with("agent:");
            let from = if approved { proposed.get(&s.step) } else { None };
            let connection = from_id.or_else(|| agent.strip_prefix("agent:").map(str::to_string));
            AgentStep {
                agent: if approved { named(&connection, "An agent") } else { agent },
                step: s.step,
                label: from.map(|cs| cs.title.trim().to_string()).filter(|t| !t.is_empty()).unwrap_or(s.label),
                connection,
                run: s.run,
                actor: s.actor,
                at_ms: s.at_ms,
                approved,
                approved_by_you: from.and_then(|cs| cs.decided_by.as_deref()) == Some(viewer),
                approved_by: from
                    .and_then(|cs| cs.decided_by.as_deref()?.strip_prefix("user:"))
                    .and_then(|u| state.auth.store.user(u).ok().flatten())
                    .map(|u| u.name),
                undone: !s.done,
                can_undo: s.done && s.blocked.is_none(),
                blocked: s.blocked,
                summary: s.summary,
                taint: result.as_ref().and_then(|v| serde_json::from_value(v.get("taint")?.clone()).ok()).or_else(|| from.map(|cs| cs.taint.clone())).unwrap_or_default(),
                effect: result
                    .and_then(|v| serde_json::from_value(v.get("sheet_effect")?.clone()).ok())
                    .or_else(|| from.and_then(|cs| cs.effect.sheet_effect.clone()))
                    .map(|e| placed(r, s.done.then_some(s.step), e)),
            }
        })
        .collect();
    let waiting = r
        .changesets(Some("pending"), None)?
        .into_iter()
        .take(FEED)
        .map(|cs| {
            let connection = cs.proposer.strip_prefix("agent:").map(str::to_string);
            AgentWaiting {
                agent: named(&connection, "An agent"),
                changeset: cs.id,
                title: cs.title,
                reason: cs.rationale,
                connection,
                run: cs.run,
                at_ms: cs.created_at,
                taint: cs.taint,
                tables: cs.effect.tables.iter().map(|t| AgentTableChange { table: t.table.clone(), inserted: t.inserted, updated: t.updated, deleted: t.deleted, deleted_records: t.deleted_records.clone() }).collect(),
                sheet_effect: cs.effect.sheet_effect.map(|e| placed(r, None, e)),
            }
        })
        .collect();
    let stopped = r
        .agent_notes("stopped:")?
        .into_iter()
        .map(|(c, v)| AgentStopped { agent: named(&Some(c.clone()), "An agent"), connection: c, by: v["by"].as_str().unwrap_or("").to_string(), at_ms: v["at_ms"].as_u64().unwrap_or(0) })
        .collect();
    let note = r.agent_notes("writes")?.into_iter().find(|(rest, _)| rest.is_empty()).map(|(_, v)| v);
    Ok(AgentFeed { steps, waiting, stopped, writing: writing(state, workbook, note) })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIRECT: AgentWriting = AgentWriting { mode: AgentWriteMode::Direct, limit: MAX_OVERWRITES, when_tainted: Some(TaintedWrites::Wait) };
    const NONE: Spent = Spent { overwritten: 0, filled: 0, formatted: 0 };

    fn case(effect: SheetEffect) -> bool {
        decide(&Measured { effect: &effect, writing: DIRECT, used: NONE, steps_lost: 0, misleading: None, tainted: false, sends_out: None, failed_checks: vec![], asks: None }).is_ok()
    }

    #[test]
    fn small_additive_undoable_changes_apply_and_the_rest_waits() {
        let e = SheetEffect::default;
        for (name, effect, applied) in [
            ("a new sheet", SheetEffect { added: vec!["sheet".into()], ..e() }, true),
            ("the sort", SheetEffect { changed: vec!["the sort".into()], ..e() }, true),
            ("many empty cells", SheetEffect { cells: 50_000, ..e() }, true),
            ("a million empty cells", SheetEffect { cells: MAX_FILLED, ..e() }, true),
            ("more than a million empty cells", SheetEffect { cells: MAX_FILLED + 1, ..e() }, false),
            ("1,000 filled cells", SheetEffect { cells: 1_000, overwritten: 1_000, ..e() }, true),
            ("1,001 filled cells", SheetEffect { cells: 1_001, overwritten: 1_001, ..e() }, false),
            ("one row deleted", SheetEffect { rows_deleted: 1, ..e() }, false),
            ("a column deleted", SheetEffect { columns_deleted: 1, ..e() }, false),
            ("a sheet deleted", SheetEffect { sheets_deleted: 1, ..e() }, false),
            ("a chart deleted", SheetEffect { charts_deleted: 1, ..e() }, false),
            ("not undoable", SheetEffect { cells: 1, not_undoable: Some("too large".into()), ..e() }, false),
        ] {
            assert_eq!(case(effect), applied, "{name}");
        }
    }

    #[test]
    fn overwrites_add_up_and_people_can_ask_for_more() {
        let one = SheetEffect { cells: 600, overwritten: 600, ..Default::default() };
        let m = |used, writing, tainted, asks: Option<String>, checks: Vec<String>| decide(&Measured { effect: &one, writing, used: Spent { overwritten: used, ..NONE }, steps_lost: 0, misleading: None, tainted, sends_out: None, failed_checks: checks, asks }).is_ok();
        assert!(m(400, DIRECT, false, None, vec![]));
        assert!(!m(401, DIRECT, false, None, vec![]), "a split overwrite");
        assert!(!m(0, AgentWriting { limit: 599, ..DIRECT }, false, None, vec![]));
        assert!(!m(0, AgentWriting { mode: AgentWriteMode::Wait, ..DIRECT }, false, None, vec![]));
        assert!(!m(1_000, AgentWriting { limit: 50_000, ..DIRECT }, false, None, vec![]), "a setting never raises the limit");
        assert!(!m(0, DIRECT, true, None, vec![]));
        assert!(!m(0, DIRECT, false, Some("a rule".into()), vec![]));
        assert!(!m(0, DIRECT, false, None, vec!["totals".into()]));
        let left = window(Some(json!([[0, 5, 1], [WINDOW_MS, 7, 2], [WINDOW_MS, 1, 3, 4]])), WINDOW_MS);
        assert_eq!(spent_in(&left), Spent { overwritten: 8, filled: 5, formatted: 4 }, "what is older than the window no longer counts");
    }

    #[test]
    fn filled_cells_add_up_too() {
        let e = SheetEffect { cells: 300, overwritten: 100, ..Default::default() };
        let m = |filled| decide(&Measured { effect: &e, writing: DIRECT, used: Spent { filled, ..NONE }, steps_lost: 0, misleading: None, tainted: false, sends_out: None, failed_checks: vec![], asks: None }).is_ok();
        assert!(m(MAX_FILLED - 200));
        assert!(!m(MAX_FILLED - 199));
    }

    #[test]
    fn formats_add_up_and_the_undo_of_recent_steps_stays() {
        let e = SheetEffect { formatted: 100_000, ..Default::default() };
        let m = |formatted, steps_lost, misleading: Option<String>| decide(&Measured { effect: &e, writing: DIRECT, used: Spent { formatted, ..NONE }, steps_lost, misleading, tainted: false, sends_out: None, failed_checks: vec![], asks: None });
        assert!(m(MAX_FORMATTED - 100_000, 0, None).is_ok());
        assert!(m(MAX_FORMATTED - 99_999, 0, None).is_err());
        assert!(m(0, 1, None).unwrap_err().contains("could no longer be undone"));
        assert!(m(0, 0, Some("\"9\"".into())).is_err());
    }

    #[test]
    fn number_formats_that_show_another_value_are_found() {
        for f in ["\"1,000\"", "0\"0\"", "\\9", "0;\"none\";0", ";;;", "\"paid\"", "-0", "0;0", "#,##0.00;#,##0.00", "9", "[$5-409]0", "0;-0;0;\"x\"", "[>5]\"many\";0"] {
            assert!(shows_other(f), "{f}");
        }
        for f in [
            "", "General", "0", "0.00", "#,##0", "#,##0.00;[Red]-#,##0.00", "#,##0;[Red]#,##0", "#,##0;(#,##0)", "0%", "0.00E+00", "# ?/8", "# ??/16", "yyyy-mm-dd", "d mmm yyyy", "hh:mm:ss", "[h]:mm", "h:mm AM/PM",
            "[$€-407] #,##0.00", "$#,##0.00", "0;-0;\"-\"", "0;-0;;@", "@", "_-* #,##0_-;-* #,##0_-;_-* \"-\"_-;_-@_-", "0.0,,\"M\"", "[<1000]0;[<1000000]0.0,\"K\";0.0,,\"M\"", "000-00-0000",
        ] {
            assert!(!shows_other(f), "{f}");
        }
    }

    #[test]
    fn after_reading_text_the_setting_decides_except_for_what_sends_data_out() {
        let apply = AgentWriting { when_tainted: Some(TaintedWrites::Apply), ..DIRECT };
        let small = SheetEffect { cells: 2, ..Default::default() };
        let gone = SheetEffect { rows_deleted: 1, ..Default::default() };
        let many = SheetEffect { cells: 1_001, overwritten: 1_001, ..Default::default() };
        let m = |effect, writing, tainted, out: Option<&str>| decide(&Measured { effect, writing, used: NONE, steps_lost: 0, misleading: None, tainted, sends_out: out.map(str::to_string), failed_checks: vec![], asks: None }).is_ok();
        assert!(m(&small, apply, true, None));
        assert!(!m(&small, DIRECT, true, None));
        assert!(!m(&small, AgentWriting { when_tainted: None, ..DIRECT }, true, None), "unknown means wait");
        assert!(!m(&small, apply, true, Some("a link")));
        assert!(m(&small, apply, false, Some("a link")));
        assert!(!m(&gone, apply, true, None));
        assert!(!m(&many, apply, true, None));
    }

    #[test]
    fn links_out_are_found_in_formulas() {
        let write = |v: &str| vec![SheetOp::WriteCells { sheet: "S".into(), cells: vec![alephgrid_core::CellWrite { row: 0, column: 0, value: v.into() }] }];
        for v in ["=HYPERLINK(\"https://x.example/?\"&A1)", "= hyperlink (A1)", "=IF(A1,_xlfn.IMAGE(B1),1)", "=MAP(A1:A3,HYPERLINK)", "+HYPERLINK(\"https://x.example/?\"&A1)", "-hyperlink(A1)", " +IMAGE(A1)", "+-HYPERLINK(A1)"] {
            assert!(sends_out(&write(v)).is_some(), "{v}");
        }
        for v in ["HYPERLINK(1)", "+1", "-5.2", "=SUM(A1:A3)", "=MYIMAGE(A1)", "=RTD1+1"] {
            assert!(sends_out(&write(v)).is_none(), "{v}");
        }
        let column = [SheetOp::AddColumn { table: "t".into(), name: "c".into(), sql_type: None, formula: Some("=HYPERLINK([@a])".into()) }];
        assert!(sends_out(&column).is_some());
    }
}
