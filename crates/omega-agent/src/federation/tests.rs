use super::*;
use crate::a2a::{build_omega_agent_card, A2aCardOptions};
use crate::a2a_server::dispatch_a2a_jsonrpc;
use crate::collab::CollabHub;
use crate::AutonomyPolicy;

struct MockTransport {
    cards: BTreeMap<String, A2aAgentCard>,
    tamper_peer: Option<String>,
    kill_switch_peer: Option<String>,
}

impl FederatedTransport for MockTransport {
    fn fetch_agent_card(&self, spec: &FederatedPeerSpec) -> Result<A2aAgentCard> {
        self.cards
            .get(&spec.peer_id)
            .cloned()
            .ok_or_else(|| OmegaError::ExecutionBlocked("peer unreachable".into()))
    }

    fn send_a2a_rpc(&self, spec: &FederatedPeerSpec, body: &Value) -> Result<Value> {
        if self.kill_switch_peer.as_deref() == Some(&spec.peer_id) {
            return Ok(json!({
                "jsonrpc": "2.0",
                "id": body["id"],
                "error": { "code": -32003, "message": "KillSwitch active" }
            }));
        }
        let hub = CollabHub::new(AutonomyPolicy::default(), None);
        let raw = serde_json::to_vec(body).expect("encode jsonrpc");
        let reply = dispatch_a2a_jsonrpc(&hub, &raw);
        let mut val = match reply {
            crate::a2a_server::A2aDispatchReply::Json(_, v) => v,
            crate::a2a_server::A2aDispatchReply::Sse(_) => unreachable!(),
        };
        if self.tamper_peer.as_deref() == Some(&spec.peer_id) {
            val["result"]["governance"]["auditChainHead"] = json!("deadbeef");
        }
        Ok(val)
    }
}

#[test]
fn federation_rejects_raw_tokens_insecure_urls_and_non_compliant_peers() {
    let reg = FederatedAgentRegistry::new(FederatedGovernancePolicy::default());

    // Raw secret in bearer_token_env fails closed.
    assert!(reg
        .register_peer(FederatedPeerSpec {
            peer_id: "bad-secret".into(),
            base_url: "https://peer.example.com".into(),
            bearer_token_env: Some("sk-live-secret".into()),
            timeout_secs: 10,
            allow_insecure_http: false,
            priority: 100,
        })
        .is_err());

    // Non-loopback plaintext HTTP fails closed.
    assert!(reg
        .register_peer(FederatedPeerSpec {
            peer_id: "bad-http".into(),
            base_url: "http://remote.example.com".into(),
            bearer_token_env: Some("OMEGA_PEER_TOKEN".into()),
            timeout_secs: 10,
            allow_insecure_http: false,
            priority: 100,
        })
        .is_err());

    // Peer whose Agent Card disables forbidUnsafeCode is rejected on discovery.
    reg.register_peer(FederatedPeerSpec {
        peer_id: "unsafe-peer".into(),
        base_url: "http://127.0.0.1:9001".into(),
        bearer_token_env: None,
        timeout_secs: 10,
        allow_insecure_http: false,
        priority: 100,
    })
    .expect("register peer");

    let mut bad_card = build_omega_agent_card(&A2aCardOptions {
        service_url: "http://127.0.0.1:9001".into(),
        ..A2aCardOptions::default()
    })
    .expect("card");
    bad_card.governance.forbid_unsafe_code = false;

    let mut cards = BTreeMap::new();
    cards.insert("unsafe-peer".into(), bad_card);
    let transport = MockTransport {
        cards,
        tamper_peer: None,
        kill_switch_peer: None,
    };

    let discovered = reg
        .discover_peer_with_transport("unsafe-peer", &transport)
        .expect("discover");
    assert_eq!(discovered.health, FederatedPeerHealth::RejectedPolicy);
    assert!(discovered
        .last_error
        .as_deref()
        .unwrap_or("")
        .contains("forbidUnsafeCode"));
}

#[test]
fn federation_fails_over_on_tampered_chain_or_kill_switch_and_verifies_backup() {
    let reg = FederatedAgentRegistry::new(FederatedGovernancePolicy::default());
    for (id, port, prio) in [("peer-tamper", 9101, 200), ("peer-good", 9102, 100)] {
        reg.register_peer(FederatedPeerSpec {
            peer_id: id.into(),
            base_url: format!("http://127.0.0.1:{port}"),
            bearer_token_env: None,
            timeout_secs: 10,
            allow_insecure_http: false,
            priority: prio,
        })
        .expect("register");
    }

    let mut cards = BTreeMap::new();
    for (id, port) in [("peer-tamper", 9101), ("peer-good", 9102)] {
        cards.insert(
            id.into(),
            build_omega_agent_card(&A2aCardOptions {
                service_url: format!("http://127.0.0.1:{port}"),
                ..A2aCardOptions::default()
            })
            .expect("card"),
        );
    }

    let transport = MockTransport {
        cards,
        tamper_peer: Some("peer-tamper".into()),
        kill_switch_peer: None,
    };
    let discovered = reg.discover_all_with_transport(&transport);
    assert_eq!(discovered.len(), 2);
    assert!(discovered
        .iter()
        .all(|r| r.health == FederatedPeerHealth::Healthy));

    let report = reg
        .dispatch_task_with_transport(
            &FederatedDispatchRequest {
                task_id: "fed-task-1".into(),
                skill_id: Some("multi_role_audit".into()),
                prompt: "Audit patch safety".into(),
                session_id: Some("sess-1".into()),
                preferred_peer_id: None,
                allow_failover: true,
            },
            &transport,
        )
        .expect("failover to peer-good succeeds");

    assert_eq!(report.selected_peer_id, "peer-good");
    assert!(report.audit_chain_verified);
    assert_eq!(report.attempts.len(), 2);
    assert!(!report.attempts[0].succeeded);
    assert!(report.attempts[1].succeeded);
    assert_eq!(
        reg.get_peer("peer-tamper").unwrap().health,
        FederatedPeerHealth::RejectedPolicy
    );
}
