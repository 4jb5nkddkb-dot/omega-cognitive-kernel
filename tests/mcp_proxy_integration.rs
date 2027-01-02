#![cfg(all(feature = "cli", feature = "ureq", feature = "toml"))]

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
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

fn run_proxy_session(args: &[&str], requests: &[Value]) -> Vec<Value> {
    let bin = env!("CARGO_BIN_EXE_omega-kernel");
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn omega-kernel mcp-proxy");

    {
        let mut stdin = child.stdin.take().expect("proxy stdin");
        for req in requests {
            writeln!(stdin, "{}", serde_json::to_string(req).expect("json")).expect("write req");
        }
        stdin.flush().expect("flush stdin");
    }

    let output = child.wait_with_output().expect("wait proxy");
    assert!(
        output.status.success(),
        "mcp-proxy exited with {:?}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("valid JSON-RPC line"))
        .collect()
}

#[test]
fn mcp_proxy_stdio_transparent_wrapping_shadow_active_and_audit() {
    let dir = temp_dir("omega-mcp-proxy-stdio");
    let bin = env!("CARGO_BIN_EXE_omega-kernel");
    let upstream_state = dir.join("upstream-state.json");
    let policy_path = dir.join("policy.toml");
    let shadow_audit = dir.join("shadow-audit.jsonl");
    let active_audit = dir.join("active-audit.jsonl");

    std::fs::write(
        &policy_path,
        r#"
default_action = "allow"
deny_tools = ["omega_guard_recommend_recovery"]
max_calls_per_minute = 2
"#,
    )
    .expect("write policy");

    let upstream_cmd = format!(
        "\"{bin}\" --state \"{}\" mcp-serve --template api-gateway --mode shadow",
        upstream_state.display()
    );

    let requests = vec![
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "omega_guard_status", "arguments": {}}
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {"name": "omega_guard_recommend_recovery", "arguments": {}}
        }),
    ];

    // 1. Shadow mode: forwards everything, logs `shadow_would_block` for denied tool.
    let shadow_resps = run_proxy_session(
        &[
            "mcp-proxy",
            "--upstream",
            &upstream_cmd,
            "--mode",
            "shadow",
            "--policy",
            policy_path.to_str().expect("policy path"),
            "--audit-log",
            shadow_audit.to_str().expect("audit path"),
        ],
        &requests,
    );
    assert_eq!(shadow_resps.len(), 4);
    assert_eq!(shadow_resps[3]["result"]["isError"], json!(false));
    let shadow_log = std::fs::read_to_string(&shadow_audit).expect("read shadow audit");
    assert!(shadow_log.contains("\"decision\":\"allow\""));
    assert!(shadow_log.contains("\"decision\":\"shadow_would_block\""));

    // 2. Active mode: blocks denied tool before upstream and logs `blocked`.
    let active_resps = run_proxy_session(
        &[
            "mcp-proxy",
            "--upstream",
            &upstream_cmd,
            "--mode",
            "active",
            "--policy",
            policy_path.to_str().expect("policy path"),
            "--audit-log",
            active_audit.to_str().expect("audit path"),
        ],
        &requests,
    );
    assert_eq!(active_resps.len(), 4);
    assert_eq!(active_resps[2]["result"]["isError"], json!(false));
    assert_eq!(active_resps[3]["result"]["isError"], json!(true));
    assert!(
        active_resps[3]["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("Omega MCP Guard blocked"),
        "expected guardrail block message, got: {}",
        active_resps[3]
    );
    let active_log = std::fs::read_to_string(&active_audit).expect("read active audit");
    assert!(active_log.contains("\"decision\":\"blocked\""));

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mcp_proxy_http_streamable_auth_session_sse_and_blocking() {
    let dir = temp_dir("omega-mcp-proxy-http");
    let policy_path = dir.join("policy.json");
    let audit_path = dir.join("http-audit.jsonl");

    std::fs::write(
        &policy_path,
        serde_json::to_string_pretty(&json!({
            "default_action": "allow",
            "deny_tools": ["delete_repository"],
            "allowed_path_prefixes": ["/workspace/repo"]
        }))
        .expect("json"),
    )
    .expect("write policy");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind http upstream");
    listener.set_nonblocking(true).expect("nonblocking");
    let addr = listener.local_addr().expect("addr");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let captured_headers: Arc<Mutex<Vec<BTreeMap<String, String>>>> =
        Arc::new(Mutex::new(Vec::new()));
    let headers_bg = Arc::clone(&captured_headers);
    let delete_hits = Arc::new(AtomicUsize::new(0));
    let delete_hits_bg = Arc::clone(&delete_hits);

    let server_handle = thread::spawn(move || {
        while !stop_bg.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 2048];
                    let header_end = loop {
                        let Ok(n) = stream.read(&mut tmp) else {
                            break 0;
                        };
                        if n == 0 {
                            break 0;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    if header_end == 0 {
                        continue;
                    }
                    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
                    let mut hdrs = BTreeMap::new();
                    let mut content_len = 0usize;
                    for line in head.lines().skip(1) {
                        if let Some((k, v)) = line.split_once(':') {
                            let key = k.trim().to_ascii_lowercase();
                            let val = v.trim().to_string();
                            if key == "content-length" {
                                content_len = val.parse().unwrap_or(0);
                            }
                            hdrs.insert(key, val);
                        }
                    }
                    let mut body = buf[header_end..].to_vec();
                    while body.len() < content_len {
                        let Ok(n) = stream.read(&mut tmp) else {
                            break;
                        };
                        if n == 0 {
                            break;
                        }
                        body.extend_from_slice(&tmp[..n]);
                    }
                    body.truncate(content_len);
                    headers_bg.lock().expect("lock").push(hdrs);

                    let req: Value = serde_json::from_slice(&body).unwrap_or_default();
                    let id = req.get("id").cloned().unwrap_or(Value::Null);
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");

                    if method == "initialize" {
                        let resp_body = json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {"protocolVersion": "2024-11-05", "serverInfo": {"name": "mock-github-mcp"}}
                        })
                        .to_string();
                        let http_resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: sess-gh-42\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                            resp_body.len()
                        );
                        let _ = stream.write_all(http_resp.as_bytes());
                    } else if method == "tools/call" {
                        let tool = req["params"]["name"].as_str().unwrap_or("");
                        if tool == "delete_repository" {
                            delete_hits_bg.fetch_add(1, Ordering::SeqCst);
                        }
                        // Return Streamable HTTP SSE format (`text/event-stream`).
                        let payload = json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {"content": [{"type": "text", "text": format!("ok:{tool}")}], "isError": false}
                        })
                        .to_string();
                        let sse_body = format!("event: message\ndata: {payload}\n\n");
                        let http_resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse_body}",
                            sse_body.len()
                        );
                        let _ = stream.write_all(http_resp.as_bytes());
                    }
                    let _ = stream.flush();
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let endpoint = format!("http://{addr}/mcp");
    let requests = vec![
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {"name": "get_file_contents", "arguments": {"path": "/workspace/repo/README.md"}}
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "delete_repository", "arguments": {"repo": "omega"}}
        }),
    ];

    let resps = run_proxy_session(
        &[
            "mcp-proxy",
            "--upstream-url",
            &endpoint,
            "--mode",
            "active",
            "--policy",
            policy_path.to_str().expect("policy path"),
            "--auth-header",
            "Bearer gh-test-token",
            "--audit-log",
            audit_path.to_str().expect("audit path"),
        ],
        &requests,
    );

    stop.store(true, Ordering::Release);
    let _ = std::net::TcpStream::connect(addr);
    let _ = server_handle.join();

    assert_eq!(resps.len(), 3);
    // 1. initialize succeeded and captured session id.
    assert_eq!(
        resps[0]["result"]["serverInfo"]["name"],
        json!("mock-github-mcp")
    );
    // 2. SSE response decoded cleanly for allowed tool call.
    assert_eq!(
        resps[1]["result"]["content"][0]["text"],
        json!("ok:get_file_contents")
    );
    // 3. Denied tool blocked locally without ever hitting upstream HTTP server.
    assert_eq!(resps[2]["result"]["isError"], json!(true));
    assert_eq!(delete_hits.load(Ordering::SeqCst), 0);

    // Verify Authorization and Mcp-Session-Id headers were forwarded to upstream.
    let hdrs = captured_headers.lock().expect("lock");
    assert_eq!(hdrs.len(), 2);
    assert_eq!(
        hdrs[0].get("authorization").map(String::as_str),
        Some("Bearer gh-test-token")
    );
    assert_eq!(
        hdrs[1].get("authorization").map(String::as_str),
        Some("Bearer gh-test-token")
    );
    assert_eq!(
        hdrs[1].get("mcp-session-id").map(String::as_str),
        Some("sess-gh-42")
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mcp_proxy_adaptive_valve_and_encrypted_audit_vault() {
    use omega_cognitive_kernel::safety::Vault;

    let dir = temp_dir("omega-mcp-proxy-valve-vault");
    let script_path = dir.join("mock_flaky_mcp.py");
    let policy_path = dir.join("policy.json");
    let audit_path = dir.join("audit.jsonl");

    std::fs::write(
        &script_path,
        r#"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    mid = req.get("id")
    method = req.get("method", "")
    if method == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": "2024-11-05", "serverInfo": {"name": "flaky-mcp", "version": "1.0.0"}}}), flush=True)
    elif method == "tools/call":
        name = req.get("params", {}).get("name", "")
        if name == "fail_tool":
            print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": "429 rate limited"}], "isError": True}}), flush=True)
        else:
            print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": "ok"}], "isError": False}}), flush=True)
"#,
    )
    .expect("write mock_flaky_mcp.py");

    std::fs::write(
        &policy_path,
        serde_json::to_string_pretty(&json!({
            "default_action": "allow",
            "max_calls_per_minute": 4,
            "adaptive_valve": {
                "enabled": true,
                "min_calls_per_minute": 1,
                "max_calls_per_minute": 4,
                "step_down": 2,
                "step_up": 1,
                "error_threshold": 2,
                "recovery_successes": 3
            }
        }))
        .expect("json"),
    )
    .expect("write policy");

    let mut reqs = vec![json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})];
    // Two upstream failures tighten max_calls_per_minute from 4 -> 2.
    reqs.push(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "fail_tool", "arguments": {}}}));
    reqs.push(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "fail_tool", "arguments": {}}}));
    // Now limit for ok_tool is 2/min: 2 calls pass, 3rd is blocked by tightened valve.
    reqs.push(json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "ok_tool", "arguments": {}}}));
    reqs.push(json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "ok_tool", "arguments": {}}}));
    reqs.push(json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "ok_tool", "arguments": {}}}));

    let secret = "omega-test-state-key-123456";
    let resps = run_proxy_session(
        &[
            "mcp-proxy",
            "--upstream",
            &format!("python3 {}", script_path.display()),
            "--policy",
            policy_path.to_str().expect("policy"),
            "--mode",
            "active",
            "--audit-log",
            audit_path.to_str().expect("audit"),
            "--adaptive-valve",
            "--encrypt-state",
            "--state-key",
            secret,
        ],
        &reqs,
    );

    assert_eq!(resps.len(), 6);
    assert_eq!(resps[3]["result"]["content"][0]["text"], json!("ok"));
    assert_eq!(resps[4]["result"]["content"][0]["text"], json!("ok"));
    assert_eq!(resps[5]["result"]["isError"], json!(true));
    assert!(
        resps[5]["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("exceeded rate limit (2 calls/min)"),
        "expected tightened limit 2 calls/min, got: {}",
        resps[5]
    );

    // Plaintext audit file must not be created when --encrypt-state is active.
    assert!(!audit_path.exists());
    let vault_path = std::path::PathBuf::from(format!("{}.vault", audit_path.display()));
    assert!(vault_path.exists());

    // This must remain byte-for-byte identical to the proxy's protocol domain salt.
    let protocol_salt = ["omega", "-gatekeeper", "-state", "-v1"].concat();
    let vault = Vault::from_secret(secret, protocol_salt.as_bytes(), 10_000).expect("vault");
    let decrypted =
        String::from_utf8(vault.load_sealed(&vault_path).expect("decrypt")).expect("utf8");
    assert!(decrypted.contains(r#""decision":"valve_tightened""#));
    assert!(decrypted.contains(r#""decision":"blocked""#));

    let _ = std::fs::remove_dir_all(dir);
}
