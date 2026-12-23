//! A person's decision as the workbook owner receives it (backlog EA.9.1, EA.9.3;
//! docs/AUTH_ARCHITECTURE.md §10.3).
//!
//! Workbook owners never see a bearer token or a session. When a person approves a changeset,
//! the governance code checks who they are and what they may do, then builds a [`Grant`]: the
//! changeset, the effect digest the person reviewed (or signed with their passkey), and how
//! the person proved who they are. Only this module can build one, and the owner checks it
//! against the changeset it is about to apply: a changeset whose digest moved since the person
//! looked is refused instead of applied.

use anyhow::{bail, Result};
use serde::Serialize;

use crate::auth::Principal;
use crate::state::Shared;

/// How the deciding person proved who they are, as receipts record it (EA.9.3).
#[derive(Debug, Clone, Serialize)]
pub struct DecidedBy {
    /// `user:<id>` or `local`.
    pub actor: String,
    pub user: Option<String>,
    /// The session's display id (never its secret).
    pub session_id: Option<String>,
    /// `password`, `sso`, `local`.
    pub amr: Option<String>,
    /// When the person last proved who they are (ms).
    pub auth_time: Option<u64>,
    /// `passkey` when the decision is signed by the person's passkey; `session` otherwise.
    pub presence: &'static str,
}

/// A decision on one changeset. No public constructor: see [`Grant::decision`].
#[derive(Debug, Clone)]
pub struct Grant {
    changeset: String,
    digest: String,
    decided_by: DecidedBy,
}

impl Grant {
    /// Build the grant for a person's decision. Called only after `require_workbook` with
    /// `Cap::Decide` (and recent authentication or a passkey) succeeded.
    pub(in crate::governance) fn decision(state: &Shared, p: &Principal, changeset: &str, digest: &str, passkey: bool) -> Result<Grant> {
        if !p.is_person() {
            bail!(crate::auth::forbidden("decide on changesets: only a signed-in person can"));
        }
        let decided_by = match p {
            Principal::User { user, session, .. } => {
                let s = state.auth.store.session(session)?;
                DecidedBy {
                    actor: p.actor(),
                    user: Some(user.id.clone()),
                    session_id: s.as_ref().map(|s| s.id.clone()),
                    amr: s.as_ref().map(|s| s.amr.clone()),
                    auth_time: s.as_ref().map(|s| s.auth_time),
                    presence: if passkey { "passkey" } else { "session" },
                }
            }
            _ => DecidedBy { actor: p.actor(), user: None, session_id: None, amr: Some("local".into()), auth_time: None, presence: if passkey { "passkey" } else { "session" } },
        };
        Ok(Grant { changeset: changeset.to_string(), digest: digest.to_string(), decided_by })
    }

    /// The owner's check before it applies: this grant is for exactly this changeset and the
    /// effect the person reviewed.
    pub fn check(&self, changeset: &str, digest: &str) -> Result<()> {
        if self.changeset != changeset {
            bail!(crate::auth::forbidden("this decision is for another changeset"));
        }
        if !crate::auth::same(&self.digest, digest) {
            bail!(crate::auth::conflict("this changeset changed after it was reviewed; look at it again before deciding"));
        }
        Ok(())
    }

    pub fn actor(&self) -> &str {
        &self.decided_by.actor
    }

    pub fn digest(&self) -> &str {
        &self.digest
    }

    pub fn decided_by(&self) -> &DecidedBy {
        &self.decided_by
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant() -> Grant {
        Grant { changeset: "cs_1".into(), digest: "abc".into(), decided_by: DecidedBy { actor: "user:u".into(), user: Some("u".into()), session_id: None, amr: None, auth_time: None, presence: "session" } }
    }

    #[test]
    fn a_grant_covers_one_changeset_and_one_digest() {
        let g = grant();
        assert!(g.check("cs_1", "abc").is_ok());
        assert!(g.check("cs_2", "abc").is_err());
        assert!(g.check("cs_1", "abd").is_err());
    }
}
