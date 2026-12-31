//! Live dual-`CollabServer` loopback integration test for `v8.0` Phase 2
//! Federated A2A `v0.2.5` Multi-Agent Discovery, Governance Admission & Failover.
#![cfg(feature = "http-llm")]

use omega_agent::{
    A2aArtifact, A2aExecutionOutcome, A2aPart, A2aTaskState, AutonomyPolicy, CollabHub,
    CollabServer, CollabServerConfig, FederatedAgentRegistry, FederatedDispatchRequest,
    FederatedGovernancePolicy, FederatedPeerHealth, FederatedPeerSpec,
};
use serde_json::json;
use std::sync::Arc;

#[test]
fn live_dual_collab_server_federated_a2a_discovery_dispatch_and_kill_switch_failover() {
    let token_a = "omega-v80-peer-a-secret-token";
    let token_b = "omega-v80-peer-b-secret-token";
    std::env::set_var("OMEGA_V80_TEST_PEER_A_TOKEN", token_a);
    std::env::set_var("OMEGA_V80_TEST_PEER_B_TOKEN", token_b);

    // Start live Peer A (priority 200) and live Peer B (priority 100) on loopback ephemeral ports.
    let hub_a = Arc::new(CollabHub::new(AutonomyPolicy::default(), None));
    hub_a
        .a2a_store()
        .set_executor(Arc::new(|task_id, prompt, skill_id, _level| {
            Ok(A2aExecutionOutcome {
                state: A2aTaskState::Completed,
                summary: format!("peer-a executed {task_id} ({:?}): {prompt}", skill_id),
                artifacts: vec![A2aArtifact {
                    name: "peer_a_result".into(),
                    description: Some("Verified output from Peer A".into()),
                    parts: vec![A2aPart::Data {
                        data: json!({ "worker": "peer-a", "ok": true }),
                    }],
                    index: 0,
                    last_chunk: true,
                }],
            })
        }));
    let mut srv_a = CollabServer::start(
        CollabServerConfig::new("127.0.0.1:0", token_a).expect("config a"),
        Arc::clone(&hub_a),
    )
    .expect("start Peer A CollabServer");

    let hub_b = Arc::new(CollabHub::new(AutonomyPolicy::default(), None));
    hub_b
        .a2a_store()
        .set_executor(Arc::new(|task_id, prompt, skill_id, _level| {
            Ok(A2aExecutionOutcome {
                state: A2aTaskState::Completed,
                summary: format!(
                    "peer-b failover executed {task_id} ({:?}): {prompt}",
                    skill_id
                ),
                artifacts: vec![A2aArtifact {
                    name: "peer_b_result".into(),
                    description: Some("Verified failover output from Peer B".into()),
                    parts: vec![A2aPart::Data {
                        data: json!({ "worker": "peer-b", "failover": true }),
                    }],
                    index: 0,
                    last_chunk: true,
                }],
            })
        }));
    let mut srv_b = CollabServer::start(
        CollabServerConfig::new("127.0.0.1:0", token_b).expect("config b"),
        Arc::clone(&hub_b),
    )
    .expect("start Peer B CollabServer");

    let url_a = format!("http://{}", srv_a.local_addr());
    let url_b = format!("http://{}", srv_b.local_addr());

    let registry = FederatedAgentRegistry::new(FederatedGovernancePolicy {
        require_forbid_unsafe_code: true,
        require_lifo_rollback: true,
        require_multi_role_audit: true,
        ..FederatedGovernancePolicy::default()
    });

    registry
        .register_peer(FederatedPeerSpec {
            peer_id: "peer-a".into(),
            base_url: url_a.clone(),
            bearer_token_env: Some("OMEGA_V80_TEST_PEER_A_TOKEN".into()),
            timeout_secs: 10,
            allow_insecure_http: false,
            priority: 200,
        })
        .expect("register peer-a");
    registry
        .register_peer(FederatedPeerSpec {
            peer_id: "peer-b".into(),
            base_url: url_b.clone(),
            bearer_token_env: Some("OMEGA_V80_TEST_PEER_B_TOKEN".into()),
            timeout_secs: 10,
            allow_insecure_http: false,
            priority: 100,
        })
        .expect("register peer-b");

    // 1. Live HTTP discovery (`GET /.well-known/agent.json`) verifies both peers against policy.
    let discovered = registry.discover_all().expect("discover_all");
    assert_eq!(discovered.len(), 2);
    for rec in &discovered {
        assert_eq!(rec.health, FederatedPeerHealth::Healthy);
        let card = rec.card.as_ref().expect("agent card present");
        assert!(card.governance.forbid_unsafe_code);
        assert!(card.governance.lifo_rollback);
        assert!(card.governance.multi_role_audit);
    }

    // 2. First dispatch selects higher-priority Peer A and verifies its SHA-256 transition chain.
    let rep1 = registry
        .dispatch_task(&FederatedDispatchRequest {
            task_id: "live-fed-1".into(),
            skill_id: Some("multi_role_audit".into()),
            prompt: "Run multi-role audit on module X".into(),
            session_id: Some("v80-live-sess".into()),
            preferred_peer_id: None,
            allow_failover: true,
        })
        .expect("dispatch 1 to peer-a");
    assert_eq!(rep1.selected_peer_id, "peer-a");
    assert_eq!(rep1.selected_peer_url, url_a);
    assert!(rep1.audit_chain_verified);
    assert_eq!(rep1.task.status.state, A2aTaskState::Completed);
    assert_eq!(rep1.attempts.len(), 1);

    // 3. Trip Peer A's live KillSwitch -> next dispatch fails over cleanly to Peer B.
    hub_a.trip_kill_switch("planned maintenance halt");

    let rep2 = registry
        .dispatch_task(&FederatedDispatchRequest {
            task_id: "live-fed-2".into(),
            skill_id: Some("multi_role_audit".into()),
            prompt: "Audit module Y after peer-a halt".into(),
            session_id: Some("v80-live-sess".into()),
            preferred_peer_id: None,
            allow_failover: true,
        })
        .expect("dispatch 2 fails over to peer-b");
    assert_eq!(rep2.selected_peer_id, "peer-b");
    assert_eq!(rep2.selected_peer_url, url_b);
    assert!(rep2.audit_chain_verified);
    assert_eq!(rep2.attempts.len(), 2);
    assert!(!rep2.attempts[0].succeeded);
    assert_eq!(rep2.attempts[0].peer_id, "peer-a");
    assert!(rep2.attempts[1].succeeded);
    assert_eq!(rep2.attempts[1].peer_id, "peer-b");
    assert_eq!(
        registry.get_peer("peer-a").unwrap().health,
        FederatedPeerHealth::KillSwitched
    );

    // 4. Persisting & reloading peers preserves env-var names and never writes raw secrets.
    let tmp = std::env::temp_dir().join(format!("omega_v80_fed_peers_{}.json", std::process::id()));
    registry.save_peers_file(&tmp).expect("save peers");
    let raw = std::fs::read_to_string(&tmp).expect("read saved peers");
    assert!(!raw.contains(token_a));
    assert!(!raw.contains(token_b));
    assert!(raw.contains("OMEGA_V80_TEST_PEER_A_TOKEN"));

    let reloaded = FederatedAgentRegistry::new(FederatedGovernancePolicy::default());
    assert_eq!(reloaded.load_peers_file(&tmp).expect("load peers"), 2);
    let _ = std::fs::remove_file(&tmp);

    srv_a.shutdown();
    srv_b.shutdown();
}
