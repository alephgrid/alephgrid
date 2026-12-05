//! The command layer (backlog E1, docs/AGENT_ACCOUNTABILITY.md §4.2): one registry that says,
//! for every operation, what it needs and how risky it is, and one place that decides whether
//! a principal may run it.
//!
//! * [`spec`] gives an operation's capabilities (today's `ws::required_caps`), its scheduling
//!   class (`ws::classify`) and its [`Risk`].
//! * [`authorize`] checks both: the role's capabilities in the space, and the risk against the
//!   kind of principal. Tokens (service tokens, agent connections) never run `Write` or
//!   `Destructive` operations, whatever role they hold; agents wrap changes in changesets
//!   (`Propose`), which people approve.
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
    /// Removes structure (tables, columns, sheets): cannot be proposed in the first version.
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
    matches!(op, Op::DropTable { .. } | Op::DropColumn { .. } | Op::SheetDelete { .. })
}

fn risk_of(op: &Op, caps: &[Cap]) -> Risk {
    if destructive(op) {
        Risk::Destructive
    } else if caps.iter().any(|c| matches!(c, Cap::Edit | Cap::Publish | Cap::CreateWorkbook | Cap::DeleteWorkbook | Cap::Purge | Cap::ManageMembers | Cap::ManageSpace | Cap::ChooseCompute | Cap::Decide)) {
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
    if let Some(cap) = s.caps.iter().find(|c| !ctx.space.allows(ctx.role, **c)) {
        return Err(crate::auth::forbidden(cap.describe()));
    }
    let legacy = ctx.legacy_writing_tokens && matches!(ctx.principal, Principal::Token { id, role, .. } if !id.starts_with("agent-") && *role >= SpaceRole::Editor);
    // The legacy flag keeps old editor tokens working exactly as before, for one release.
    if !legacy {
        authorize_risk(ctx.principal, s.risk, ctx.mode)?;
    }
    Ok(s)
}

/// The risk rule alone: tokens never commit a `Write` or `Destructive` operation. A preview
/// changes nothing, so it is allowed up to `Write` (a changeset records it for a person);
/// `Destructive` cannot be previewed by a token either.
pub fn authorize_risk(p: &Principal, risk: Risk, mode: Mode) -> anyhow::Result<()> {
    let token = matches!(p, Principal::Token { .. });
    let refused = match (token, risk, mode) {
        (false, _, _) => false,
        (true, Risk::Read | Risk::Propose, _) => false,
        (true, Risk::Write, Mode::Preview { .. }) => false,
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
    }
}
