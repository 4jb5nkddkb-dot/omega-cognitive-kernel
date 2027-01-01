//! Fuzz target for the fleet signed-envelope parser and verifier.
//!
//! Any byte string that parses as a `SignedNodeEnvelope` is run through
//! fail-closed verification against a fixed MutualHmac policy, a registry
//! containing the expected sender, and a fixed key lookup. The target
//! succeeds when parsing/verification returns normally (Ok or Err); it
//! fails only on a panic, which is exactly the crash class cargo-fuzz
//! reports.
#![no_main]

use libfuzzer_sys::fuzz_target;
use omega_agent::fleet::{
    verify_signed_node_envelope, FleetNodeIdentity, FleetNodeRegistry, FleetNodeRole,
    FleetNodeTrustPolicy, FleetTransportSecurityMode, SignedNodeEnvelope,
};

const KEY: &[u8] = b"fuzz-signing-key-0123456789abcdef";
const NOW: u64 = 1_700_000_000;

fuzz_target!(|data: &[u8]| {
    if let Ok(envelope) = serde_json::from_slice::<SignedNodeEnvelope>(data) {
        let policy = FleetNodeTrustPolicy::new(
            "cluster-a",
            "control-1",
            FleetTransportSecurityMode::MutualHmac,
        )
        .expect("static fuzz policy must be valid");
        let mut registry = FleetNodeRegistry::new();
        let _ = registry.register(FleetNodeIdentity {
            node_id: "worker-1".into(),
            cluster_id: "cluster-a".into(),
            key_id: "key-1".into(),
            cert_fingerprint_sha256: None,
            roles: vec![FleetNodeRole::Worker],
            endpoint: None,
            revoked: false,
        });
        let _ = verify_signed_node_envelope(
            &envelope,
            &policy,
            &registry,
            FleetNodeRole::Worker,
            None,
            NOW,
            None,
            |_, _| Some(KEY.to_vec()),
        );
    }
});
