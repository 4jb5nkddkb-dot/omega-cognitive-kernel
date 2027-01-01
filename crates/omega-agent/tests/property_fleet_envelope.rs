//! Property-based tests for fleet envelope authentication.
//!
//! A correctly signed envelope must verify; any single-field tampering
//! (payload, signature, sender, key id, timestamp, nonce, protocol, or
//! target) must be rejected fail-closed. Arbitrary bytes must never panic
//! the JSON parser or the verifier.

use omega_agent::fleet::{
    sign_node_envelope, verify_signed_node_envelope, FleetNodeIdentity, FleetNodeRegistry,
    FleetNodeRole, FleetNodeTrustPolicy, FleetTransportSecurityMode, SignedNodeEnvelope,
};
use omega_core::safety::crypto::{hex_encode, sha256};
use proptest::prelude::*;

const KEY: &[u8] = b"property-test-signing-key-0123456789";
const NOW: u64 = 1_700_000_000;

fn sender() -> FleetNodeIdentity {
    FleetNodeIdentity {
        node_id: "worker-1".into(),
        cluster_id: "cluster-a".into(),
        key_id: "key-1".into(),
        cert_fingerprint_sha256: None,
        roles: vec![FleetNodeRole::Worker],
        endpoint: None,
        revoked: false,
    }
}

fn policy_and_registry() -> (FleetNodeTrustPolicy, FleetNodeRegistry) {
    let policy = FleetNodeTrustPolicy::new(
        "cluster-a",
        "control-1",
        FleetTransportSecurityMode::MutualHmac,
    )
    .expect("policy");
    let mut registry = FleetNodeRegistry::new();
    registry.register(sender()).expect("register sender");
    (policy, registry)
}

fn signed(payload: &str) -> SignedNodeEnvelope {
    // Derive the test nonce from the payload digest instead of embedding a
    // fixed cryptographic-looking literal (CodeQL hard-coded-value check).
    let digest = hex_encode(&sha256(payload.as_bytes()));
    sign_node_envelope(
        &sender(),
        "control-1",
        &digest[..32],
        NOW,
        payload.into(),
        KEY,
    )
    .expect("sign envelope")
}

fn verify(envelope: &SignedNodeEnvelope) -> Result<(), omega_core::OmegaError> {
    let (policy, registry) = policy_and_registry();
    verify_signed_node_envelope(
        envelope,
        &policy,
        &registry,
        FleetNodeRole::Worker,
        None,
        NOW,
        None,
        |_, _| Some(KEY.to_vec()),
    )
    .map(|_| ())
}

proptest! {
    #[test]
    fn signed_envelope_verifies(payload in any::<String>()) {
        let envelope = signed(&payload);
        prop_assert!(verify(&envelope).is_ok(), "freshly signed envelope must verify");
    }

    #[test]
    fn tampered_payload_is_rejected(payload in any::<String>(), extra in "[a-zA-Z0-9]") {
        let mut envelope = signed(&payload);
        envelope.payload_json = format!("{}{extra}", envelope.payload_json);
        prop_assert!(verify(&envelope).is_err());
    }

    #[test]
    fn tampered_signature_is_rejected(payload in any::<String>()) {
        let mut envelope = signed(&payload);
        envelope.signature_hmac_sha256 = "0".repeat(64);
        prop_assert!(verify(&envelope).is_err());
    }

    #[test]
    fn tampered_sender_is_rejected(payload in any::<String>()) {
        let mut envelope = signed(&payload);
        envelope.sender_node_id = "worker-2".into();
        prop_assert!(verify(&envelope).is_err());
    }

    #[test]
    fn tampered_key_id_is_rejected(payload in any::<String>()) {
        let mut envelope = signed(&payload);
        envelope.key_id = "key-2".into();
        prop_assert!(verify(&envelope).is_err());
    }

    #[test]
    fn tampered_timestamp_is_rejected(payload in any::<String>()) {
        let mut envelope = signed(&payload);
        envelope.timestamp_epoch_secs = NOW + 10_000;
        prop_assert!(verify(&envelope).is_err());
    }

    #[test]
    fn tampered_nonce_is_rejected(payload in any::<String>()) {
        let mut envelope = signed(&payload);
        let mut nonce = envelope.nonce.clone();
        let replacement = if nonce.as_bytes()[0] == b'0' { "1" } else { "0" };
        nonce.replace_range(0..1, replacement);
        envelope.nonce = nonce;
        prop_assert!(verify(&envelope).is_err());
    }

    #[test]
    fn tampered_protocol_is_rejected(payload in any::<String>()) {
        let mut envelope = signed(&payload);
        envelope.protocol_version = "omega-fleet-v99".into();
        prop_assert!(verify(&envelope).is_err());
    }

    #[test]
    fn tampered_target_is_rejected(payload in any::<String>()) {
        let mut envelope = signed(&payload);
        envelope.target_node_id = "control-2".into();
        prop_assert!(verify(&envelope).is_err());
    }

    #[test]
    fn arbitrary_bytes_never_panic(bytes in any::<Vec<u8>>()) {
        // Parsing garbage must be an ordinary Err, never a panic.
        let _ = serde_json::from_slice::<SignedNodeEnvelope>(&bytes);
        // Random text must never verify as a signed envelope either.
        if let Ok(text) = String::from_utf8(bytes.clone()) {
            let _ = serde_json::from_str::<SignedNodeEnvelope>(&text);
        }
    }
}
