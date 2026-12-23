#![no_main]
//! Any string handed to the ticket parser: no panic, and nothing verifies without the key.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else { return };
    let key = ed25519_dalek::SigningKey::from_bytes(&[1u8; 32]).verifying_key();
    let _ = alephgrid_auth::ticket::footer(s);
    assert!(alephgrid_auth::ticket::verify(&key, s, b"aud").is_err(), "a forged ticket verified");
});
