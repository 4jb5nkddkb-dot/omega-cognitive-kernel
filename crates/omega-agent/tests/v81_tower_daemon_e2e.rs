//! End-to-end integration test for `Omega v8.1` Continuous Control Tower Daemon (`TowerDaemon`):
//! - Background FleetScheduler worker loop automatically draining enqueued jobs
//! - Background Federated A2A peer health discovery loop probing live peer `CollabServer`
//! - Authenticated `GET /tower?refresh=15`, `GET /api/v8/tower/events?since=0` SSE frames,
//!   and atomic `POST /api/v8/fleet/kill-switch` halting queued jobs fail-closed.

use omega_agent::{
    AutonomyPolicy, CollabHub, CollabServer, CollabServerConfig, FederatedAgentRegistry,
    FederatedGovernancePolicy, FederatedPeerHealth, FederatedPeerSpec, FleetExecutionOutput,
    FleetJobStatus, TowerDaemon, TowerDaemonConfig, CONTROL_TOWER_CSP,
};
use serde_json::json;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn raw_http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    bearer: &str,
    body: Option<&str>,
) -> (u16, String, String) {
    let mut stream = TcpStream::connect(addr).expect("connect tower");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    let body_bytes = body.unwrap_or("").as_bytes();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {bearer}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body_bytes.len()
    );
    if body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).expect("write headers");
    if !body_bytes.is_empty() {
        stream.write_all(body_bytes).expect("write body");
    }
    stream.flush().expect("flush");
    let mut resp = String::new();
    stream.read_to_string(&mut resp).expect("read resp");
    let (head, body_out) = resp.split_once("\r\n\r\n").unwrap_or((&resp, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    (status, head.to_string(), body_out.to_string())
}

#[test]
fn v81_tower_daemon_auto_drains_fleet_discovers_live_peer_streams_sse_and_halts_on_kill_switch() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("omega_v81_tower_e2e_{unique}"));
    let repo = root.join("repo_live");
    std::fs::create_dir_all(&repo).expect("mkdir repo");

    // 1. Start a real live peer CollabServer on loopback.
    let peer_token = "omega-v81-peer-secret";
    std::env::set_var("OMEGA_V81_E2E_PEER_TOKEN", peer_token);
    let peer_hub = Arc::new(CollabHub::new(AutonomyPolicy::default(), None));
    let mut peer_srv = CollabServer::start(
        CollabServerConfig::new("127.0.0.1:0", peer_token).expect("peer cfg"),
        peer_hub,
    )
    .expect("start peer server");
    let peer_url = format!("http://{}", peer_srv.local_addr());

    let peers_file = root.join("peers.json");
    let seed_reg = FederatedAgentRegistry::new(FederatedGovernancePolicy::default());
    seed_reg
        .register_peer(FederatedPeerSpec {
            peer_id: "live-peer-1".into(),
            base_url: peer_url,
            bearer_token_env: Some("OMEGA_V81_E2E_PEER_TOKEN".into()),
            timeout_secs: 5,
            allow_insecure_http: false,
            priority: 150,
        })
        .expect("register peer");
    seed_reg.save_peers_file(&peers_file).expect("save peers");

    // 2. Boot TowerDaemon with fast polling & discovery cadence.
    let tower_token = "omega-v81-tower-secret";
    let executed_count = Arc::new(AtomicUsize::new(0));
    let exec_counter = Arc::clone(&executed_count);

    let mut cfg = TowerDaemonConfig::loopback("127.0.0.1:0", tower_token, root.join("fleet.json"));
    cfg.peers_file = Some(peers_file);
    cfg.poll_interval_ms = 50;
    cfg.discover_interval_secs = 1;
    cfg.custom_executor = Some(Arc::new(move |job, _hooks| {
        exec_counter.fetch_add(1, Ordering::SeqCst);
        Ok(FleetExecutionOutput {
            succeeded: true,
            tokens_used: 42,
            cost_micros: 100,
            audit_chain_hash: None,
            summary: format!("daemon completed {}", job.spec.job_id),
            error: None,
        })
    }));

    let mut daemon = TowerDaemon::start(cfg).expect("start TowerDaemon");
    let addr = daemon.local_addr();

    // 3. Submit a job over HTTP POST /api/v8/fleet/enqueue.
    let enq_body = json!({
        "job_id": "daemon-job-1",
        "repo_root": repo,
        "objective": "Autonomous background maintenance",
        "test_command": ["pytest", "-q"]
    })
    .to_string();
    let (st_enq, _, _) = raw_http(
        addr,
        "POST",
        "/api/v8/fleet/enqueue",
        tower_token,
        Some(&enq_body),
    );
    assert_eq!(st_enq, 200);

    // 4. Wait up to 5s for background Fleet worker & Federation discovery loops,
    // including their post-cycle counters and Control Tower SSE event emissions.
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let job_done = daemon
            .fleet_store()
            .get("daemon-job-1")
            .is_some_and(|j| j.status == FleetJobStatus::Completed);
        let peer_healthy = daemon
            .federation()
            .get_peer("live-peer-1")
            .is_some_and(|p| p.health == FederatedPeerHealth::Healthy);
        let events = daemon.hub().events_since(0);
        let has_batch_event = events.iter().any(|e| e.kind == "fleet_batch_completed");
        let has_disc_event = events
            .iter()
            .any(|e| e.kind == "federation_health_refreshed");
        if job_done
            && peer_healthy
            && daemon.batches_processed() >= 1
            && daemon.discovery_cycles() >= 1
            && has_batch_event
            && has_disc_event
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }

    assert_eq!(
        daemon.fleet_store().get("daemon-job-1").unwrap().status,
        FleetJobStatus::Completed
    );
    assert_eq!(executed_count.load(Ordering::SeqCst), 1);
    assert!(daemon.batches_processed() >= 1);
    assert_eq!(
        daemon.federation().get_peer("live-peer-1").unwrap().health,
        FederatedPeerHealth::Healthy
    );
    assert!(daemon.discovery_cycles() >= 1);

    // 5. Verify upgraded GET /tower?refresh=15 HTML & strict CSP.
    let (st_html, hdrs, html) = raw_http(addr, "GET", "/tower?refresh=15", tower_token, None);
    assert_eq!(st_html, 200);
    assert!(hdrs.contains(&format!("Content-Security-Policy: {CONTROL_TOWER_CSP}")));
    assert!(html.contains("<meta http-equiv=\"refresh\" content=\"15\">"));
    assert!(html.contains("daemon-job-1"));
    assert!(html.contains("live-peer-1"));
    assert!(html.contains("fleet_batch_completed"));
    assert!(html.contains("federation_health_refreshed"));

    // 6. Verify SSE endpoint GET /api/v8/tower/events?since=0.
    let (st_sse, sse_hdrs, sse_body) = raw_http(
        addr,
        "GET",
        "/api/v8/tower/events?since=0",
        tower_token,
        None,
    );
    assert_eq!(st_sse, 200);
    assert!(sse_hdrs.contains("Content-Type: text/event-stream"));
    assert!(sse_body.contains("event: fleet_batch_completed"));
    assert!(sse_body.contains("event: federation_health_refreshed"));

    // 7. Trip KillSwitch via HTTP -> newly enqueued job is blocked automatically without executing.
    let (st_ks, _, _) = raw_http(
        addr,
        "POST",
        "/api/v8/fleet/kill-switch",
        tower_token,
        Some(r#"{"reason":"e2e halt test"}"#),
    );
    assert_eq!(st_ks, 200);

    let enq_body2 = json!({
        "job_id": "daemon-job-2",
        "repo_root": repo,
        "objective": "Should be blocked by kill switch",
        "test_command": ["pytest", "-q"]
    })
    .to_string();
    let (st_enq2, _, _) = raw_http(
        addr,
        "POST",
        "/api/v8/fleet/enqueue",
        tower_token,
        Some(&enq_body2),
    );
    assert_eq!(st_enq2, 200);

    let deadline2 = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline2 {
        if daemon
            .fleet_store()
            .get("daemon-job-2")
            .is_some_and(|j| j.status == FleetJobStatus::BlockedByKillSwitch)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    assert_eq!(
        daemon.fleet_store().get("daemon-job-2").unwrap().status,
        FleetJobStatus::BlockedByKillSwitch
    );
    assert_eq!(executed_count.load(Ordering::SeqCst), 1);

    daemon.shutdown();
    peer_srv.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}
