//! Property-based tests for the portable crypto primitives.
//!
//! Invariants checked here are the ones the fleet envelope and token book
//! rely on: SHA-256/HMAC determinism and input sensitivity, PBKDF2
//! iteration monotonicity (more iterations never reuse the 1-iteration
//! output and `0` is clamped to `1`), constant-time equality reflexivity,
//! and hex encode/decode round-trips.

use omega_core::safety::crypto::{ct_eq, hex_encode, hmac_sha256, pbkdf2_hmac_sha256, sha256};
use proptest::prelude::*;

proptest! {
    #[test]
    fn sha256_is_deterministic_and_sensitive(data in any::<Vec<u8>>()) {
        prop_assert_eq!(sha256(&data), sha256(&data));
        let mut mutated = data.clone();
        mutated.push(0xff);
        prop_assert_ne!(sha256(&data), sha256(&mutated));
    }

    #[test]
    fn hmac_is_deterministic_and_key_sensitive(
        key in any::<Vec<u8>>(),
        data in any::<Vec<u8>>(),
    ) {
        prop_assert_eq!(hmac_sha256(&key, &data), hmac_sha256(&key, &data));
        let mut other_key = key.clone();
        other_key.push(0x01);
        prop_assert_ne!(hmac_sha256(&key, &data), hmac_sha256(&other_key, &data));
    }

    #[test]
    fn pbkdf2_zero_iterations_clamps_to_one(password in any::<Vec<u8>>(), salt in any::<Vec<u8>>()) {
        prop_assert_eq!(
            pbkdf2_hmac_sha256(&password, &salt, 0),
            pbkdf2_hmac_sha256(&password, &salt, 1)
        );
    }

    #[test]
    fn pbkdf2_more_iterations_change_output(
        password in any::<Vec<u8>>(),
        salt in any::<Vec<u8>>(),
        extra in 1u32..16,
    ) {
        prop_assert_ne!(
            pbkdf2_hmac_sha256(&password, &salt, 1),
            pbkdf2_hmac_sha256(&password, &salt, 1 + extra)
        );
    }

    #[test]
    fn ct_eq_is_reflexive_and_length_sensitive(data in any::<Vec<u8>>()) {
        prop_assert!(ct_eq(&data, &data));
        let mut longer = data.clone();
        longer.push(0);
        prop_assert!(!ct_eq(&data, &longer));
    }

    #[test]
    fn hex_round_trip(data in any::<Vec<u8>>()) {
        let encoded = hex_encode(&data);
        prop_assert_eq!(encoded.len(), data.len() * 2);
        let decoded: Vec<u8> = (0..encoded.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&encoded[i..i + 2], 16).expect("valid hex"))
            .collect();
        prop_assert_eq!(decoded, data);
    }
}
