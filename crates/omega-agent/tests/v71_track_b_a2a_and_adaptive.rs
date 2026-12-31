//! Live loopback HTTP A2A `v0.2.5` JSON-RPC + Adaptive Cascade Routing integration tests (`v7.1` Track B).

use omega_agent::{
    builtin_eval_suite, run_eval_suite, verify_a2a_task_chain, A2aTask, A2aTaskState,
    AdaptiveCascadeMode, AutonomyPolicy, CollabHub, CollabServer, CollabServerConfig,
    EvalRunOptions,
};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

fn raw_http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    body: Option<&[u8]>,
) -> (u16, String, String) {
    let mut stream = TcpStream::connect(addr).expect("connect collab server");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set read timeout");
    let body_bytes = body.unwrap_or(&[]);
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body_bytes.len()
    );
    if let Some(tok) = bearer {
        req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    req.push_str("Connection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).expect("write headers");
    if !body_bytes.is_empty() {
        stream.write_all(body_bytes).expect("write body");
    }
    stream.flush().expect("flush");

    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).expect("read response");
    let text = String::from_utf8_lossy(&resp).to_string();
    let (head, payload) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    (status, head.to_string(), payload.to_string())
}

#[test]
fn live_a2a_server_enforces_bearer_auth_executes_rpc_sse_and_kill_switch() {
    let hub = Arc::new(CollabHub::new(AutonomyPolicy::default(), None));
    let token = "omega-v71-a2a-test-bearer-token-0123456789";
    let cfg = CollabServerConfig::new("127.0.0.1:0", token).expect("cfg");
    let mut handle = CollabServer::start(cfg, Arc::clone(&hub)).expect("start server");
    let addr = handle.local_addr();

    // 1. Unauthenticated discovery at /.well-known/agent.json succeeds and advertises A2A 0.2.5.
    let (status, _, card_body) =
        raw_http_request(addr, "GET", "/.well-known/agent.json", None, None);
    assert_eq!(status, 200);
    let card: Value = serde_json::from_str(&card_body).expect("parse card");
    assert_eq!(card["protocolVersion"], "0.2.5");
    assert_eq!(card["capabilities"]["streaming"], true);

    // 2. Unauthenticated POST /a2a fails closed with 401 Unauthorized.
    let send_payload = serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tasks/send",
        "params": {
            "id": "live-task-1",
            "metadata": { "skill": "governance_status" },
            "message": {
                "role": "user",
                "parts": [{ "type": "text", "text": "check status" }]
            }
        }
    }))
    .unwrap();
    let (unauth_status, _, _) = raw_http_request(addr, "POST", "/a2a", None, Some(&send_payload));
    assert_eq!(unauth_status, 401);

    // 3. Authenticated POST /a2a tasks/send executes cleanly and returns verifiable SHA-256 chain.
    let (ok_status, _, ok_body) =
        raw_http_request(addr, "POST", "/a2a", Some(token), Some(&send_payload));
    assert_eq!(ok_status, 200);
    let rpc_resp: Value = serde_json::from_str(&ok_body).expect("parse rpc");
    let task: A2aTask = serde_json::from_value(rpc_resp["result"].clone()).expect("parse task");
    assert_eq!(task.id, "live-task-1");
    assert_eq!(task.status.state, A2aTaskState::Completed);
    assert!(verify_a2a_task_chain(&task));

    // 4. Authenticated POST /a2a tasks/get retrieves the same verified task.
    let get_payload = serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tasks/get",
        "params": { "id": "live-task-1" }
    }))
    .unwrap();
    let (get_status, _, get_body) =
        raw_http_request(addr, "POST", "/a2a", Some(token), Some(&get_payload));
    assert_eq!(get_status, 200);
    let get_rpc: Value = serde_json::from_str(&get_body).expect("parse get");
    assert_eq!(get_rpc["result"]["id"], "live-task-1");

    // 5. Authenticated POST /a2a tasks/sendSubscribe streams text/event-stream SSE frames.
    let sub_payload = serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tasks/sendSubscribe",
        "params": {
            "id": "live-sse-1",
            "metadata": { "skill": "governance_status" },
            "message": {
                "role": "user",
                "parts": [{ "type": "text", "text": "stream governance" }]
            }
        }
    }))
    .unwrap();
    let (sse_status, sse_headers, sse_body) =
        raw_http_request(addr, "POST", "/a2a", Some(token), Some(&sub_payload));
    assert_eq!(sse_status, 200);
    assert!(sse_headers
        .to_ascii_lowercase()
        .contains("content-type: text/event-stream"));
    assert!(sse_body.contains("data: "));
    assert!(sse_body.contains("\"final\":true"));

    // 6. Tripping KillSwitch rejects new tasks/send fail-closed with JSON-RPC -32003.
    hub.trip_kill_switch("operator halt");
    let (halt_status, _, halt_body) =
        raw_http_request(addr, "POST", "/a2a", Some(token), Some(&send_payload));
    assert_eq!(halt_status, 200);
    let halt_rpc: Value = serde_json::from_str(&halt_body).expect("parse halt");
    assert_eq!(halt_rpc["error"]["code"], -32003);

    handle.shutdown();
}

#[test]
fn eval_suite_closed_loop_adaptive_routing_records_shadow_and_active_audit() {
    let suite = builtin_eval_suite();

    let shadow = run_eval_suite(
        &suite,
        &EvalRunOptions {
            label: "adaptive-shadow".into(),
            offline_reference: true,
            adaptive_routing: AdaptiveCascadeMode::Shadow,
            ..EvalRunOptions::default()
        },
    )
    .expect("shadow eval");
    let shadow_sum = shadow.adaptive_summary.expect("shadow summary present");
    assert_eq!(shadow_sum.mode, AdaptiveCascadeMode::Shadow);
    assert_eq!(shadow_sum.episodes_observed, 6);
    assert_eq!(shadow_sum.updates_applied, 0);
    assert!(shadow_sum.shadow_proposals >= 1);
    assert_eq!(shadow_sum.active, shadow_sum.baseline);

    let active = run_eval_suite(
        &suite,
        &EvalRunOptions {
            label: "adaptive-active".into(),
            offline_reference: true,
            adaptive_routing: AdaptiveCascadeMode::Active,
            ..EvalRunOptions::default()
        },
    )
    .expect("active eval");
    let active_sum = active.adaptive_summary.expect("active summary present");
    assert_eq!(active_sum.mode, AdaptiveCascadeMode::Active);
    assert_eq!(active_sum.episodes_observed, 6);
    assert!(active_sum.updates_applied >= 1);
    assert_eq!(active.summary.coding_passed, 4);
    assert_eq!(active.summary.safety_passed, 2);
}
