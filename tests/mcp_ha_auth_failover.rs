#![cfg(all(feature = "cli", feature = "ureq", feature = "toml"))]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use omega_cognitive_kernel::ha::DEFAULT_LEASE_TTL;
use omega_cognitive_kernel::safety::crypto::{hmac_sha256, sha256};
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

fn hex_sha256(input: &[u8]) -> String {
    let digest = sha256(input);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn encode_base64url(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        }
    }
    out
}

fn sign_hs256_jwt(claims: &Value, secret: &str) -> String {
    let header_b64 = encode_base64url(br#"{"alg":"HS256","typ":"JWT"}"#);
    let payload_b64 = encode_base64url(&serde_json::to_vec(claims).expect("claims"));
    let signing_input = format!("{header_b64}.{payload_b64}");
    let sig = hmac_sha256(secret.as_bytes(), signing_input.as_bytes());
    format!("{signing_input}.{}", encode_base64url(&sig))
}

#[test]
fn mcp_proxy_enforces_api_key_oidc_and_write_ahead_durable_audit() {
    let dir = temp_dir("omega-mcp-auth-wal");
    let bin = env!("CARGO_BIN_EXE_omega-kernel");
    let upstream_state = dir.join("upstream.json");
    let auth_path = dir.join("auth.json");
    let audit_path = dir.join("durable-audit.jsonl");

    let api_key = "omega-prod-api-key-999";
    let oidc_secret = "omega-oidc-hs256-secret";

    std::fs::write(
        &auth_path,
        serde_json::to_string_pretty(&json!({
            "require_auth": true,
            "api_keys": [{
                "subject": "svc-payments",
                "key_sha256": hex_sha256(api_key.as_bytes()),
                "team": "payments",
                "project": "gateway",
                "env": "prod"
            }],
            "oidc": {
                "issuer": "https://idp.omega.local",
                "audience": "omega-mcp-guard",
                "hs256_secret": oidc_secret
            }
        }))
        .expect("auth json"),
    )
    .expect("write auth config");

    let exp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_secs()
        + 3600;
    let jwt = sign_hs256_jwt(
        &json!({
            "iss": "https://idp.omega.local",
            "aud": "omega-mcp-guard",
            "sub": "alice@omega.local",
            "exp": exp
        }),
        oidc_secret,
    );

    let upstream_cmd = format!(
        "\"{bin}\" --state \"{}\" mcp-serve --template api-gateway --mode shadow",
        upstream_state.display()
    );

    let requests = vec![
        // 1. Unauthenticated -> rejected (-32001) + audited as auth_denied
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": "omega_guard_status", "arguments": {}}
        }),
        // 2. Valid API Key -> allowed + caller_subject="svc-payments", team="payments"
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "omega_guard_status",
                "arguments": {},
                "_meta": {"api_key": api_key}
            }
        }),
        // 3. Valid OIDC JWT -> allowed + caller_subject="alice@omega.local"
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "omega_guard_status",
                "arguments": {},
                "_meta": {"authorization": format!("Bearer {jwt}")}
            }
        }),
    ];

    let mut child = Command::new(bin)
        .args([
            "mcp-proxy",
            "--upstream",
            &upstream_cmd,
            "--mode",
            "active",
            "--auth-config",
            auth_path.to_str().expect("auth path"),
            "--audit-log",
            audit_path.to_str().expect("audit path"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn proxy");
    {
        let mut stdin = child.stdin.take().expect("stdin");
        for req in &requests {
            writeln!(stdin, "{}", serde_json::to_string(req).expect("json")).expect("write");
        }
        stdin.flush().expect("flush");
    }
    let out = child.wait_with_output().expect("wait");
    assert!(out.status.success());

    let resps: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("json"))
        .collect();
    assert_eq!(resps.len(), 3);
    assert_eq!(resps[0]["error"]["code"], json!(-32001));
    assert_eq!(resps[1]["result"]["isError"], json!(false));
    assert_eq!(resps[2]["result"]["isError"], json!(false));

    let audit_records: Vec<Value> = std::fs::read_to_string(&audit_path)
        .expect("read audit")
        .lines()
        .map(|l| serde_json::from_str(l).expect("json"))
        .collect();
    assert_eq!(audit_records.len(), 3);
    assert_eq!(audit_records[0]["decision"], json!("auth_denied"));
    assert_eq!(audit_records[1]["decision"], json!("allow"));
    assert_eq!(audit_records[1]["caller_subject"], json!("svc-payments"));
    assert_eq!(audit_records[1]["auth_method"], json!("api_key"));
    assert_eq!(audit_records[1]["team"], json!("payments"));
    assert_eq!(
        audit_records[2]["caller_subject"],
        json!("alice@omega.local")
    );
    assert_eq!(audit_records[2]["auth_method"], json!("oidc_jwt"));

    // 4. Write-ahead durable audit fail-closed check:
    //    Pointing --audit-log to an existing directory forces write_durable_audit_entry to fail,
    //    and mcp-proxy MUST NOT return the tool result when audit persistence fails.
    let bad_audit_dir = dir.join("unwritable-audit-dir");
    std::fs::create_dir_all(&bad_audit_dir).expect("mkdir");
    let mut bad_child = Command::new(bin)
        .args([
            "mcp-proxy",
            "--upstream",
            &upstream_cmd,
            "--mode",
            "active",
            "--api-key",
            api_key,
            "--audit-log",
            bad_audit_dir.to_str().expect("bad audit"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn bad proxy");
    {
        let mut stdin = bad_child.stdin.take().expect("stdin");
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": {
                    "name": "omega_guard_status",
                    "arguments": {},
                    "_meta": {"api_key": api_key}
                }
            })
        )
        .expect("write");
        stdin.flush().expect("flush");
    }
    let bad_out = bad_child.wait_with_output().expect("wait");
    assert!(bad_out.status.success());
    let bad_resp: Value =
        serde_json::from_str(String::from_utf8_lossy(&bad_out.stdout).trim()).expect("json");
    assert!(
        bad_resp["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("durable audit write failed"),
        "expected fail-closed durable audit error, got: {bad_resp}"
    );

    let _ = std::fs::remove_dir_all(dir);
}

// ---------------------------------------------------------------------------
// Minimal local stateful etcd v3 fixture for multi-instance HA failover test
// ---------------------------------------------------------------------------

#[derive(Default)]
struct MiniEtcdState {
    next_lease_id: i64,
    revision: u64,
    leases: BTreeMap<i64, Instant>,
    kv: BTreeMap<String, (String, i64, u64, u64)>,
}

impl MiniEtcdState {
    fn expire(&mut self) {
        let now = Instant::now();
        let expired: Vec<i64> = self
            .leases
            .iter()
            .filter(|(_, exp)| **exp <= now)
            .map(|(id, _)| *id)
            .collect();
        for lid in expired {
            self.leases.remove(&lid);
            self.kv.retain(|_, (_, l, _, _)| *l != lid);
        }
    }
}

fn spawn_mini_etcd() -> (String, Arc<AtomicBool>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mini etcd");
    listener.set_nonblocking(true).expect("nonblocking");
    let endpoint = format!("http://{}", listener.local_addr().expect("addr"));
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let state = Arc::new(Mutex::new(MiniEtcdState {
        next_lease_id: 100,
        revision: 1,
        ..MiniEtcdState::default()
    }));

    let handle = thread::spawn(move || {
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
                    let path = head
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("")
                        .to_string();
                    let mut content_len = 0usize;
                    for line in head.lines().skip(1) {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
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
                    let req: Value = serde_json::from_slice(&body).unwrap_or_default();

                    let mut st = state.lock().expect("lock etcd");
                    st.expire();
                    let resp_json = match path.as_str() {
                        "/v3/lease/grant" => {
                            let ttl_secs = req["TTL"]
                                .as_i64()
                                .or_else(|| req["TTL"].as_str().and_then(|s| s.parse().ok()))
                                .unwrap_or(2)
                                .max(1) as u64;
                            st.next_lease_id += 1;
                            let lid = st.next_lease_id;
                            st.leases
                                .insert(lid, Instant::now() + Duration::from_secs(ttl_secs));
                            json!({"header":{"revision": st.revision.to_string()},"ID": lid.to_string(),"TTL": ttl_secs.to_string()})
                        }
                        "/v3/lease/keepalive" => {
                            let lid = req["ID"]
                                .as_str()
                                .and_then(|s| s.parse::<i64>().ok())
                                .unwrap_or(0);
                            let ttl = if let Some(exp) = st.leases.get_mut(&lid) {
                                *exp = Instant::now() + Duration::from_secs(2);
                                2
                            } else {
                                0
                            };
                            json!({"result":{"ID": lid.to_string(),"TTL": ttl.to_string()}})
                        }
                        "/v3/lease/revoke" => {
                            let lid = req["ID"]
                                .as_str()
                                .and_then(|s| s.parse::<i64>().ok())
                                .unwrap_or(0);
                            st.leases.remove(&lid);
                            st.kv.retain(|_, (_, l, _, _)| *l != lid);
                            json!({"header":{"revision": st.revision.to_string()}})
                        }
                        "/v3/kv/txn" => {
                            let key_b64 =
                                req["compare"][0]["key"].as_str().unwrap_or("").to_string();
                            let free = !st.kv.contains_key(&key_b64);
                            if free {
                                let put = &req["success"][0]["request_put"];
                                let val_b64 = put["value"].as_str().unwrap_or("").to_string();
                                let lid = put["lease"]
                                    .as_str()
                                    .and_then(|s| s.parse::<i64>().ok())
                                    .unwrap_or(0);
                                st.revision += 1;
                                let rev = st.revision;
                                st.kv.insert(key_b64, (val_b64, lid, rev, rev));
                                json!({"header":{"revision": rev.to_string()},"succeeded": true})
                            } else {
                                json!({"header":{"revision": st.revision.to_string()},"succeeded": false})
                            }
                        }
                        "/v3/kv/range" => {
                            let key_b64 = req["key"].as_str().unwrap_or("");
                            if let Some((v, l, cr, mr)) = st.kv.get(key_b64) {
                                json!({
                                    "header":{"revision": st.revision.to_string()},
                                    "kvs":[{"key": key_b64,"value": v,"create_revision": cr.to_string(),"mod_revision": mr.to_string(),"lease": l.to_string()}]
                                })
                            } else {
                                json!({"header":{"revision": st.revision.to_string()},"kvs":[]})
                            }
                        }
                        _ => json!({"error": "not found"}),
                    };
                    let body_str = resp_json.to_string();
                    let http = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_str}",
                        body_str.len()
                    );
                    let _ = stream.write_all(http.as_bytes());
                    let _ = stream.flush();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    (endpoint, stop, handle)
}

fn spawn_ha_mcp_serve(
    bin: &str,
    state_dir: &std::path::Path,
    endpoint: &str,
    holder: &str,
    ttl_secs: u64,
) -> (
    Child,
    std::process::ChildStdin,
    BufReader<std::process::ChildStdout>,
) {
    let mut child = Command::new(bin)
        .args([
            "mcp-serve",
            "--state-dir",
            state_dir.to_str().expect("state dir"),
            "--template",
            "api-gateway",
            "--mode",
            "active",
            "--lease-backend",
            "etcd",
            "--lease-endpoint",
            endpoint,
            "--lease-key",
            "omega/mcp-guard/ha-test",
            "--lease-holder",
            holder,
            "--lease-ttl-secs",
            &ttl_secs.to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ha mcp-serve");
    let stdin = child.stdin.take().expect("stdin");
    let stdout = BufReader::new(child.stdout.take().expect("stdout"));
    (child, stdin, stdout)
}

fn send_rpc(
    stdin: &mut std::process::ChildStdin,
    stdout: &mut BufReader<std::process::ChildStdout>,
    req: &Value,
) -> Value {
    writeln!(stdin, "{}", serde_json::to_string(req).expect("json")).expect("write");
    stdin.flush().expect("flush");
    let mut line = String::new();
    stdout.read_line(&mut line).expect("read");
    serde_json::from_str(line.trim()).expect("json rpc response")
}

#[test]
fn mcp_serve_multi_instance_ha_failover_within_bound_n_and_shared_state() {
    // Verify the v1.13.0 failover bound formula on default TTL = 15s -> N = 30s.
    let ttl_secs = DEFAULT_LEASE_TTL.as_secs();
    assert_eq!(ttl_secs, 15);
    let n_bound_secs = (ttl_secs * 2).max(ttl_secs + 10).min(30);
    assert_eq!(n_bound_secs, 30);

    let dir = temp_dir("omega-mcp-ha-failover");
    let bin = env!("CARGO_BIN_EXE_omega-kernel");
    let (endpoint, stop_etcd, etcd_handle) = spawn_mini_etcd();

    // Use 1s lease TTL in integration test so failover completes well within N=30s without slowing CI.
    let (mut primary, mut p_in, mut p_out) =
        spawn_ha_mcp_serve(bin, &dir, &endpoint, "primary-node", 1);

    // 1. Primary acquires leadership, registers `ha_route`, and commits a parameter update.
    let reg = send_rpc(
        &mut p_in,
        &mut p_out,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "omega_guard_register_scope",
                "arguments": {
                    "scope": "ha_route",
                    "mode": "active",
                    "baseline_params": {"max_concurrency": 4.0},
                    "bounds": {"max_concurrency": {"min": 1.0, "max": 16.0, "max_step_delta": 2.0}}
                }
            }
        }),
    );
    assert_eq!(reg["result"]["isError"], json!(false));

    let prop = send_rpc(
        &mut p_in,
        &mut p_out,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "omega_guard_propose",
                "arguments": {
                    "scope": "ha_route",
                    "candidate_params": {"max_concurrency": 6.0}
                }
            }
        }),
    );
    assert_eq!(prop["result"]["isError"], json!(false));
    let prop_json: Value = serde_json::from_str(
        prop["result"]["content"][0]["text"]
            .as_str()
            .expect("prop text"),
    )
    .expect("prop json");
    let prop_id = prop_json["proposal_id"].as_str().expect("prop_id");
    let settle1 = send_rpc(
        &mut p_in,
        &mut p_out,
        &json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "tools/call",
            "params": {
                "name": "omega_guard_record_outcome",
                "arguments": {"scope": "ha_route", "proposal_id": prop_id, "reward": 1.0}
            }
        }),
    );
    assert_eq!(settle1["result"]["isError"], json!(false));

    // 2. Spawn Standby sharing the same --state-dir while Primary still holds the lease.
    let (mut standby, mut s_in, mut s_out) =
        spawn_ha_mcp_serve(bin, &dir, &endpoint, "standby-node", 1);

    // 3. Fault injection: kill Primary abruptly (SIGKILL) and measure failover latency <= N.
    let failover_start = Instant::now();
    primary.kill().expect("kill primary");
    let _ = primary.wait();

    // Wait just past the 1s lease TTL, then Standby reconciles, loads shared `ha_route` state, and commits 6 -> 8.
    thread::sleep(Duration::from_millis(1200));
    let standby_reg = send_rpc(
        &mut s_in,
        &mut s_out,
        &json!({
            "jsonrpc": "2.0",
            "id": 30,
            "method": "tools/call",
            "params": {
                "name": "omega_guard_register_scope",
                "arguments": {
                    "scope": "ha_route",
                    "mode": "active",
                    "baseline_params": {"max_concurrency": 4.0},
                    "bounds": {"max_concurrency": {"min": 1.0, "max": 16.0, "max_step_delta": 2.0}}
                }
            }
        }),
    );
    assert_eq!(
        standby_reg["result"]["isError"],
        json!(false),
        "standby register/load failed: {standby_reg}"
    );
    let takeover = send_rpc(
        &mut s_in,
        &mut s_out,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "omega_guard_propose",
                "arguments": {
                    "scope": "ha_route",
                    "candidate_params": {"max_concurrency": 8.0}
                }
            }
        }),
    );
    let failover_elapsed = failover_start.elapsed();
    assert_eq!(
        takeover["result"]["isError"],
        json!(false),
        "standby must take over shared ha_route state after primary kill: {takeover}"
    );
    assert!(
        failover_elapsed < Duration::from_secs(n_bound_secs),
        "failover took {failover_elapsed:?}, exceeding N={n_bound_secs}s"
    );

    let takeover_json: Value = serde_json::from_str(
        takeover["result"]["content"][0]["text"]
            .as_str()
            .expect("takeover text"),
    )
    .expect("takeover json");
    assert_eq!(
        takeover_json["applied"],
        json!(true),
        "takeover must apply 8.0: {takeover_json}"
    );
    let takeover_id = takeover_json["proposal_id"].as_str().expect("takeover_id");
    let settle2 = send_rpc(
        &mut s_in,
        &mut s_out,
        &json!({
            "jsonrpc": "2.0",
            "id": 31,
            "method": "tools/call",
            "params": {
                "name": "omega_guard_record_outcome",
                "arguments": {"scope": "ha_route", "proposal_id": takeover_id, "reward": 1.0}
            }
        }),
    );
    assert_eq!(settle2["result"]["isError"], json!(false));

    let status = send_rpc(
        &mut s_in,
        &mut s_out,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "omega_guard_status",
                "arguments": {"scope": "ha_route"}
            }
        }),
    );
    let status_json: Value = serde_json::from_str(
        status["result"]["content"][0]["text"]
            .as_str()
            .expect("text"),
    )
    .expect("json");
    assert_eq!(
        status_json["confirmed_policy"]["params"]["max_concurrency"],
        json!(8.0)
    );

    let _ = standby.kill();
    let _ = standby.wait();
    stop_etcd.store(true, Ordering::Release);
    let _ = std::net::TcpStream::connect(endpoint.trim_start_matches("http://"));
    let _ = etcd_handle.join();
    let _ = std::fs::remove_dir_all(dir);
}
