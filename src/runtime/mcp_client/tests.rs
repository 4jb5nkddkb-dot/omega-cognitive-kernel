use super::*;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

struct MockTransport {
    should_fail: AtomicBool,
    calls: AtomicUsize,
}

impl McpTransport for MockTransport {
    fn call_tool(&self, _server: &str, tool: &str, arguments: &Value) -> Result<Value> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.should_fail.load(Ordering::SeqCst) {
            return Err(OmegaError::Other(anyhow::anyhow!("upstream 429")));
        }
        Ok(json!({ "tool": tool, "echo": arguments }))
    }
}

#[test]
fn aggregator_enforces_policy_adaptive_valve_and_fsync_audit() {
    let audit_path =
        std::env::temp_dir().join(format!("omega_mcp_agg_{}.jsonl", crate::new_uuid()));
    let _ = std::fs::remove_file(&audit_path);

    let agg = McpToolAggregator::new(Some(audit_path.clone()));
    let transport = Arc::new(MockTransport {
        should_fail: AtomicBool::new(false),
        calls: AtomicUsize::new(0),
    });
    let mut policy = McpServerPolicy::new("docs");
    policy.allowed_tools = vec!["search".into(), "delete_all".into()];
    policy.denied_tools = vec!["delete_all".into()];
    policy.max_calls_per_minute = 20;
    policy.adaptive_valve_min = 5;
    policy.adaptive_valve_step = 5;
    policy.error_threshold = 2;

    agg.register_server(policy, Arc::clone(&transport) as Arc<dyn McpTransport>)
        .expect("register");

    let trace_id = crate::new_uuid();
    let task_id = crate::new_uuid();

    // Denied tool is blocked before hitting transport.
    let denied = agg.invoke(trace_id, task_id, "docs", "delete_all", &json!({}));
    assert!(matches!(denied, Err(OmegaError::ExecutionBlocked(_))));
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);

    // Consecutive upstream errors tighten the bounded adaptive valve.
    transport.should_fail.store(true, Ordering::SeqCst);
    assert!(agg
        .invoke(trace_id, task_id, "docs", "search", &json!({"q": "a"}))
        .is_err());
    assert_eq!(agg.effective_rate_limit("docs"), Some(20));
    assert!(agg
        .invoke(trace_id, task_id, "docs", "search", &json!({"q": "b"}))
        .is_err());
    assert_eq!(agg.effective_rate_limit("docs"), Some(15));

    // Clean call recovers valve within baseline.
    transport.should_fail.store(false, Ordering::SeqCst);
    let ok = agg
        .invoke(trace_id, task_id, "docs", "search", &json!({"q": "c"}))
        .expect("allowed call succeeds");
    assert_eq!(ok["tool"], "search");
    assert_eq!(agg.effective_rate_limit("docs"), Some(20));

    // Audit log recorded all 4 attempts durably.
    let lines: Vec<String> = std::fs::read_to_string(&audit_path)
        .expect("read audit log")
        .lines()
        .map(ToOwned::to_owned)
        .collect();
    assert_eq!(lines.len(), 4);
    let first: ToolAuditRecord = serde_json::from_str(&lines[0]).expect("parse first audit");
    assert!(!first.allowed);
    assert_eq!(first.tool, "delete_all");

    let _ = std::fs::remove_file(&audit_path);
}

#[test]
fn aggregator_enforces_three_tier_risk_matrix_and_auto_checkpoint() {
    use crate::runtime::risk::InMemoryCheckpointHook;

    let hook = Arc::new(InMemoryCheckpointHook::new());
    let agg = McpToolAggregator::new(None)
        .with_checkpoint_hook(Arc::clone(&hook) as Arc<dyn CheckpointHook>);
    let matrix = ToolRiskMatrix::strict_default()
        .with_rule("read_*", ToolRiskTier::ReadOnly)
        .with_rule("write_draft", ToolRiskTier::ReversibleWrite);
    let policy = McpServerPolicy::new("docs").with_risk_matrix(matrix);
    agg.register_server(
        policy,
        Arc::new(MockTransport {
            should_fail: AtomicBool::new(false),
            calls: AtomicUsize::new(0),
        }),
    )
    .expect("register");

    let trace_id = crate::new_uuid();
    let task_id = crate::new_uuid();

    // 1. read_only -> allowed directly, no checkpoint
    agg.invoke(trace_id, task_id, "docs", "read_page", &json!({}))
        .expect("read_only allowed");
    assert_eq!(hook.records().expect("records").len(), 0);

    // 2. reversible_write -> auto-checkpoint created before execution
    agg.invoke(
        trace_id,
        task_id,
        "docs",
        "write_draft",
        &json!({"title": "v2.4"}),
    )
    .expect("reversible_write allowed with checkpoint");
    assert_eq!(hook.records().expect("records").len(), 1);

    // 3. undeclared tool -> defaults to destructive -> blocked awaiting approval
    let err = agg
        .invoke(trace_id, task_id, "docs", "drop_workspace", &json!({}))
        .expect_err("undeclared tool must default to destructive");
    assert!(err.to_string().contains("approval_required"));
}

#[cfg(unix)]
#[test]
fn stdio_transport_rejects_oversized_response_and_reaps_child() {
    // Spawn a shell that ignores stdin and emits > 2 MiB of stdout.
    let transport = StdioMcpTransport::new(
        "sh",
        vec![
            "-c".into(),
            "head -c 2200000 /dev/zero | tr '\\0' 'a'; printf '\\n'".into(),
        ],
    );
    let err = transport
        .call_tool("srv", "big", &json!({}))
        .expect_err("oversized stdio MCP response must fail");
    assert!(err.to_string().contains("byte safety limit"));
}

#[test]
fn parse_mcp_tools_list_result_extracts_input_schema_and_description() {
    let result = json!({
        "tools": [
            {
                "name": "game_move",
                "description": "Make one move",
                "inputSchema": {
                    "type": "object",
                    "properties": { "action": { "type": "string" } },
                    "required": ["action"]
                }
            },
            { "name": "   " }
        ]
    });
    let specs = parse_mcp_tools_list_result("game", &result).expect("parse tools/list");
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].server, "game");
    assert_eq!(specs[0].name, "game_move");
    assert_eq!(specs[0].description, "Make one move");
    assert_eq!(specs[0].input_schema["required"][0], "action");
}

#[test]
fn aggregator_discover_tools_filters_by_policy_and_skips_failing_servers() {
    struct DiscoveryMock {
        fail: bool,
    }
    impl McpTransport for DiscoveryMock {
        fn call_tool(&self, _server: &str, _tool: &str, _args: &Value) -> Result<Value> {
            Ok(Value::Null)
        }
        fn list_tools(&self, server: &str) -> Result<Vec<ToolSpec>> {
            if self.fail {
                return Err(OmegaError::Other(anyhow::anyhow!("offline")));
            }
            Ok(vec![
                ToolSpec {
                    server: server.into(),
                    name: "search".into(),
                    description: "Search notes".into(),
                    input_schema: json!({"type": "object"}),
                },
                ToolSpec {
                    server: server.into(),
                    name: "delete_all".into(),
                    description: "Wipe all".into(),
                    input_schema: json!({"type": "object"}),
                },
            ])
        }
    }

    let agg = McpToolAggregator::new(None);
    let mut policy = McpServerPolicy::new("notes");
    policy.allowed_tools = vec!["search".into(), "delete_all".into()];
    policy.denied_tools = vec!["delete_all".into()];
    agg.register_server(policy, Arc::new(DiscoveryMock { fail: false }))
        .unwrap();
    agg.register_server(
        McpServerPolicy::new("broken"),
        Arc::new(DiscoveryMock { fail: true }),
    )
    .unwrap();

    let tools = agg.discover_tools();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].server, "notes");
    assert_eq!(tools[0].name, "search");
}

#[cfg(unix)]
#[test]
fn stdio_transport_discovers_tools_via_tools_list() {
    let script = r#"while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":"2024-11-05","capabilities":{},"serverInfo":{"name":"mock","version":"1.0"}}}\n'
      ;;
    *'"method":"notifications/initialized"'*)
      ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":1,"result":{"tools":[{"name":"ping","description":"Ping","inputSchema":{"type":"object"}}]}}\n'
      ;;
  esac
done"#;
    let transport = StdioMcpTransport::new("sh", vec!["-c".into(), script.into()]);
    let tools = transport.list_tools("demo").expect("stdio tools/list");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].server, "demo");
    assert_eq!(tools[0].name, "ping");
}

#[cfg(unix)]
#[test]
fn stdio_transport_performs_initialize_handshake_and_skips_notifications() {
    let script = r#"seen_init=0
seen_notif=0
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      seen_init=1
      printf '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":"2024-11-05","capabilities":{},"serverInfo":{"name":"mock","version":"1.0"}}}\n'
      ;;
    *'"method":"notifications/initialized"'*)
      seen_notif=1
      ;;
    *'"method":"tools/call"'*)
      if [ "$seen_init" -ne 1 ] || [ "$seen_notif" -ne 1 ]; then
        printf '{"jsonrpc":"2.0","id":1,"error":{"code":-32002,"message":"Server not initialized"}}\n'
      else
        printf '{"jsonrpc":"2.0","method":"notifications/progress","params":{"progress":1}}\n'
        printf '{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"pong"}]}}\n'
      fi
      ;;
  esac
done"#;
    let transport = StdioMcpTransport::new("sh", vec!["-c".into(), script.into()]);
    let out = transport
        .call_tool("demo", "ping", &json!({"x": 1}))
        .expect("stdio tools/call after initialize handshake");
    assert_eq!(out["content"][0]["text"], "pong");
}

#[cfg(unix)]
#[test]
fn stdio_transport_falls_back_when_initialize_method_not_found() {
    let script = r#"while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":0,"error":{"code":-32601,"message":"Method not found"}}\n'
      ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":1,"result":{"tools":[{"name":"legacy","description":"Legacy","inputSchema":{"type":"object"}}]}}\n'
      ;;
  esac
done"#;
    let transport = StdioMcpTransport::new("sh", vec!["-c".into(), script.into()]);
    let tools = transport.list_tools("legacy").expect("legacy fallback");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "legacy");
}

#[cfg(unix)]
#[test]
fn stdio_transport_reuses_persistent_session_across_calls_and_respawns_on_eof() {
    let base = std::env::temp_dir().join(format!("omega_stdio_reuse_{}", crate::new_uuid()));
    std::fs::create_dir_all(&base).unwrap();
    let count_file = base.join("spawns.txt");

    // Long-lived mock MCP server: appends one line to spawns.txt on startup, handles initialize + multiple calls.
    let script = format!(
        r#"printf '1\n' >> '{}'
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":0,"result":{{"protocolVersion":"2024-11-05","capabilities":{{}},"serverInfo":{{"name":"mock","version":"1.0"}}}}}}\n'
      ;;
    *'"method":"notifications/initialized"'*)
      ;;
    *'"method":"tools/list"'*)
      id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"tools":[{{"name":"echo","description":"Echo","inputSchema":{{"type":"object"}}}}]}}}}\n' "$id"
      ;;
    *'"method":"tools/call"'*)
      id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"ok":true}}}}\n' "$id"
      ;;
  esac
done"#,
        count_file.display()
    );

    let transport = StdioMcpTransport::new("sh", vec!["-c".into(), script]);
    let tools = transport.list_tools("persist").expect("first list_tools");
    assert_eq!(tools.len(), 1);
    let r1 = transport
        .call_tool("persist", "echo", &json!({}))
        .expect("call 1");
    assert_eq!(r1["ok"], true);
    let r2 = transport
        .call_tool("persist", "echo", &json!({}))
        .expect("call 2");
    assert_eq!(r2["ok"], true);

    let spawns = std::fs::read_to_string(&count_file).unwrap();
    assert_eq!(
        spawns.lines().count(),
        1,
        "expected exactly 1 persistent child spawn"
    );
    drop(transport);

    // One-shot server that exits after its first tools/call: second call must respawn and succeed.
    let oneshot_file = base.join("oneshot.txt");
    let oneshot_script = format!(
        r#"printf '1\n' >> '{}'
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":0,"result":{{"protocolVersion":"2024-11-05","capabilities":{{}},"serverInfo":{{"name":"oneshot","version":"1.0"}}}}}}\n'
      ;;
    *'"method":"notifications/initialized"'*)
      ;;
    *'"method":"tools/call"'*)
      id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"respawned":true}}}}\n' "$id"
      exit 0
      ;;
  esac
done"#,
        oneshot_file.display()
    );
    let oneshot = StdioMcpTransport::new("sh", vec!["-c".into(), oneshot_script]);
    assert_eq!(
        oneshot.call_tool("o", "ping", &json!({})).unwrap()["respawned"],
        true
    );
    assert_eq!(
        oneshot.call_tool("o", "ping", &json!({})).unwrap()["respawned"],
        true
    );
    let oneshot_spawns = std::fs::read_to_string(&oneshot_file).unwrap();
    assert_eq!(
        oneshot_spawns.lines().count(),
        2,
        "expected respawn after EOF exit"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(feature = "ureq")]
#[test]
fn http_transport_discovers_tools_via_tools_list() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf);
        let body = r#"{"jsonrpc":"2.0","id":"1","result":{"tools":[{"name":"move","description":"Step","inputSchema":{"type":"object"}}]}}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(resp.as_bytes()).unwrap();
    });

    let transport = HttpMcpTransport::new(format!("http://{addr}/mcp"), None, 5);
    let tools = transport.list_tools("game").expect("http tools/list");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].server, "game");
    assert_eq!(tools[0].name, "move");
    handle.join().unwrap();
}

#[test]
fn rollback_without_checkpoint_hook_fails_closed() {
    use crate::runtime::risk::InMemoryCheckpointHook;
    let client = McpToolAggregator::new(None);
    let err = client
        .rollback_checkpoint(crate::new_uuid(), "undo write")
        .expect_err("rollback with no hook attached must fail closed");
    assert!(
        err.to_string().contains("no CheckpointHook attached"),
        "unexpected error: {err}"
    );

    let hooked = McpToolAggregator::new(None)
        .with_checkpoint_hook(std::sync::Arc::new(InMemoryCheckpointHook::new()));
    let cp_id = crate::new_uuid();
    hooked
        .rollback_checkpoint(cp_id, "undo write")
        .expect("rollback with explicit hook must succeed");
}
