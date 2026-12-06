//! TLS for outbound connections: one crypto provider for every client the server opens
//! (Postgres sources, warehouses, sign-in providers, webhooks, cluster peers, backups off the
//! host).
//!
//! The provider is aws-lc-rs. Its key exchange offers the hybrid post-quantum group
//! X25519MLKEM768 (RFC 10024) first, then X25519 and the NIST curves, so a peer that knows the
//! hybrid group gets a session a future quantum computer cannot read from a recording, and a
//! peer that does not falls back to X25519 in the same handshake. Certificates are checked as
//! before; only the key exchange changes.
//!
//! [`install`] makes it the process default, so clients that build their own configuration
//! (the HTTP client, cluster WebSockets) use it too. It runs at start and again from
//! [`provider`], so tests that never call `main` get the same provider.

use std::sync::Arc;

use rustls::crypto::CryptoProvider;

/// Make aws-lc-rs the process's TLS provider (idempotent).
pub fn install() {
    if CryptoProvider::get_default().is_none() {
        // Another thread may have installed one in between: either way one is set.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    }
}

/// The provider outbound clients use.
pub fn provider() -> Arc<CryptoProvider> {
    install();
    CryptoProvider::get_default().cloned().unwrap_or_else(|| Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
}

/// The key exchange groups offered, in order of preference (for diagnostics).
pub fn key_exchange_groups() -> Vec<String> {
    provider().kx_groups.iter().map(|g| format!("{:?}", g.name())).collect()
}

/// Whether the hybrid post-quantum group is offered first.
pub fn post_quantum_first() -> bool {
    provider().kx_groups.first().is_some_and(|g| g.name() == rustls::NamedGroup::X25519MLKEM768)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_hybrid_post_quantum_group_is_offered_first() {
        assert!(super::post_quantum_first(), "groups: {:?}", super::key_exchange_groups());
        assert!(super::key_exchange_groups().iter().any(|g| g.contains("X25519")));
    }
}
