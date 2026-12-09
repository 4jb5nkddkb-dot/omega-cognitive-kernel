#![cfg(feature = "cli")]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

fn temp_dir(prefix: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn http_request(addr: &str, raw_req: &str) -> String {
    let mut stream = TcpStream::connect(addr).expect("connect mcp-view");
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("timeout");
    stream.write_all(raw_req.as_bytes()).expect("write req");
    let mut resp = String::new();
    let _ = stream.read_to_string(&mut resp);
    resp
}

#[test]
fn mcp_view_serves_read_only_summary_api_html_and_rejects_writes() {
    let dir = temp_dir("omega-mcp-view");
    let audit_dir = dir.join("audits");
    let policy_dir = dir.join("policies");
    std::fs::create_dir_all(&audit_dir).expect("mkdir audits");

    let bin = env!("CARGO_BIN_EXE_omega-kernel");

    // Seed a managed policy so it shows up in the unified view.
    let pol_file = dir.join("fs.json");
    std::fs::write(
        &pol_file,
        r#"{"default_action":"allow","deny_tools":["delete_*"]}"#,
    )
    .expect("write pol");
    let imp = Command::new(bin)
        .args([
            "mcp-policy",
            "import",
            "--name",
            "fs-guard",
            "--file",
            pol_file.to_str().expect("pol"),
            "--policy-dir",
            policy_dir.to_str().expect("pdir"),
        ])
        .output()
        .expect("import");
    assert!(imp.status.success());

    // Seed audit logs from 2 different MCP servers.
    std::fs::write(
        audit_dir.join("filesystem-audit.jsonl"),
        format!(
            "{}\n",
            json!({
                "ts_ms": 1000,
                "team": "core",
                "project": "docs",
                "env": "prod",
                "mode": "active",
                "tool": "read_file",
                "decision": "allow",
                "scope": null,
                "reason": null,
                "duration_ms": 2,
                "caller_subject": "alice",
                "auth_method": "api_key"
            })
        ),
    )
    .expect("write fs audit");
    std::fs::write(
        audit_dir.join("github-audit.jsonl"),
        format!(
            "{}\n",
            json!({
                "ts_ms": 2000,
                "team": "core",
                "project": "docs",
                "env": "prod",
                "mode": "active",
                "tool": "delete_repository",
                "decision": "blocked",
                "scope": "gh",
                "reason": "blocked by deny_tools",
                "duration_ms": 1,
                "caller_subject": "bob",
                "auth_method": "oidc_jwt"
            })
        ),
    )
    .expect("write gh audit");

    // 1. Verify --once-json CLI mode.
    let once_out = Command::new(bin)
        .args([
            "mcp-view",
            "--audit-dir",
            audit_dir.to_str().expect("adir"),
            "--policy-dir",
            policy_dir.to_str().expect("pdir"),
            "--once-json",
        ])
        .output()
        .expect("once-json");
    assert!(once_out.status.success());
    let summary: Value =
        serde_json::from_slice(&once_out.stdout).expect("valid UnifiedSummary JSON");
    assert_eq!(summary["read_only"], json!(true));
    assert_eq!(summary["total_calls"], json!(2));
    assert_eq!(summary["allowed_calls"], json!(1));
    assert_eq!(summary["blocked_calls"], json!(1));
    assert_eq!(summary["policies"][0]["name"], json!("fs-guard"));
    assert_eq!(summary["policies"][0]["active_version"], json!(1));

    // 2. Verify --html-out static summary export.
    let html_file = dir.join("summary.html");
    let html_cmd = Command::new(bin)
        .args([
            "mcp-view",
            "--audit-dir",
            audit_dir.to_str().expect("adir"),
            "--policy-dir",
            policy_dir.to_str().expect("pdir"),
            "--html-out",
            html_file.to_str().expect("html"),
        ])
        .output()
        .expect("html-out");
    assert!(html_cmd.status.success());
    let html_text = std::fs::read_to_string(&html_file).expect("read html");
    assert!(html_text.contains("Omega Gatekeeper — Unified Control Plane"));
    assert!(html_text.contains("delete_repository"));

    // 3. Start live read-only HTTP server on an ephemeral port.
    let probe = TcpListener::bind("127.0.0.1:0").expect("bind probe");
    let addr = probe.local_addr().expect("addr").to_string();
    drop(probe);

    let mut srv = Command::new(bin)
        .args([
            "mcp-view",
            "--audit-dir",
            audit_dir.to_str().expect("adir"),
            "--policy-dir",
            policy_dir.to_str().expect("pdir"),
            "--listen",
            &addr,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn mcp-view");

    // Wait briefly until port accepts connections.
    for _ in 0..30 {
        if TcpStream::connect(&addr).is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }

    let api_resp = http_request(
        &addr,
        "GET /api/v1/summary HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    );
    assert!(api_resp.starts_with("HTTP/1.1 200 OK"), "{api_resp}");
    assert!(api_resp.contains("\"total_calls\": 2"));

    let page_resp = http_request(
        &addr,
        "GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    );
    assert!(page_resp.starts_with("HTTP/1.1 200 OK"), "{page_resp}");
    assert!(page_resp.contains("Omega Gatekeeper — Unified Control Plane"));

    // Read-only guarantee: POST must be rejected with 405 Method Not Allowed.
    let post_resp = http_request(
        &addr,
        "POST /api/v1/summary HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
    );
    assert!(
        post_resp.starts_with("HTTP/1.1 405 Method Not Allowed"),
        "POST must be rejected on read-only control plane: {post_resp}"
    );

    let _ = srv.kill();
    let _ = srv.wait();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mcp_view_aggregates_adaptive_valve_events_and_guard_scopes() {
    let dir = temp_dir("omega-mcp-view-valve");
    let audit_file = dir.join("proxy-audit.jsonl");
    let state_dir = dir.join("state");
    std::fs::create_dir_all(&state_dir).expect("mkdir state");

    std::fs::write(
        &audit_file,
        format!(
            "{}\n",
            json!({
                "ts_ms": 3000,
                "team": "default",
                "project": "default",
                "env": "dev",
                "mode": "active",
                "tool": "__adaptive_valve__",
                "decision": "valve_tightened",
                "scope": null,
                "reason": "adaptive valve tightened max_calls_per_minute from 60 to 55",
                "duration_ms": 0,
                "caller_subject": null,
                "auth_method": null
            })
        ),
    )
    .expect("write audit");

    std::fs::write(
        state_dir.join("api-gateway.json"),
        serde_json::to_string(&json!({
            "mode": "active",
            "version": 3,
            "confirmed_policy": {"max_concurrency": 4.0}
        }))
        .expect("json"),
    )
    .expect("write scope json");

    let bin = env!("CARGO_BIN_EXE_omega-kernel");
    let out = Command::new(bin)
        .args([
            "mcp-view",
            "--audit-log",
            audit_file.to_str().expect("audit"),
            "--state-dir",
            state_dir.to_str().expect("state"),
            "--once-json",
        ])
        .output()
        .expect("run mcp-view");
    assert!(out.status.success());
    let summary: Value = serde_json::from_slice(&out.stdout).expect("parse json");
    assert_eq!(summary["valve_adjustments"], json!(1));
    assert_eq!(summary["upstream_error_calls"], json!(0));
    assert_eq!(summary["valve_events"].as_array().map(Vec::len), Some(1));
    assert_eq!(summary["guard_scopes"][0]["scope"], json!("api-gateway"));
    assert_eq!(summary["guard_scopes"][0]["version"], json!(3));

    let _ = std::fs::remove_dir_all(dir);
}
