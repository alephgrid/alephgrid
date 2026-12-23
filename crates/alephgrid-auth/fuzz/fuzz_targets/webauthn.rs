#![no_main]
//! WebAuthn registration and assertion inputs from a hostile client: no panic.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let s = String::from_utf8_lossy(data);
    let _ = alephgrid_auth::webauthn::unb64(&s);
    let _ = alephgrid_auth::webauthn::b64(data);
});
