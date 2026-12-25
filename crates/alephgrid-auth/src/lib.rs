//! Pure building blocks for Alephgrid's identity layer (docs/AUTH_ARCHITECTURE.md §10.3, §11).
//!
//! * [`keys`]: the master key, where it comes from, and the purpose keys derived from it.
//! * [`hash`]: how every stored secret is hashed (a keyed hash under the pepper) and
//!   constant-time comparison.
//! * [`pq`]: ML-DSA-65 signatures beside Ed25519 (post-quantum readiness).
//! * [`slh`]: SLH-DSA (hash-based) signatures for the long-lived root key.
//! * [`merkle`]: RFC 9162 Merkle trees (the receipt log, content-addressed files).
//! * [`note`]: C2SP signed notes, checkpoints and witness cosignatures.
//! * [`private`]: files and directories only the current user can open.
//! * [`cbor`] and [`cose`]: COSE_Sign1 statements and receipts (RFC 9052, RFC 9943).
//!
//! The crate has no HTTP and no database, so it can be tested, fuzzed and audited alone.

pub mod cbor;
pub mod cose;
pub mod hash;
pub mod keys;
pub mod merkle;
pub mod note;
pub mod pq;
pub mod private;
pub mod slh;
pub mod ticket;
pub mod webauthn;

pub use hash::{ct_eq, Pepper};
pub use keys::{derive, KeyProvider, KeySource};

/// Lower-case hex of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(DIGITS[(b >> 4) as usize] as char);
        s.push(DIGITS[(b & 15) as usize] as char);
    }
    s
}

/// Bytes of a hex string (either case), or `None` if it is not hex.
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    s.as_bytes().chunks(2).map(|p| Some(digit(p[0])? << 4 | digit(p[1])?)).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn hex_round_trips() {
        let b = [0u8, 1, 0x7f, 0x80, 0xff];
        assert_eq!(super::hex(&b), "00017f80ff");
        assert_eq!(super::unhex("00017F80ff").unwrap(), b);
        assert!(super::unhex("abc").is_none());
        assert!(super::unhex("zz").is_none());
    }
}
