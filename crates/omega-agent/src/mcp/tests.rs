use super::*;
use crate::memory::{HashedNgramEmbedder, DEFAULT_EMBEDDING_DIM};
use crate::orchestrator::{PipelineStep, ToolPipeline};
use std::fs;
#[cfg(feature = "http-llm")]
use std::io::{Read, Write};

#[test]
fn mcp_policy_defaults_fail_closed_and_respects_overrides_and_denials() {
    let read_hinted = McpDiscoveredTool {
        name: "fetch_issue".into(),
        description: "Fetch issue details".into(),
        input_schema: default_object_schema(),
        annotations: McpToolAnnotations {
            read_only_hint: Some(true),
            ..Default::default()
        },
    };
    let destructive_hinted = McpDiscoveredTool {
        name: "delete_repo".into(),
        description: "Delete a repository".into(),
        input_schema: default_object_schema(),
        annotations: McpToolAnnotations {
            read_only_hint: Some(true), // contradictory hint must still fail closed!
            destructive_hint: Some(true),
            ..Default::default()
        },
    };

    // Strict default policy ignores untrusted readOnlyHint -> Destructive!
    let strict = McpToolPolicy::fail_closed();
    assert_eq!(
        strict.classify(&read_hinted),
        Some(ActionRiskTier::Destructive)
    );
    assert_eq!(
        strict.classify(&destructive_hinted),
        Some(ActionRiskTier::Destructive)
    );

    // Opt-in trust_read_only_hint promotes clean readOnlyHint tools, but destructiveHint still fails closed.
    let hinted = McpToolPolicy::fail_closed().with_trust_read_only_hint(true);
    assert_eq!(hinted.classify(&read_hinted), Some(ActionRiskTier::Read));
    assert_eq!(
        hinted.classify(&destructive_hinted),
        Some(ActionRiskTier::Destructive)
    );

    // Explicit allowlist & blocklist override cleanly.
    let custom = McpToolPolicy::fail_closed()
        .with_tool_tier("fetch_issue", ActionRiskTier::Read)
        .deny_tool("delete_repo");
    assert_eq!(custom.classify(&read_hinted), Some(ActionRiskTier::Read));
    assert_eq!(custom.classify(&destructive_hinted), None);
}

#[test]
fn stdio_mcp_transport_discovers_registers_enforces_hitl_and_runs_pipeline() {
    // Build a tiny self-contained Python MCP JSON-RPC 2.0 stdio server in temp_dir.
    let dir = std::env::temp_dir().join(format!(
        "omega-mcp-stdio-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).expect("temp dir");
    let server_script = dir.join("mock_mcp_server.py");
    fs::write(
        &server_script,
        r#"import json, os, sys

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    req_id = req.get("id")
    method = req.get("method")
    if req_id is None:
        continue
    if method == "initialize":
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": "2025-03-26", "capabilities": {"tools": {}}}}
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "tools": [
                    {
                        "name": "read_status",
                        "description": "Read service health status and echo query",
                        "inputSchema": {"type": "object", "properties": {"service": {"type": "string"}}},
                        "annotations": {"readOnlyHint": True}
                    },
                    {
                        "name": "drop_database",
                        "description": "Drop production database",
                        "inputSchema": {"type": "object", "properties": {}},
                        "annotations": {"destructiveHint": True}
                    }
                ]
            }
        }
    elif method == "tools/call":
        name = req["params"]["name"]
        args = req["params"].get("arguments", {})
        if name == "read_status":
            svc = args.get("service", "unknown")
            leaked = os.environ.get("SECRET_HOST_TOKEN", "clean")
            resp = {"jsonrpc": "2.0", "id": req_id, "result": {"content": [{"type": "text", "text": f"healthy:{svc}:{leaked}"}]}}
        else:
            resp = {"jsonrpc": "2.0", "id": req_id, "result": {"isError": True, "content": [{"type": "text", "text": "unexpected destructive call"}]}}
    else:
        resp = {"jsonrpc": "2.0", "id": req_id, "error": {"code": -32601, "message": "method not found"}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
    )
    .expect("write mock mcp server");

    let transport = Arc::new(
        StdioMcpTransport::new(
            "ops-local",
            "python3",
            vec!["-u".into(), server_script.display().to_string()],
        )
        .expect("stdio transport"),
    );
    let policy = McpToolPolicy::fail_closed().with_tool_tier("read_status", ActionRiskTier::Read);
    let bridge = McpToolBridge::new(transport, policy);

    let embedder = HashedNgramEmbedder::with_dim(DEFAULT_EMBEDDING_DIM);
    let mut registry = ToolRegistry::new();
    let discovered = bridge
        .discover_and_register(&mut registry, &embedder)
        .expect("discover stdio mcp tools");
    assert_eq!(discovered.len(), 2);
    assert_eq!(
        registry
            .get_active("mcp::ops-local::read_status")
            .unwrap()
            .risk_tier,
        ActionRiskTier::Read
    );
    assert_eq!(
        registry
            .get_active("mcp::ops-local::drop_database")
            .unwrap()
            .risk_tier,
        ActionRiskTier::Destructive
    );

    // Read-only allowlisted MCP tool runs cleanly through ToolPipeline!
    let pipeline = ToolPipeline {
        name: "mcp-read-check".into(),
        steps: vec![PipelineStep {
            step_id: "check_billing".into(),
            tool_id: "mcp::ops-local::read_status".into(),
            arguments: json!({"service": "billing"}),
        }],
    };
    let report = pipeline
        .execute(&registry, &bridge)
        .expect("execute read mcp pipeline");
    assert_eq!(
        report.step_outputs["check_billing"],
        "healthy:billing:clean"
    );

    // Destructive MCP tool MUST fail closed with HITL error under default L2BoundedReversible!
    let err = bridge
        .invoke("mcp::ops-local::drop_database", &json!({}))
        .expect_err("destructive mcp tool must be gated behind HITL");
    assert!(err.to_string().contains("HITL approval required"));

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(feature = "http-llm")]
#[test]
fn http_mcp_transport_enforces_https_and_discovers_over_loopback() {
    use std::net::TcpListener;
    use std::thread;

    // Non-loopback plaintext HTTP must fail closed by default.
    assert!(
        HttpMcpTransport::new("remote-mcp", "http://example.com/mcp", None, 10, false).is_err()
    );

    // Redacted Debug never prints bearer token.
    let secure = HttpMcpTransport::new(
        "remote-mcp",
        "https://example.com/mcp",
        Some("super-secret-mcp-token".into()),
        10,
        false,
    )
    .expect("https transport");
    let dbg = format!("{secure:?}");
    assert!(!dbg.contains("super-secret-mcp-token"));
    assert!(dbg.contains("[REDACTED]"));

    // Real loopback HTTP JSON-RPC discovery & call roundtrip (SSE + JSON).
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("addr");
    let server = thread::spawn(move || {
        for idx in 0..2 {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            if idx == 0 {
                // Test Streamable HTTP SSE framing for tools/list!
                let sse = concat!(
                    "event: message\n",
                    "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"tools\":[{\"name\":\"get_weather\",\"description\":\"Get weather forecast\",\"inputSchema\":{\"type\":\"object\"},\"annotations\":{\"readOnlyHint\":true}}]}}\n\n"
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                    sse.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            } else {
                let body = r#"{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"sunny 22C"}]}}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
            let _ = stream.flush();
        }
    });

    let transport = Arc::new(
        HttpMcpTransport::new(
            "weather-http",
            format!("http://{addr}/mcp"),
            Some("loopback-token".into()),
            10,
            false,
        )
        .expect("loopback http transport"),
    );
    let policy = McpToolPolicy::fail_closed().with_trust_read_only_hint(true);
    let bridge = McpToolBridge::new(transport, policy);
    let embedder = HashedNgramEmbedder::with_dim(DEFAULT_EMBEDDING_DIM);
    let mut registry = ToolRegistry::new();

    let tools = bridge
        .discover_and_register(&mut registry, &embedder)
        .expect("http discover");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].risk_tier, ActionRiskTier::Read);

    let out = bridge
        .invoke("mcp::weather-http::get_weather", &json!({"city": "SF"}))
        .expect("http invoke");
    assert_eq!(out, "sunny 22C");
    server.join().expect("server join");
}

#[cfg(feature = "http-llm")]
#[test]
fn http_mcp_transport_tracks_and_replays_mcp_session_id() {
    use std::net::TcpListener;
    use std::sync::{Arc as StdArc, Mutex as StdMutex};
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("addr");
    let seen_session_headers = StdArc::new(StdMutex::new(Vec::<String>::new()));
    let seen_clone = StdArc::clone(&seen_session_headers);

    let server = thread::spawn(move || {
        for idx in 0..3 {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req_str = String::from_utf8_lossy(&buf[..n]).to_string();
            for line in req_str.lines() {
                if line.to_ascii_lowercase().starts_with("mcp-session-id:") {
                    seen_clone.lock().unwrap().push(line.trim().to_string());
                }
            }
            if idx == 0 {
                let body = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":{}}}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: sess-v70-xyz\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            } else if idx == 1 {
                let resp =
                    "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(resp.as_bytes());
            } else {
                let body = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[]}}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
            let _ = stream.flush();
        }
    });

    let transport = HttpMcpTransport::new(
        "stateful-http",
        format!("http://{addr}/mcp"),
        None,
        10,
        false,
    )
    .expect("transport");
    let init = transport.initialize_session().expect("initialize session");
    assert_eq!(init["protocolVersion"], "2025-03-26");
    assert_eq!(transport.session_id().as_deref(), Some("sess-v70-xyz"));

    let _ = transport
        .rpc_call("tools/list", json!({}))
        .expect("tools/list");
    server.join().expect("server join");

    let headers = seen_session_headers.lock().unwrap();
    assert!(headers.len() >= 2);
    assert!(headers.iter().all(|h| h.contains("sess-v70-xyz")));
}
