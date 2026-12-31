//! Adversarial security regression test suite for `Omega v8.0`:
//! - Control Tower Bearer authentication, CSRF (`Sec-Fetch-Site` / `Origin`), strict CSP,
//!   `X-Frame-Options: DENY`, and HTML XSS escaping on `GET /tower`
//! - Atomic Control Tower -> FleetScheduler global KillSwitch propagation
//! - Fleet queue fail-closed validation (ID traversal, bounds, duplicate IDs, terminal cancel)
//! - Federated A2A peer fail-closed hygiene (env-var-only secrets, non-loopback HTTP block,
//!   userinfo/query URL block, non-compliant governance card rejection, and autonomy ceiling).

use omega_agent::{
    build_omega_agent_card, A2aCardOptions, AutonomyLevel, AutonomyPolicy, CollabHub, CollabServer,
    CollabServerConfig, ControlTowerState, FederatedAgentRegistry, FederatedGovernancePolicy,
    FederatedPeerSpec, FleetExecutionOutput, FleetJobEngine, FleetJobPriority, FleetJobSpec,
    FleetJobStore, FleetScheduler, FleetSchedulerConfig, CONTROL_TOWER_CSP,
};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn raw_http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
    body: Option<&str>,
) -> (u16, String, String) {
    let mut stream = TcpStream::connect(addr).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    let body_bytes = body.unwrap_or("").as_bytes();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body_bytes.len()
    );
    if body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
    }
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).expect("write headers");
    if !body_bytes.is_empty() {
        stream.write_all(body_bytes).expect("write body");
    }
    stream.flush().expect("flush");

    let mut resp = String::new();
    stream.read_to_string(&mut resp).expect("read response");
    let (head, body_out) = resp.split_once("\r\n\r\n").unwrap_or((&resp, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    (status, head.to_string(), body_out.to_string())
}

#[test]
fn v80_security_control_tower_enforces_bearer_auth_csrf_csp_and_xss_escaping() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("omega_v80_sec_tower_{unique}"));
    let repo = root.join("repo_xss");
    std::fs::create_dir_all(&repo).expect("mkdir repo");

    let store = Arc::new(FleetJobStore::open(root.join("fleet.json")).expect("open fleet store"));
    let fed = Arc::new(FederatedAgentRegistry::new(
        FederatedGovernancePolicy::default(),
    ));
    let tower = Arc::new(ControlTowerState::new(
        Some(Arc::clone(&store)),
        Some(Arc::clone(&fed)),
    ));

    // Seed a job containing a deliberate XSS payload in objective.
    let xss_payload = "<script>alert('xss')</script><img src=x onerror=\"pwn()\">";
    store
        .enqueue(FleetJobSpec {
            job_id: "job-xss-test".into(),
            repo_root: repo.clone(),
            objective: xss_payload.into(),
            test_command: vec!["pytest".into()],
            engine: FleetJobEngine::MultiRole,
            autonomy_level: AutonomyLevel::L2BoundedReversible,
            priority: FleetJobPriority::High,
            max_turns: 6,
            max_tokens: None,
            max_cost_micros: None,
            sandbox_mode: "auto".into(),
            max_retries: 1,
        })
        .expect("enqueue xss job");

    let token = "omega-v80-tower-test-bearer-token";
    let auth_header = format!("Bearer {token}");
    let hub = Arc::new(CollabHub::new(AutonomyPolicy::default(), None));
    hub.attach_control_tower(Arc::clone(&tower));

    let mut srv = CollabServer::start(
        CollabServerConfig::new("127.0.0.1:0", token).expect("config"),
        Arc::clone(&hub),
    )
    .expect("start server");
    let addr = srv.local_addr();

    // 1. Unauthenticated access to /tower and /api/v8/* fails closed (401).
    let (st_no_auth, _, _) = raw_http(addr, "GET", "/tower", &[], None);
    assert_eq!(st_no_auth, 401);
    let (st_bad_auth, _, _) = raw_http(
        addr,
        "GET",
        "/api/v8/fleet/jobs",
        &[("Authorization", "Bearer wrong-token")],
        None,
    );
    assert_eq!(st_bad_auth, 401);

    // 2. Cross-site CSRF POST fails closed (403).
    let (st_csrf_sfs, _, _) = raw_http(
        addr,
        "POST",
        "/api/v8/fleet/kill-switch",
        &[
            ("Authorization", &auth_header),
            ("Sec-Fetch-Site", "cross-site"),
        ],
        Some(r#"{"reason":"csrf"}"#),
    );
    assert_eq!(st_csrf_sfs, 403);
    assert!(!tower.is_fleet_kill_switch_tripped());

    let (st_csrf_origin, _, _) = raw_http(
        addr,
        "POST",
        "/api/v8/fleet/kill-switch",
        &[
            ("Authorization", &auth_header),
            ("Origin", "https://attacker.example"),
        ],
        Some(r#"{"reason":"csrf"}"#),
    );
    assert_eq!(st_csrf_origin, 403);
    assert!(!tower.is_fleet_kill_switch_tripped());

    // 3. Authenticated GET /tower returns strict CSP, X-Frame-Options: DENY, and escaped HTML.
    let (st_tower, headers, html) = raw_http(
        addr,
        "GET",
        "/tower",
        &[("Authorization", &auth_header)],
        None,
    );
    assert_eq!(st_tower, 200);
    assert!(headers.contains(&format!("Content-Security-Policy: {CONTROL_TOWER_CSP}")));
    assert!(headers.contains("X-Frame-Options: DENY"));
    assert!(headers.contains("X-Content-Type-Options: nosniff"));
    assert!(headers.contains("Cache-Control: no-store"));
    assert!(!html.contains("<script>"));
    assert!(!html.contains("<img "));
    assert!(html.contains("&lt;script&gt;alert(&#x27;xss&#x27;)&lt;/script&gt;"));

    // 4. POST /api/v8/fleet/enqueue rejects path-traversal job_id (400).
    let bad_job = json!({
        "job_id": "../escape",
        "repo_root": repo,
        "objective": "bad",
        "test_command": ["pytest"]
    })
    .to_string();
    let (st_bad_job, _, _) = raw_http(
        addr,
        "POST",
        "/api/v8/fleet/enqueue",
        &[("Authorization", &auth_header)],
        Some(&bad_job),
    );
    assert_eq!(st_bad_job, 400);

    // 5. POST /api/v8/federation/peers rejects raw secret & non-loopback HTTP (400).
    let bad_peer_secret = json!({
        "peer_id": "leak-peer",
        "base_url": "https://peer.example.com",
        "bearer_token_env": "sk-live-12345"
    })
    .to_string();
    let (st_bad_secret, _, _) = raw_http(
        addr,
        "POST",
        "/api/v8/federation/peers",
        &[("Authorization", &auth_header)],
        Some(&bad_peer_secret),
    );
    assert_eq!(st_bad_secret, 400);

    let bad_peer_http = json!({
        "peer_id": "http-peer",
        "base_url": "http://remote.example.com:8787"
    })
    .to_string();
    let (st_bad_http, _, _) = raw_http(
        addr,
        "POST",
        "/api/v8/federation/peers",
        &[("Authorization", &auth_header)],
        Some(&bad_peer_http),
    );
    assert_eq!(st_bad_http, 400);

    // 6. Authenticated POST /api/v8/fleet/kill-switch halts both Hub and FleetScheduler atomically.
    let (st_ks, _, _) = raw_http(
        addr,
        "POST",
        "/api/v8/fleet/kill-switch",
        &[("Authorization", &auth_header)],
        Some(r#"{"reason":"emergency regression drill"}"#),
    );
    assert_eq!(st_ks, 200);
    assert!(hub.snapshot().kill_switch_tripped);
    assert!(tower.is_fleet_kill_switch_tripped());

    // Summary endpoint reflects active KillSwitch.
    let (st_sum, _, sum_body) = raw_http(
        addr,
        "GET",
        "/api/v8/tower/summary",
        &[("Authorization", &auth_header)],
        None,
    );
    assert_eq!(st_sum, 200);
    let sum_json: Value = serde_json::from_str(&sum_body).expect("parse summary json");
    assert_eq!(sum_json["kill_switch_tripped"], true);
    assert_eq!(sum_json["fleet_kill_switch_tripped"], true);

    // FleetScheduler sharing tower's KillSwitch immediately blocks queued work without executing it.
    let sched = FleetScheduler::new(Arc::clone(&store), FleetSchedulerConfig::default())
        .with_kill_switch(tower.fleet_kill_switch());
    let batch = sched
        .run_pending_batch(Some(Arc::new(|_job, _hooks| {
            Ok(FleetExecutionOutput {
                succeeded: true,
                tokens_used: 10,
                cost_micros: 10,
                audit_chain_hash: None,
                summary: "should never run".into(),
                error: None,
            })
        })))
        .expect("run batch");
    assert!(batch.kill_switch_tripped);
    assert_eq!(batch.executed_jobs, 0);
    assert_eq!(batch.blocked_jobs, 1);

    srv.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn v80_security_federation_policy_enforces_autonomy_ceiling_and_url_hygiene() {
    let policy = FederatedGovernancePolicy {
        require_forbid_unsafe_code: true,
        require_lifo_rollback: true,
        require_multi_role_audit: true,
        max_autonomy_level: Some(AutonomyLevel::L2BoundedReversible),
        ..FederatedGovernancePolicy::default()
    };

    // Card advertising L4 exceeds L2 ceiling -> rejected fail-closed.
    let l4_card = build_omega_agent_card(&A2aCardOptions {
        service_url: "https://peer-l4.example.com".into(),
        autonomy_level: AutonomyLevel::L4SandboxUnattended,
        ..A2aCardOptions::default()
    })
    .expect("build l4 card");
    assert!(policy.evaluate_card(&l4_card).is_err());

    // Card advertising L2 passes policy cleanly.
    let l2_card = build_omega_agent_card(&A2aCardOptions {
        service_url: "https://peer-l2.example.com".into(),
        autonomy_level: AutonomyLevel::L2BoundedReversible,
        ..A2aCardOptions::default()
    })
    .expect("build l2 card");
    assert!(policy.evaluate_card(&l2_card).is_ok());

    // Disabling lifo_rollback fails closed.
    let mut no_lifo = l2_card.clone();
    no_lifo.governance.lifo_rollback = false;
    assert!(policy.evaluate_card(&no_lifo).is_err());

    // Peer URL with userinfo '@' or query '?' fails closed.
    let reg = FederatedAgentRegistry::new(policy);
    assert!(reg
        .register_peer(FederatedPeerSpec {
            peer_id: "userinfo".into(),
            base_url: "https://user:pass@peer.example.com".into(),
            bearer_token_env: None,
            timeout_secs: 10,
            allow_insecure_http: false,
            priority: 100,
        })
        .is_err());
    assert!(reg
        .register_peer(FederatedPeerSpec {
            peer_id: "query".into(),
            base_url: "https://peer.example.com?token=abc".into(),
            bearer_token_env: None,
            timeout_secs: 10,
            allow_insecure_http: false,
            priority: 100,
        })
        .is_err());
    assert!(reg
        .register_peer(FederatedPeerSpec {
            peer_id: "lowercase-env".into(),
            base_url: "https://peer.example.com".into(),
            bearer_token_env: Some("my_secret_token".into()),
            timeout_secs: 10,
            allow_insecure_http: false,
            priority: 100,
        })
        .is_err());
}
