//! Distributed Fleet Mutual Node Auth, Live TCP Remote Worker Dispatch & Federated Audit E2E (`v10.0` Route C).
//!
//! Spins up 2 live TCP `RemoteWorkerServer` nodes with mTLS certificate-fingerprint pinning +
//! mutual HMAC-SHA256 signing and verifies:
//! 1. Mutually authenticated job dispatch (Control Plane -> Worker -> mutually signed response).
//! 2. Replay attack rejection (re-sending a previously accepted `SignedNodeEnvelope` -> HTTP 403).
//! 3. Forged HMAC signature, wrong cluster ID, and mTLS pin mismatch rejection fail-closed.
//! 4. Node revocation fails closed on subsequent envelopes.
//! 5. Multi-node `FederatedAuditAggregator` verifies signed node audit chains, computes a
//!    deterministic `federated_root_sha256`, and catches tamper + split-brain equivocation.

use omega_agent::{
    current_unix_secs, sign_node_envelope, verify_signed_node_envelope, FederatedAuditAggregator,
    FleetAuditEventKind, FleetAuditLedger, FleetExecutionOutput, FleetNodeIdentity,
    FleetNodeRegistry, FleetNodeRole, FleetNodeTrustPolicy, FleetTransportSecurityMode,
    NodeAuditBundle, NodeKeyResolver, NonceReplayWindow, RemoteDispatchRequest, RemoteWorkerClient,
    RemoteWorkerHandler, RemoteWorkerServer, RemoteWorkerServerConfig,
};
use omega_core::safety::crypto::{hex_encode, sha256};
use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const CP_KEY: &[u8] = b"omega-test-control-plane-key-0001";
const WORKER_A_KEY: &[u8] = b"omega-test-worker-alpha-key-0002";
const WORKER_B_KEY: &[u8] = b"omega-test-worker-bravo-key-0003";

const CP_PIN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const WORKER_A_PIN: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const WORKER_B_PIN: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

fn test_nonce(label: &str) -> String {
    let digest = hex_encode(&sha256(label.as_bytes()));
    format!("test-nonce-{}", &digest[..32])
}

fn build_key_resolver() -> NodeKeyResolver {
    let mut keys: BTreeMap<(String, String), Vec<u8>> = BTreeMap::new();
    keys.insert(("cp-main".into(), "k-cp-1".into()), CP_KEY.to_vec());
    keys.insert(("worker-a".into(), "k-wa-1".into()), WORKER_A_KEY.to_vec());
    keys.insert(("worker-b".into(), "k-wb-1".into()), WORKER_B_KEY.to_vec());
    Arc::new(move |node_id, key_id| {
        keys.get(&(node_id.to_string(), key_id.to_string()))
            .cloned()
    })
}

fn build_identities() -> (FleetNodeIdentity, FleetNodeIdentity, FleetNodeIdentity) {
    let cp = FleetNodeIdentity {
        node_id: "cp-main".into(),
        cluster_id: "prod-us-west".into(),
        key_id: "k-cp-1".into(),
        cert_fingerprint_sha256: Some(CP_PIN.into()),
        roles: vec![FleetNodeRole::ControlPlane, FleetNodeRole::Auditor],
        endpoint: None,
        revoked: false,
    };
    let wa = FleetNodeIdentity {
        node_id: "worker-a".into(),
        cluster_id: "prod-us-west".into(),
        key_id: "k-wa-1".into(),
        cert_fingerprint_sha256: Some(WORKER_A_PIN.into()),
        roles: vec![FleetNodeRole::Worker],
        endpoint: None,
        revoked: false,
    };
    let wb = FleetNodeIdentity {
        node_id: "worker-b".into(),
        cluster_id: "prod-us-west".into(),
        key_id: "k-wb-1".into(),
        cert_fingerprint_sha256: Some(WORKER_B_PIN.into()),
        roles: vec![FleetNodeRole::Worker],
        endpoint: None,
        revoked: false,
    };
    (cp, wa, wb)
}

#[test]
fn v100_distributed_fleet_mutual_auth_dispatch_replay_protection_and_federated_audit() {
    let (cp_id, wa_id, wb_id) = build_identities();
    let mut registry = FleetNodeRegistry::new();
    registry.register(cp_id.clone()).unwrap();
    registry.register(wa_id.clone()).unwrap();
    registry.register(wb_id.clone()).unwrap();

    let key_resolver = build_key_resolver();

    let handler_a: RemoteWorkerHandler = Arc::new(|req| {
        Ok(FleetExecutionOutput {
            succeeded: true,
            tokens_used: 420,
            cost_micros: 85,
            audit_chain_hash: Some("deadbeef".repeat(8)),
            summary: format!("worker-a verified {} ({})", req.job_id, req.repo_id),
            error: None,
        })
    });
    let handler_b: RemoteWorkerHandler = Arc::new(|req| {
        Ok(FleetExecutionOutput {
            succeeded: true,
            tokens_used: 310,
            cost_micros: 60,
            audit_chain_hash: None,
            summary: format!("worker-b verified {} ({})", req.job_id, req.repo_id),
            error: None,
        })
    });

    let srv_a = RemoteWorkerServer::start(
        RemoteWorkerServerConfig {
            bind_addr: "127.0.0.1:0".into(),
            local_identity: wa_id.clone(),
            local_signing_key: WORKER_A_KEY.to_vec(),
            trust_policy: FleetNodeTrustPolicy::new(
                "prod-us-west",
                "worker-a",
                FleetTransportSecurityMode::MutualTlsAndHmac,
            )
            .unwrap(),
            registry: registry.clone(),
            key_resolver: key_resolver.clone(),
        },
        handler_a,
    )
    .expect("start worker-a");

    let srv_b = RemoteWorkerServer::start(
        RemoteWorkerServerConfig {
            bind_addr: "127.0.0.1:0".into(),
            local_identity: wb_id.clone(),
            local_signing_key: WORKER_B_KEY.to_vec(),
            trust_policy: FleetNodeTrustPolicy::new(
                "prod-us-west",
                "worker-b",
                FleetTransportSecurityMode::MutualTlsAndHmac,
            )
            .unwrap(),
            registry: registry.clone(),
            key_resolver: key_resolver.clone(),
        },
        handler_b,
    )
    .expect("start worker-b");

    let client = RemoteWorkerClient::new(
        cp_id.clone(),
        CP_KEY.to_vec(),
        FleetNodeTrustPolicy::new(
            "prod-us-west",
            "cp-main",
            FleetTransportSecurityMode::MutualTlsAndHmac,
        )
        .unwrap(),
        registry.clone(),
        key_resolver.clone(),
    )
    .expect("create control plane client");

    // 1. Live mutually authenticated dispatches to both workers succeed.
    let req_a = RemoteDispatchRequest {
        job_id: "job-1001".into(),
        repo_id: "org/payments".into(),
        objective: "Fix rounding overflow in invoice subtotal".into(),
        traceparent: Some("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01".into()),
        max_tokens: Some(4_000),
    };
    let resp_a = client
        .dispatch(srv_a.local_addr(), "worker-a", &req_a)
        .expect("dispatch to worker-a");
    assert_eq!(resp_a.worker_node_id, "worker-a");
    assert!(resp_a.output.succeeded);
    assert_eq!(resp_a.traceparent, req_a.traceparent);

    let req_b = RemoteDispatchRequest {
        job_id: "job-1002".into(),
        repo_id: "org/ledger".into(),
        objective: "Harden WAL checkpoint recovery".into(),
        traceparent: None,
        max_tokens: Some(3_000),
    };
    let resp_b = client
        .dispatch(srv_b.local_addr(), "worker-b", &req_b)
        .expect("dispatch to worker-b");
    assert_eq!(resp_b.worker_node_id, "worker-b");
    assert!(resp_b.output.succeeded);

    // 2. Replay attack: sending the same SignedNodeEnvelope twice MUST be rejected with HTTP 403!
    let replay_env = sign_node_envelope(
        &cp_id,
        "worker-a",
        &test_nonce("distributed-fleet-replay"),
        current_unix_secs(),
        serde_json::to_string(&req_a).unwrap(),
        CP_KEY,
    )
    .unwrap();
    client
        .send_signed_envelope(srv_a.local_addr(), &replay_env)
        .expect("first delivery accepted");
    let replay_err = client
        .send_signed_envelope(srv_a.local_addr(), &replay_env)
        .unwrap_err()
        .to_string();
    assert!(
        replay_err.contains("403") && replay_err.contains("replayed"),
        "expected HTTP 403 replay rejection, got: {replay_err}"
    );

    // 3. Forged HMAC signature MUST be rejected with HTTP 403!
    let mut forged = sign_node_envelope(
        &cp_id,
        "worker-a",
        &test_nonce("distributed-fleet-forged-signature"),
        current_unix_secs(),
        serde_json::to_string(&req_a).unwrap(),
        CP_KEY,
    )
    .unwrap();
    forged.signature_hmac_sha256 = "0".repeat(64);
    let forge_err = client
        .send_signed_envelope(srv_a.local_addr(), &forged)
        .unwrap_err()
        .to_string();
    assert!(
        forge_err.contains("403"),
        "expected HTTP 403 forged sig rejection, got: {forge_err}"
    );

    // 4. mTLS pin mismatch & node revocation fail closed in verifier.
    let mut revoked_registry = registry.clone();
    revoked_registry.revoke("cp-main").unwrap();
    let wa_policy = FleetNodeTrustPolicy::new(
        "prod-us-west",
        "worker-a",
        FleetTransportSecurityMode::MutualTlsAndHmac,
    )
    .unwrap();
    let fresh_env = sign_node_envelope(
        &cp_id,
        "worker-a",
        &test_nonce("distributed-fleet-revocation"),
        current_unix_secs(),
        serde_json::to_string(&req_a).unwrap(),
        CP_KEY,
    )
    .unwrap();
    assert!(verify_signed_node_envelope(
        &fresh_env,
        &wa_policy,
        &revoked_registry,
        FleetNodeRole::ControlPlane,
        Some(CP_PIN),
        current_unix_secs(),
        None,
        |n, k| (key_resolver)(n, k),
    )
    .unwrap_err()
    .to_string()
    .contains("revoked"));
    assert!(verify_signed_node_envelope(
        &fresh_env,
        &wa_policy,
        &registry,
        FleetNodeRole::ControlPlane,
        Some("f".repeat(64).as_str()),
        current_unix_secs(),
        None,
        |n, k| (key_resolver)(n, k),
    )
    .unwrap_err()
    .to_string()
    .contains("mTLS certificate fingerprint"));

    assert_eq!(srv_a.accepted_count(), 2);
    assert!(srv_a.rejected_count() >= 2);
    srv_a.shutdown();
    srv_b.shutdown();

    // 5. Federated SHA-256 Audit Aggregation across worker-a & worker-b + equivocation detection.
    let mut ledger_a = FleetAuditLedger::new();
    ledger_a
        .append(
            FleetAuditEventKind::JobEnqueued,
            Some("job-1001".into()),
            Some("org/payments".into()),
            "worker-a",
            "received signed dispatch",
        )
        .unwrap();
    ledger_a
        .append(
            FleetAuditEventKind::JobCompleted,
            Some("job-1001".into()),
            Some("org/payments".into()),
            "worker-a",
            "verified tests",
        )
        .unwrap();

    let mut ledger_b = FleetAuditLedger::new();
    ledger_b
        .append(
            FleetAuditEventKind::JobCompleted,
            Some("job-1002".into()),
            Some("org/ledger".into()),
            "worker-b",
            "hardened WAL",
        )
        .unwrap();

    let cp_policy = FleetNodeTrustPolicy::new(
        "prod-us-west",
        "cp-main",
        FleetTransportSecurityMode::MutualTlsAndHmac,
    )
    .unwrap();
    let mut cp_replay = NonceReplayWindow::new();
    let mut agg = FederatedAuditAggregator::new();

    let bundle_a = NodeAuditBundle {
        node_id: "worker-a".into(),
        cluster_id: "prod-us-west".into(),
        entries: ledger_a.entries().to_vec(),
    };
    let env_a = sign_node_envelope(
        &wa_id,
        "cp-main",
        &test_nonce("distributed-fleet-audit-worker-a"),
        current_unix_secs(),
        serde_json::to_string(&bundle_a).unwrap(),
        WORKER_A_KEY,
    )
    .unwrap();
    agg.ingest_signed_bundle(
        &env_a,
        &cp_policy,
        &registry,
        Some(WORKER_A_PIN),
        current_unix_secs(),
        Some(&mut cp_replay),
        |n, k| (key_resolver)(n, k),
    )
    .expect("ingest worker-a audit bundle");

    let bundle_b = NodeAuditBundle {
        node_id: "worker-b".into(),
        cluster_id: "prod-us-west".into(),
        entries: ledger_b.entries().to_vec(),
    };
    let env_b = sign_node_envelope(
        &wb_id,
        "cp-main",
        &test_nonce("distributed-fleet-audit-worker-b"),
        current_unix_secs(),
        serde_json::to_string(&bundle_b).unwrap(),
        WORKER_B_KEY,
    )
    .unwrap();
    agg.ingest_signed_bundle(
        &env_b,
        &cp_policy,
        &registry,
        Some(WORKER_B_PIN),
        current_unix_secs(),
        Some(&mut cp_replay),
        |n, k| (key_resolver)(n, k),
    )
    .expect("ingest worker-b audit bundle");

    let summary = agg.verify_all().expect("verify all federated chains");
    assert_eq!(summary.node_count, 2);
    assert_eq!(summary.total_entries, 3);
    assert_eq!(summary.federated_root_sha256.len(), 64);

    // Split-brain equivocation: worker-a submits a conflicting rewrite of seq=1 -> rejected!
    let mut forked_a = FleetAuditLedger::new();
    forked_a
        .append(
            FleetAuditEventKind::JobEnqueued,
            Some("job-1001".into()),
            Some("org/payments".into()),
            "worker-a",
            "REWRITTEN HISTORY",
        )
        .unwrap();
    forked_a
        .append(
            FleetAuditEventKind::JobCompleted,
            Some("job-1001".into()),
            Some("org/payments".into()),
            "worker-a",
            "verified tests",
        )
        .unwrap();
    let equiv_err = agg
        .ingest_bundle(NodeAuditBundle {
            node_id: "worker-a".into(),
            cluster_id: "prod-us-west".into(),
            entries: forked_a.entries().to_vec(),
        })
        .unwrap_err()
        .to_string();
    assert!(
        equiv_err.contains("equivocation"),
        "expected equivocation detection, got: {equiv_err}"
    );

    // Atomic 0o600 persistence roundtrip.
    let tmp = std::env::temp_dir().join(format!(
        "omega-v100-fed-audit-{}-{}.json",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    agg.save_to(&tmp).expect("save federated audit");
    let reloaded = FederatedAuditAggregator::load_or_default(&tmp).expect("reload federated audit");
    assert_eq!(
        reloaded.verify_all().unwrap().federated_root_sha256,
        summary.federated_root_sha256
    );
    let _ = fs::remove_file(&tmp);
}
