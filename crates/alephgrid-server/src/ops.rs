//! The command layer (backlog E1, docs/AGENT_ACCOUNTABILITY.md §4.2): one registry that says,
//! for every operation, what it needs and how risky it is, and one place that decides whether
//! a principal may run it.
//!
//! * [`spec`] gives an operation's capabilities (today's `ws::required_caps`), its scheduling
//!   class (`ws::classify`) and its [`Risk`].
//! * [`authorize`] checks both: the role's capabilities in the space, and the risk against the
//!   kind of principal. Tokens never commit `Write` or `Destructive` operations, whatever role
//!   they hold, with one exception: an agent connection's `Write` in [`Mode::Direct`], which
//!   only the policy in `governance/direct.rs` can grant. Everything else an agent asks for is
//!   a changeset (`Propose`), which people approve.
//!
//! Risk drives approval, budgets and audit. It is derived from the capabilities, so a new
//! operation cannot be added without a decision: `ws::required_caps` lists every variant.

use crate::auth::{Cap, Principal, Space, SpaceRole};
use crate::sched::Class;
use crate::ws::Op;

/// How much an operation can change, from least to most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    /// Reads workbook data, schema or history.
    Read,
    /// Records a proposed change for a person to decide on; changes nothing yet.
    Propose,
    /// Changes workbook contents; undoable through history.
    Write,
    /// Removes structure (tables, columns, sheets): an agent's always waits for a person.
    Destructive,
}

/// Whether an operation commits or only shows what it would do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Run and commit.
    Commit,
    /// Run the real change inside a transaction, capture its effect, roll back
    /// (docs/AGENT_ACCOUNTABILITY.md §4.3). `sample` bounds the rows kept for review.
    Preview { sample: usize },
    /// Commit an agent's change that the policy measured and let through. Only
    /// `governance/direct.rs` can make the pass.
    Direct(crate::governance::direct::DirectPass),
}

/// What an operation needs and how it runs.
#[derive(Debug, Clone, Copy)]
pub struct OpSpec {
    pub caps: &'static [Cap],
    pub risk: Risk,
    /// `(is_write, class)`; `None` is answered at once.
    pub schedule: Option<(bool, Class)>,
}

/// The registry entry for `op`.
pub fn spec(op: &Op) -> OpSpec {
    let caps = crate::ws::required_caps(op);
    OpSpec { caps, risk: risk_of(op, caps), schedule: crate::ws::classify(op) }
}

/// Destructive operations: they drop structure. Everything else is graded by its capabilities.
fn destructive(op: &Op) -> bool {
    matches!(op, Op::DropTable { .. } | Op::TableToRange { .. } | Op::DropColumn { .. } | Op::SheetDelete { .. } | Op::UnprotectSheet { .. } | Op::SetWorkbookStructure { .. })
}

/// Operations of the built-in assistant: they spend a person's own key and act for them, so
/// only that person, at a window they signed in to, may ask for them.
fn person_only(op: &Op) -> bool {
    matches!(op, Op::AssistantState | Op::AssistantSend { .. } | Op::AssistantStop | Op::AssistantClear | Op::AssistantSet { .. } | Op::AssistantSql { .. })
}

fn risk_of(op: &Op, caps: &[Cap]) -> Risk {
    if destructive(op) {
        Risk::Destructive
    } else if caps.iter().any(|c| matches!(c, Cap::Comment | Cap::Edit | Cap::Publish | Cap::CreateWorkbook | Cap::DeleteWorkbook | Cap::Purge | Cap::ManageMembers | Cap::ManageSpace | Cap::ChooseCompute | Cap::Decide)) {
        Risk::Write
    } else {
        Risk::Read
    }
}

/// Who runs an operation, in which role, how.
pub struct OpCtx<'a> {
    pub principal: &'a Principal,
    pub role: SpaceRole,
    pub space: &'a Space,
    pub mode: Mode,
    /// `--legacy-writing-tokens`: service tokens made as `editor` still commit writes (never
    /// agent connections), for one release.
    pub legacy_writing_tokens: bool,
}

/// Whether `ctx` may run `op`: every capability it needs in the space, and a risk its kind of
/// principal may take. A refusal names what is missing.
pub fn authorize(ctx: &OpCtx, op: &Op) -> anyhow::Result<OpSpec> {
    let s = spec(op);
    if person_only(op) {
        crate::governance::assistant::person(ctx.principal)?;
    }
    crate::auth::sharelinks::refuse_op(ctx.principal, op, s.caps)?;
    if let Some(cap) = s.caps.iter().find(|c| !ctx.space.allows(ctx.role, **c)) {
        // Not a matter of roles: this window was opened without the local session.
        if matches!(ctx.principal, Principal::LocalReader) {
            return Err(crate::auth::refused("this window can only read; to make changes, run `alephgrid open` and use the window it opens"));
        }
        return Err(crate::auth::forbidden(cap.describe()));
    }
    let legacy = ctx.legacy_writing_tokens && matches!(ctx.principal, Principal::Token { id, role, .. } if !id.starts_with("agent-") && *role >= SpaceRole::Editor);
    // The legacy flag keeps old editor tokens working exactly as before, for one release.
    if !legacy {
        authorize_risk(ctx.principal, s.risk, ctx.mode)?;
    }
    Ok(s)
}

/// The risk rule alone. Service tokens never commit a `Write` or `Destructive` operation. An
/// agent connection commits a `Write` only with the policy's pass ([`Mode::Direct`]), and never
/// a `Destructive` one. A preview changes nothing (a changeset records it for a person), so a
/// token may preview a `Write`, and an agent also a deletion.
pub fn authorize_risk(p: &Principal, risk: Risk, mode: Mode) -> anyhow::Result<()> {
    let token = matches!(p, Principal::Token { .. });
    let agent = matches!(p, Principal::Token { id, .. } if id.starts_with("agent-"));
    let refused = match (token, risk, mode) {
        (false, _, _) => false,
        (true, Risk::Read | Risk::Propose, _) => false,
        (true, Risk::Write, Mode::Preview { .. }) => false,
        (true, Risk::Write, Mode::Direct(_)) | (true, Risk::Destructive, Mode::Preview { .. }) if agent => false,
        (true, Risk::Write | Risk::Destructive, _) => true,
    };
    if refused {
        return Err(crate::auth::forbidden(match risk {
            Risk::Destructive => "drop tables, columns or sheets with a token",
            _ => "change data with a token: propose the change for a person to approve",
        }));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_never_commit_writes() {
        let token = Principal::Token { id: "t".into(), name: "t".into(), space: "s".into(), role: SpaceRole::Editor, expires_at: u64::MAX };
        assert!(authorize_risk(&token, Risk::Read, Mode::Commit).is_ok());
        assert!(authorize_risk(&token, Risk::Propose, Mode::Commit).is_ok());
        assert!(authorize_risk(&token, Risk::Write, Mode::Commit).is_err());
        assert!(authorize_risk(&token, Risk::Write, Mode::Preview { sample: 50 }).is_ok());
        assert!(authorize_risk(&token, Risk::Destructive, Mode::Preview { sample: 50 }).is_err());
        assert!(authorize_risk(&Principal::Local, Risk::Destructive, Mode::Commit).is_ok());
        let pass = Mode::Direct(crate::governance::direct::pass_for_tests());
        assert!(authorize_risk(&token, Risk::Write, pass).is_err(), "a service token only reads");
        let agent = Principal::Token { id: "agent-a".into(), name: "a".into(), space: "s".into(), role: SpaceRole::Viewer, expires_at: u64::MAX };
        assert!(authorize_risk(&agent, Risk::Write, Mode::Commit).is_err());
        assert!(authorize_risk(&agent, Risk::Write, pass).is_ok());
        assert!(authorize_risk(&agent, Risk::Destructive, pass).is_err());
        assert!(authorize_risk(&agent, Risk::Destructive, Mode::Preview { sample: 50 }).is_ok());
    }

    #[test]
    fn only_a_person_talks_to_the_assistant() {
        let space = Space { id: "s".into(), org_id: "o".into(), name: "s".into(), created_at: 0, publish_role: SpaceRole::Editor, python: true, decide_role: SpaceRole::Owner, allow_self_approval: false, public_receipt_names: false };
        let token = |id: &str| Principal::Token { id: id.into(), name: "t".into(), space: "s".into(), role: SpaceRole::Owner, expires_at: u64::MAX };
        for op in [Op::AssistantState, Op::AssistantSend { text: "x".into(), look: Default::default() }, Op::AssistantStop, Op::AssistantClear, Op::AssistantSet { on: true }, Op::AssistantSql { question: "x".into() }] {
            let may = |p: &Principal, role| authorize(&OpCtx { principal: p, role, space: &space, mode: Mode::Commit, legacy_writing_tokens: true }, &op).is_ok();
            assert!(may(&Principal::Local, SpaceRole::Owner));
            assert!(!may(&Principal::LocalReader, SpaceRole::Viewer), "{op:?}");
            assert!(!may(&token("t"), SpaceRole::Owner) && !may(&token("agent-a"), SpaceRole::Owner), "{op:?}");
            // A viewer asks; only an owner turns it on or off.
            assert_eq!(may(&Principal::Local, SpaceRole::Viewer), !matches!(op, Op::AssistantSet { .. }), "{op:?}");
        }
    }
}
