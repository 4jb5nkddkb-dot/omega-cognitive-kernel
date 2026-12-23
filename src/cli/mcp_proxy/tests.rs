use super::*;

#[test]
fn policy_engine_enforces_tool_deny_path_traversal_and_rate_limits() {
    let mut policy = McpProxyPolicy {
        deny_tools: vec!["delete_*".to_string()],
        allowed_path_prefixes: vec!["/tmp/safe".to_string()],
        max_calls_per_minute: Some(2),
        ..McpProxyPolicy::default()
    };
    policy.scopes.insert(
        "fs-write".to_string(),
        ScopePolicy {
            tools: vec!["write_file".to_string()],
            deny_tools: Vec::new(),
            allowed_path_prefixes: vec!["/tmp/safe/writable".to_string()],
            max_calls_per_minute: Some(1),
        },
    );
    let mut engine = ProxyPolicyEngine::new(policy);
    let now = Instant::now();

    // Denied by prefix glob.
    let v = engine.evaluate_tool_call("delete_file", None, now);
    assert!(!v.allowed);

    // Path traversal out of /tmp/safe must be caught.
    let v = engine.evaluate_tool_call(
        "read_file",
        Some(&json!({"path": "/tmp/safe/../etc/passwd"})),
        now,
    );
    assert!(!v.allowed);

    // Valid path allowed up to rate limit (2/min), 3rd blocked.
    let ok1 = engine.evaluate_tool_call(
        "read_file",
        Some(&json!({"path": "/tmp/safe/readme.md"})),
        now,
    );
    let ok2 = engine.evaluate_tool_call(
        "read_file",
        Some(&json!({"path": "/tmp/safe/notes.txt"})),
        now,
    );
    let blocked3 = engine.evaluate_tool_call(
        "read_file",
        Some(&json!({"path": "/tmp/safe/third.txt"})),
        now,
    );
    assert!(ok1.allowed && ok2.allowed);
    assert!(!blocked3.allowed);

    // Scope-specific tighter path & rate limit.
    let scope_bad = engine.evaluate_tool_call(
        "write_file",
        Some(&json!({"path": "/tmp/safe/readonly.txt"})),
        now,
    );
    assert!(!scope_bad.allowed);
    assert_eq!(scope_bad.scope.as_deref(), Some("fs-write"));

    let scope_ok = engine.evaluate_tool_call(
        "write_file",
        Some(&json!({"path": "/tmp/safe/writable/out.txt"})),
        now,
    );
    assert!(scope_ok.allowed);
    let scope_rate_blocked = engine.evaluate_tool_call(
        "write_file",
        Some(&json!({"path": "/tmp/safe/writable/out2.txt"})),
        now,
    );
    assert!(!scope_rate_blocked.allowed);
}

#[test]
fn split_command_line_handles_quotes() {
    let parts =
        split_command_line(r#"npx -y @modelcontextprotocol/server-filesystem "/tmp/my dir""#)
            .expect("split");
    assert_eq!(
        parts,
        vec![
            "npx",
            "-y",
            "@modelcontextprotocol/server-filesystem",
            "/tmp/my dir"
        ]
    );
}

#[cfg(feature = "ureq")]
#[test]
fn parse_sse_extracts_jsonrpc_data_event() {
    let sse = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"ok\":true}}\n\n";
    let val = parse_sse_jsonrpc_response(sse)
        .expect("parse sse")
        .expect("json");
    assert_eq!(val["result"]["ok"], json!(true));
}

#[test]
fn adaptive_valve_tightens_recovers_and_resets_cleanly() {
    let policy = McpProxyPolicy {
        max_calls_per_minute: Some(10),
        adaptive_valve: AdaptiveValvePolicy {
            enabled: true,
            min_calls_per_minute: 2,
            max_calls_per_minute: 10,
            step_down: 4,
            step_up: 2,
            error_threshold: 2,
            recovery_successes: 3,
        },
        ..McpProxyPolicy::default()
    };
    let mut engine = ProxyPolicyEngine::new(policy);
    assert_eq!(engine.effective_max_calls_per_minute(), Some(10));

    // Shadow mode does not mutate effective limit.
    assert!(engine
        .record_upstream_outcome(false, ProxyMode::Shadow)
        .is_none());
    let shadow_evt = engine
        .record_upstream_outcome(false, ProxyMode::Shadow)
        .expect("shadow event");
    assert_eq!(shadow_evt.0, "shadow_valve_would_tighten");
    assert_eq!(engine.effective_max_calls_per_minute(), Some(10));

    // Active mode tightens 10 -> 6 after 2 errors.
    assert!(engine
        .record_upstream_outcome(false, ProxyMode::Active)
        .is_none());
    let active_evt = engine
        .record_upstream_outcome(false, ProxyMode::Active)
        .expect("tighten event");
    assert_eq!(active_evt.0, "valve_tightened");
    assert_eq!(engine.effective_max_calls_per_minute(), Some(6));

    // 3 clean successes recover 6 -> 8.
    assert!(engine
        .record_upstream_outcome(true, ProxyMode::Active)
        .is_none());
    assert!(engine
        .record_upstream_outcome(true, ProxyMode::Active)
        .is_none());
    let rec_evt = engine
        .record_upstream_outcome(true, ProxyMode::Active)
        .expect("recovery event");
    assert_eq!(rec_evt.0, "valve_recovered");
    assert_eq!(engine.effective_max_calls_per_minute(), Some(8));

    // Reset restores baseline 10.
    let reset_msg = engine.reset_adaptive_valve().expect("reset");
    assert!(reset_msg.contains("10"));
    assert_eq!(engine.effective_max_calls_per_minute(), Some(10));
}

#[test]
fn policy_engine_blocks_relative_parent_traversal_nested_paths_and_nul_bytes() {
    let policy = McpProxyPolicy {
        allowed_path_prefixes: vec!["workspace".to_string()],
        ..McpProxyPolicy::default()
    };
    let mut engine = ProxyPolicyEngine::new(policy);
    let now = Instant::now();

    // Leading `..` must never be silently stripped into `workspace/secret`.
    let rel_escape = engine.evaluate_tool_call(
        "read_file",
        Some(&json!({"path": "../../../workspace/secret"})),
        now,
    );
    assert!(!rel_escape.allowed);

    // Nested path fields inside arrays/objects must be inspected.
    let nested_escape = engine.evaluate_tool_call(
        "batch_edit",
        Some(&json!({"edits": [{"path": "/etc/passwd"}]})),
        now,
    );
    assert!(!nested_escape.allowed);

    // NUL byte must fail closed.
    let nul_escape = engine.evaluate_tool_call(
        "read_file",
        Some(&json!({"path": "workspace/ok\0.txt"})),
        now,
    );
    assert!(!nul_escape.allowed);

    // Backslash traversal must fail closed across platforms.
    let backslash_escape = engine.evaluate_tool_call(
        "read_file",
        Some(&json!({"path": "workspace/..\\..\\etc\\passwd"})),
        now,
    );
    assert!(!backslash_escape.allowed);

    // Excessively deep JSON arguments must fail closed rather than silently skipping checks.
    let mut deep = json!({"path": "/etc/passwd"});
    for _ in 0..20 {
        deep = json!({"nested": deep});
    }
    let deep_escape = engine.evaluate_tool_call("read_file", Some(&deep), now);
    assert!(!deep_escape.allowed);

    // Valid relative path inside workspace passes.
    let ok = engine.evaluate_tool_call(
        "read_file",
        Some(&json!({"edits": [{"path": "workspace/src/main.rs"}]})),
        now,
    );
    assert!(ok.allowed);
}

#[cfg(feature = "ureq")]
#[test]
fn proxy_rejects_jsonrpc_batch_and_non_object_requests_fail_closed() {
    let mut server = McpProxyServer {
        mode: ProxyMode::Active,
        tenant: TenantContext::default(),
        tenant_quota_override: None,
        engine: ProxyPolicyEngine::new(McpProxyPolicy::default()),
        upstream: UpstreamTransport::new_http(
            "http://127.0.0.1:1/unreachable".into(),
            None,
            std::collections::BTreeMap::new(),
        )
        .expect("http transport"),
        audit_log: None,
        metrics_out: None,
        metrics: McpProxyMetrics::default(),
        auth: AuthConfig::default(),
        session_identity: None,
        state_vault: None,
        encrypted_audit_buf: String::new(),
    };

    let batch = json!([
        {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "delete_repo", "arguments": {}}}
    ]);
    let resp = server.handle_request(&batch).expect("error response");
    assert_eq!(resp["error"]["code"], json!(-32600));
    assert!(resp["error"]["message"]
        .as_str()
        .unwrap_or("")
        .contains("batch"));

    let scalar = json!(42);
    let resp2 = server.handle_request(&scalar).expect("error response");
    assert_eq!(resp2["error"]["code"], json!(-32600));
}
