use super::*;
use omega_cognitive_kernel::runtime::{McpServerPolicy, McpTransport, ToolSpec};
use omega_cognitive_kernel::runtime::{ToolCallRequest, ToolRiskMatrix, ToolRiskTier};
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn daemon_once_persists_status_and_loads_cleanly() {
    let dir = std::env::temp_dir().join(format!(
        "omega_daemon_cli_test_{}",
        omega_cognitive_kernel::new_uuid()
    ));
    let _ = std::fs::remove_dir_all(&dir);

    let args = DaemonArgs {
        daemon_config: None,
        state_dir: dir.clone(),
        heartbeat_secs: 1,
        max_steps: 4,
        max_tokens: 4_000,
        timeout_ms: 10_000,
        encrypt_state: false,
        once: true,
        max_ticks: None,
    };
    let snapshot = run_daemon(&args).expect("daemon once succeeds");
    assert_eq!(snapshot.ticks_completed, 1);
    assert_eq!(snapshot.completed_tasks, 1);
    assert_eq!(snapshot.tripped_tasks, 0);
    assert_eq!(snapshot.provider, "dry-run-local");

    let loaded = load_runtime_status(&dir).expect("load runtime status");
    assert_eq!(loaded.ticks_completed, 1);
    assert_eq!(loaded.completed_tasks, 1);
    assert!(dir.join("runtime-trace.jsonl").exists());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn daemon_rejects_zero_budget() {
    let dir = std::env::temp_dir().join(format!(
        "omega_daemon_bad_budget_{}",
        omega_cognitive_kernel::new_uuid()
    ));
    let args = DaemonArgs {
        daemon_config: None,
        state_dir: dir,
        heartbeat_secs: 1,
        max_steps: 0,
        max_tokens: 4_000,
        timeout_ms: 10_000,
        encrypt_state: false,
        once: true,
        max_ticks: None,
    };
    assert!(run_daemon(&args).is_err());
}

#[test]
fn daemon_consumes_inbox_events_with_offset_dedup_and_writes_trace() {
    let dir = std::env::temp_dir().join(format!(
        "omega_daemon_inbox_{}",
        omega_cognitive_kernel::new_uuid()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create state dir");

    let e1 = TriggerEvent::new(
        "alerts.cpu",
        TriggerSource::Manual {
            actor: "python-sdk".into(),
        },
        json!({"pct": 95}),
    );
    let e2 = TriggerEvent::new(
        "alerts.disk",
        TriggerSource::Manual {
            actor: "python-sdk".into(),
        },
        json!({"pct": 91}),
    );
    let inbox_content = format!(
        "{}\n{}\n",
        serde_json::to_string(&e1).expect("ser e1"),
        serde_json::to_string(&e2).expect("ser e2")
    );
    std::fs::write(dir.join("events_inbox.jsonl"), inbox_content).expect("write inbox");

    let args = DaemonArgs {
        daemon_config: None,
        state_dir: dir.clone(),
        heartbeat_secs: 1,
        max_steps: 4,
        max_tokens: 4_000,
        timeout_ms: 10_000,
        encrypt_state: false,
        once: true,
        max_ticks: None,
    };
    let snap1 = run_daemon(&args).expect("first daemon run");
    assert_eq!(snap1.inbox_events_consumed, 2);
    assert_eq!(snap1.completed_tasks, 3); // 2 inbox + 1 heartbeat
    assert!(dir.join("events_inbox.offset").exists());

    // Second run must not re-consume the already-offset inbox events.
    let snap2 = run_daemon(&args).expect("second daemon run");
    assert_eq!(snap2.inbox_events_consumed, 0);

    let trace_log = TraceLog::new(dir.join("runtime-trace.jsonl"));
    let timelines = trace_log.list_timelines(32).expect("list timelines");
    assert!(timelines.len() >= 3);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn daemon_polls_cron_and_file_watch_sensors() {
    let dir = std::env::temp_dir().join(format!(
        "omega_daemon_sensors_{}",
        omega_cognitive_kernel::new_uuid()
    ));
    let watch_dir = dir.join("watch_inbox");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&watch_dir).expect("create watch dir");
    std::fs::write(watch_dir.join("report.txt"), "new drop").expect("write watched file");

    let cfg = RuntimeConfig {
        state_dir: dir.clone(),
        default_budget: StepBudget {
            max_steps: 4,
            max_tokens: 4_000,
            wall_clock_timeout_ms: 10_000,
        },
        ..Default::default()
    };
    let opts = DaemonLoopOptions {
        emit_heartbeat_tasks: false,
        cron_sensors: vec![DaemonCronSpec {
            topic: "cron.every_minute".into(),
            expression: "* * * * *".into(),
        }],
        file_watch_sensors: vec![DaemonFileWatchSpec {
            topic: "fs.drop".into(),
            allowed_roots: vec![watch_dir.clone()],
            debounce_ms: 10,
        }],
        ..Default::default()
    };
    let queue = Arc::new(InMemoryTaskQueue::new());
    let agg = Arc::new(McpToolAggregator::new(None));
    let snap = run_loop_with_queue(queue, Arc::new(DryRunProvider), agg, &cfg, &opts)
        .expect("sensor daemon loop");
    assert_eq!(snap.sensor_events_emitted, 2);
    assert_eq!(snap.completed_tasks, 2);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn daemon_hitl_suspend_approve_resume_and_deny_lifecycle() {
    struct DestructiveOnceProvider;
    impl ModelProvider for DestructiveOnceProvider {
        fn provider_name(&self) -> &str {
            "mock-destructive"
        }
        fn complete(
            &self,
            request: &ModelRequest,
        ) -> omega_cognitive_kernel::Result<ModelResponse> {
            let has_tool_result = request
                .messages
                .iter()
                .any(|m| matches!(m.role, omega_cognitive_kernel::runtime::ChatRole::Tool));
            if has_tool_result {
                return Ok(ModelResponse {
                    content: Some("destructive cleanup completed".into()),
                    tool_calls: Vec::new(),
                    tokens_used: 5,
                });
            }
            Ok(ModelResponse {
                content: None,
                tool_calls: vec![ToolCallRequest {
                    call_id: "call-rm-1".into(),
                    server: "shell".into(),
                    tool: "rm_rf".into(),
                    arguments: json!({"path": "/tmp/demo"}),
                }],
                tokens_used: 5,
            })
        }
    }

    struct CountingTransport(Arc<AtomicUsize>);
    impl McpTransport for CountingTransport {
        fn call_tool(
            &self,
            _server: &str,
            _tool: &str,
            _arguments: &serde_json::Value,
        ) -> omega_cognitive_kernel::Result<serde_json::Value> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(json!({"deleted": true}))
        }
    }

    let dir = std::env::temp_dir().join(format!(
        "omega_daemon_hitl_{}",
        omega_cognitive_kernel::new_uuid()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create state dir");

    let exec_count = Arc::new(AtomicUsize::new(0));
    let agg = Arc::new(McpToolAggregator::new(None));
    let mut policy = McpServerPolicy::new("shell");
    let mut matrix = ToolRiskMatrix::strict_default();
    matrix.set_rule("shell/rm_rf", ToolRiskTier::Destructive);
    policy.risk_matrix = Some(matrix);
    agg.register_server(policy, Arc::new(CountingTransport(Arc::clone(&exec_count))))
        .expect("register shell server");

    let queue = Arc::new(InMemoryTaskQueue::new());
    let cfg = RuntimeConfig {
        state_dir: dir.clone(),
        default_budget: StepBudget {
            max_steps: 4,
            max_tokens: 4_000,
            wall_clock_timeout_ms: 10_000,
        },
        ..Default::default()
    };
    let opts = DaemonLoopOptions {
        emit_heartbeat_tasks: false,
        enable_memory: false,
        ..Default::default()
    };

    // Enqueue task 1 (will be approved) and task 2 (will be denied).
    let t1 = TaskRecord::from_event(
        &TriggerEvent::new("ops.cleanup.1", TriggerSource::Heartbeat, json!({})),
        cfg.default_budget,
        10,
    );
    let t2 = TaskRecord::from_event(
        &TriggerEvent::new("ops.cleanup.2", TriggerSource::Heartbeat, json!({})),
        cfg.default_budget,
        5,
    );
    let t1_id = t1.task_id;
    let t2_id = t2.task_id;
    queue.enqueue(t1).expect("enqueue t1");
    queue.enqueue(t2).expect("enqueue t2");

    // Tick 1: both destructive tasks suspend into WaitingApproval; tool not executed.
    let snap1 = run_loop_with_queue(
        Arc::clone(&queue),
        Arc::new(DestructiveOnceProvider),
        Arc::clone(&agg),
        &cfg,
        &opts,
    )
    .expect("tick 1");
    assert_eq!(snap1.waiting_approval_tasks, 2);
    assert_eq!(exec_count.load(Ordering::SeqCst), 0);

    // Operator approves t1 and denies t2 via ApprovalStore.
    let store = ApprovalStore::open(dir.join("approvals.json")).expect("open store");
    let tickets = store
        .list(Some(ApprovalStatus::Pending))
        .expect("list pending");
    assert_eq!(tickets.len(), 2);
    for ticket in tickets {
        if ticket.task_id == t1_id {
            store
                .approve(ticket.ticket_id, "operator", Some("approved".into()))
                .expect("approve t1");
        } else if ticket.task_id == t2_id {
            store
                .deny(ticket.ticket_id, "operator", Some("too risky".into()))
                .expect("deny t2");
        }
    }

    // Tick 2: daemon automatically resumes t1 (executes once & completes) and fails t2!
    let snap2 = run_loop_with_queue(
        Arc::clone(&queue),
        Arc::new(DestructiveOnceProvider),
        Arc::clone(&agg),
        &cfg,
        &opts,
    )
    .expect("tick 2");
    assert_eq!(snap2.waiting_approval_tasks, 0);
    assert_eq!(snap2.approvals_resumed, 1);
    assert_eq!(snap2.approvals_rejected, 1);
    assert_eq!(snap2.completed_tasks, 1);
    assert_eq!(snap2.failed_tasks, 1);
    assert_eq!(exec_count.load(Ordering::SeqCst), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn daemon_encrypt_state_fails_closed_without_key() {
    let dir = std::env::temp_dir().join(format!(
        "omega_daemon_encrypt_nokey_{}",
        omega_cognitive_kernel::new_uuid()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    if std::env::var("OMEGA_STATE_KEY")
        .map(|v| v.trim().is_empty())
        .unwrap_or(true)
    {
        let args = DaemonArgs {
            daemon_config: None,
            state_dir: dir.clone(),
            heartbeat_secs: 1,
            max_steps: 4,
            max_tokens: 4_000,
            timeout_ms: 10_000,
            encrypt_state: true,
            once: true,
            max_ticks: None,
        };
        assert!(run_daemon(&args).is_err());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn file_watch_poller_prunes_deleted_files() {
    let dir = std::env::temp_dir().join(format!(
        "omega_watch_prune_{}",
        omega_cognitive_kernel::new_uuid()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create watch dir");
    let f = dir.join("ephemeral.txt");
    std::fs::write(&f, "hello").expect("write file");

    let mut poller = FileWatchPoller::new(&DaemonFileWatchSpec {
        topic: "fs.test".into(),
        allowed_roots: vec![dir.clone()],
        debounce_ms: 10,
    })
    .expect("create poller");
    let events1 = poller.poll();
    assert_eq!(events1.len(), 1);
    assert_eq!(poller.fingerprints.len(), 1);

    std::fs::remove_file(&f).expect("delete file");
    let events2 = poller.poll();
    assert!(events2.is_empty());
    assert_eq!(poller.fingerprints.len(), 0);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn inbox_consumer_rotates_after_reaching_threshold() {
    let dir = std::env::temp_dir().join(format!(
        "omega_inbox_rotate_{}",
        omega_cognitive_kernel::new_uuid()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create dir");
    let inbox_path = dir.join("events_inbox.jsonl");
    let offset_path = dir.join("events_inbox.offset");

    // Write > 1 MiB of valid TriggerEvent lines.
    let ev = TriggerEvent::new(
        "ops.ping",
        TriggerSource::Heartbeat,
        json!({"pad": "x".repeat(1024)}),
    );
    let line = format!("{}\n", serde_json::to_string(&ev).expect("serialize"));
    let mut buf = Vec::new();
    while buf.len() < 1024 * 1024 + 4096 {
        buf.extend_from_slice(line.as_bytes());
    }
    std::fs::write(&inbox_path, &buf).expect("write large inbox");

    let mut consumer = InboxConsumer::open(&dir);
    let first = consumer.drain_new_events().expect("consume initial batch");
    assert!(!first.is_empty());
    assert_eq!(consumer.offset, buf.len() as u64);

    // Next poll sees file_len == offset >= 1 MiB and rotates cleanly.
    let second = consumer.drain_new_events().expect("rotate on idle");
    assert!(second.is_empty());
    assert_eq!(consumer.offset, 0);
    assert!(!inbox_path.exists());
    assert_eq!(
        std::fs::read_to_string(&offset_path).expect("read offset"),
        "0"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn daemon_lock_prevents_concurrent_instances_on_same_state_dir() {
    let dir = std::env::temp_dir().join(format!(
        "omega_daemon_lock_{}",
        omega_cognitive_kernel::new_uuid()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let _guard = omega_cognitive_kernel::runtime::try_acquire_daemon_lock(&dir)
        .expect("first daemon lock succeeds");
    let err = omega_cognitive_kernel::runtime::try_acquire_daemon_lock(&dir)
        .expect_err("second concurrent daemon must fail closed");
    assert!(err.to_string().contains("already running"));
    drop(_guard);

    let _guard2 = omega_cognitive_kernel::runtime::try_acquire_daemon_lock(&dir)
        .expect("lock can be re-acquired after drop");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn daemon_stops_gracefully_on_stop_sentinel() {
    let dir = std::env::temp_dir().join(format!(
        "omega_daemon_stop_{}",
        omega_cognitive_kernel::new_uuid()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join("daemon.stop"), b"stop").expect("write sentinel");

    let cfg = RuntimeConfig {
        state_dir: dir.clone(),
        ..Default::default()
    };
    let opts = DaemonLoopOptions {
        heartbeat_secs: 60,
        target_ticks: None,
        emit_heartbeat_tasks: false,
        enable_memory: false,
        enable_trace_log: false,
        ..Default::default()
    };
    let queue = Arc::new(InMemoryTaskQueue::new());
    let agg = Arc::new(McpToolAggregator::new(None));
    let snap = run_loop_with_queue(queue, Arc::new(DryRunProvider), agg, &cfg, &opts)
        .expect("graceful stop");
    assert_eq!(snap.ticks_completed, 1);
    assert!(!dir.join("daemon.stop").exists());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dry_run_provider_emits_explicit_tool_probe_once_then_acknowledges() {
    use omega_cognitive_kernel::runtime::ChatMessage;
    let first_req = ModelRequest {
        model: None,
        messages: vec![ChatMessage::user(
            r#"Topic: probe.test
Payload: {"dry_run_tool_call":{"server":"probe","tool":"run","arguments":{"fail":true}}}"#,
        )],
        tools: Vec::new(),
        temperature: Some(0.0),
    };
    let first_resp = DryRunProvider.complete(&first_req).expect("first turn");
    assert_eq!(first_resp.tool_calls.len(), 1);
    assert_eq!(first_resp.tool_calls[0].server, "probe");
    assert_eq!(first_resp.tool_calls[0].tool, "run");
    assert_eq!(first_resp.tool_calls[0].arguments["fail"], true);

    let second_req = ModelRequest {
        model: None,
        messages: vec![
            first_req.messages[0].clone(),
            ChatMessage::tool_result(first_resp.tool_calls[0].call_id.clone(), "tool error"),
        ],
        tools: Vec::new(),
        temperature: Some(0.0),
    };
    let second_resp = DryRunProvider.complete(&second_req).expect("second turn");
    assert!(second_resp.tool_calls.is_empty());
    assert!(second_resp
        .content
        .as_deref()
        .unwrap_or_default()
        .contains("dry-run acknowledged"));
}

#[test]
fn daemon_config_parses_nested_budget_table_and_expands_tilde_state_dir() {
    let raw_json = r#"{
        "state_dir": "~/.omega-runtime",
        "heartbeat_interval_secs": 60,
        "budget": {
            "max_steps": 12,
            "max_tokens": 32000,
            "wall_clock_timeout_ms": 120000
        }
    }"#;
    let cfg: DaemonConfigFile = serde_json::from_str(raw_json).expect("parse nested budget json");
    let budget = cfg.budget.expect("nested budget");
    assert_eq!(budget.max_steps, Some(12));
    assert_eq!(budget.max_tokens, Some(32000));
    assert_eq!(budget.wall_clock_timeout_ms, Some(120000));

    #[cfg(feature = "toml")]
    {
        let raw_toml = r#"
state_dir = "~/.omega-runtime"
heartbeat_interval_secs = 60

[budget]
max_steps = 12
max_tokens = 32000
wall_clock_timeout_ms = 120000
"#;
        let toml_cfg: DaemonConfigFile =
            toml::from_str(raw_toml).expect("parse nested budget toml");
        let toml_budget = toml_cfg.budget.expect("nested budget toml");
        assert_eq!(toml_budget.max_steps, Some(12));
        assert_eq!(toml_budget.max_tokens, Some(32000));
        assert_eq!(toml_budget.wall_clock_timeout_ms, Some(120000));
    }

    let expanded = expand_tilde_path(cfg.state_dir.expect("state_dir"));
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        assert_eq!(expanded, PathBuf::from(home).join(".omega-runtime"));
    }
}

#[test]
fn model_config_falls_back_to_env_api_key_when_omitted() {
    use omega_cognitive_kernel::runtime::OpenAiCompatibleConfig;

    let mut explicit = OpenAiCompatibleConfig {
        base_url: "https://api.example.com/v1".into(),
        model: "gpt-4o-mini".into(),
        api_key: Some("explicit-key".into()),
        timeout_secs: 30,
    };
    resolve_model_api_key_with(&mut explicit, |_| Some("env-key".into()));
    assert_eq!(explicit.api_key.as_deref(), Some("explicit-key"));

    let mut prefer_omega = OpenAiCompatibleConfig {
        base_url: "https://api.example.com/v1".into(),
        model: "gpt-4o-mini".into(),
        api_key: None,
        timeout_secs: 30,
    };
    resolve_model_api_key_with(&mut prefer_omega, |k| match k {
        "OMEGA_MODEL_API_KEY" => Some("omega-key".into()),
        "OPENAI_API_KEY" => Some("openai-key".into()),
        _ => None,
    });
    assert_eq!(prefer_omega.api_key.as_deref(), Some("omega-key"));

    let mut fallback_openai = OpenAiCompatibleConfig {
        base_url: "https://api.example.com/v1".into(),
        model: "gpt-4o-mini".into(),
        api_key: Some("   ".into()),
        timeout_secs: 30,
    };
    resolve_model_api_key_with(&mut fallback_openai, |k| match k {
        "OMEGA_MODEL_API_KEY" => Some("".into()),
        "OPENAI_API_KEY" => Some("openai-key".into()),
        _ => None,
    });
    assert_eq!(fallback_openai.api_key.as_deref(), Some("openai-key"));

    let mut local_unauth = OpenAiCompatibleConfig {
        base_url: "http://127.0.0.1:11434/v1".into(),
        model: "qwen2.5:14b".into(),
        api_key: None,
        timeout_secs: 30,
    };
    resolve_model_api_key_with(&mut local_unauth, |_| None);
    assert!(local_unauth.api_key.is_none());
}

#[test]
fn merge_available_tools_prefers_explicit_overrides_without_duplicates() {
    let discovered = vec![
        ToolSpec {
            server: "notes".into(),
            name: "search".into(),
            description: "discovered search".into(),
            input_schema: serde_json::json!({"type": "object"}),
        },
        ToolSpec {
            server: "notes".into(),
            name: "summarize".into(),
            description: "discovered summarize".into(),
            input_schema: serde_json::json!({"type": "object"}),
        },
    ];
    let explicit = vec![ToolSpec {
        server: "notes".into(),
        name: "search".into(),
        description: "custom override".into(),
        input_schema: serde_json::json!({"type": "object"}),
    }];
    let merged = merge_available_tools(discovered, explicit);
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0].description, "custom override");
    assert_eq!(merged[1].name, "summarize");
}
