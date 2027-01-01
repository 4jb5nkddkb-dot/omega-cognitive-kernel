//! Fuzz target for the canonical risk-tier label parser.
//!
//! Arbitrary bytes are interpreted as UTF-8 when possible and passed to
//! `omega_core::parse_risk_tier`; the parser must return Ok/Err and never
//! panic. This guards the single authoritative risk taxonomy against
//! malformed persisted labels and macro/import data.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = omega_core::parse_risk_tier(text);
    }
});
