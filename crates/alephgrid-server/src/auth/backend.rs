//! The seam between request handling and identity (docs/AUTH_ARCHITECTURE.md §8.1; backlog
//! EA.1.8, E11.1.3). HTTP, WebSocket and MCP code asks these questions; [`super::Auth`] (the
//! embedded backend over the local control database) answers them today. A cluster's shared
//! store, or a remote auth service, implements the same trait later without touching call
//! sites.

use anyhow::Result;
use axum::http::HeaderMap;

use super::{Principal, Space, SpaceRole};

/// Whether a person may act now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PersonState {
    Active,
    Disabled,
    Unknown,
}

pub trait AuthBackend: Send + Sync {
    /// Who is asking (session cookie, local session, service token).
    fn authenticate(&self, headers: &HeaderMap) -> Result<Principal>;
    /// The principal as it is now (refreshed user, unexpired session), or why not.
    fn still_valid(&self, p: &Principal) -> Result<Principal>;
    /// Whether a person exists and is enabled.
    fn person_state(&self, user: &str) -> Result<PersonState>;
    /// A principal's role in a space, if any.
    fn space_role(&self, p: &Principal, space: &Space) -> Result<Option<SpaceRole>>;
    /// The access epoch: it moves on every revocation, suspension, role change and disable.
    fn epoch(&self) -> u64;
}

/// The embedded backend.
impl AuthBackend for super::Auth {
    fn authenticate(&self, headers: &HeaderMap) -> Result<Principal> {
        super::Auth::authenticate(self, headers)
    }

    fn still_valid(&self, p: &Principal) -> Result<Principal> {
        super::Auth::still_valid(self, p)
    }

    fn person_state(&self, user: &str) -> Result<PersonState> {
        Ok(match self.store.user(user)? {
            Some(u) if u.disabled => PersonState::Disabled,
            Some(_) => PersonState::Active,
            None => PersonState::Unknown,
        })
    }

    fn space_role(&self, p: &Principal, space: &Space) -> Result<Option<SpaceRole>> {
        super::Auth::space_role(self, p, space)
    }

    fn epoch(&self) -> u64 {
        self.generation()
    }
}
