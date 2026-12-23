//! Realms (docs/AUTH_ARCHITECTURE.md §6). A realm is a separate identity domain: its own
//! organizations, users, sessions, invitations and agent connections, and later its own
//! identity providers, issuer and keys. A server has one usable realm, `default`; the data
//! model already carries `realm_id` on every identity row and the store filters on it, so a
//! second realm (EA.8) needs no migration of existing rows.

/// The realm every server has.
pub const DEFAULT: &str = super::store::DEFAULT_REALM;

/// A realm's id.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RealmId(pub String);

impl Default for RealmId {
    fn default() -> Self {
        RealmId(DEFAULT.to_string())
    }
}

impl RealmId {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The OAuth issuer of this realm under `public_url`: the root for `default` (clients of
    /// the 2025-03-26 MCP revision look for metadata only at the origin root), otherwise
    /// `<public_url>/realms/<id>`.
    pub fn issuer(&self, public_url: &str) -> String {
        let base = public_url.trim_end_matches('/');
        if self.0 == DEFAULT {
            base.to_string()
        } else {
            format!("{base}/realms/{}", self.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_realm_issues_at_the_root() {
        assert_eq!(RealmId::default().issuer("https://grid.example.com/"), "https://grid.example.com");
        assert_eq!(RealmId("acme".into()).issuer("https://grid.example.com"), "https://grid.example.com/realms/acme");
    }
}
