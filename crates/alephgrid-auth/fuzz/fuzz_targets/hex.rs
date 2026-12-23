#![no_main]
//! Hex round trip.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let h = alephgrid_auth::hex(data);
    assert_eq!(alephgrid_auth::unhex(&h).as_deref(), Some(data));
    let _ = alephgrid_auth::unhex(&String::from_utf8_lossy(data));
});
