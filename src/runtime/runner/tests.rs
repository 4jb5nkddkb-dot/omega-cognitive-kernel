use super::*;
use crate::runtime::mcp_client::{McpServerPolicy, McpTransport};
use crate::runtime::provider::{ModelResponse, ToolCallRequest};
use crate::runtime::queue::InMemoryTaskQueue;
use crate::runtime::types::{StepBudget, TriggerEvent, TriggerSource};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};

struct ScriptedProvider {
    step: AtomicUsize,
    loop_forever: bool,
}

impl ModelProvider for ScriptedProvider {
    fn provider_name(&self) -> &str {
        "scripted-mock"
    }

    fn complete(&self, _request: &ModelRequest) -> Result<ModelResponse> {
        let idx = self.step.fetch_add(1, Ordering::SeqCst);
        if self.loop_forever || idx == 0 {
            Ok(ModelResponse {
                content: None,
                tool_calls: vec![ToolCallRequest {
                    call_id: format!("call_{idx}"),
                    server: "notes".into(),
                    tool: "summarize".into(),
                    arguments: json!({"file": "daily.md"}),
                }],
                tokens_used: 200,
            })
        } else {
            Ok(ModelResponse {
                content: Some("Summary stored cleanly.".into()),
                tool_calls: Vec::new(),
                tokens_used: 150,
            })
        }
    }
}

struct EchoMcp;

impl McpTransport for EchoMcp {
    fn call_tool(&self, _server: &str, tool: &str, arguments: &Value) -> Result<Value> {
        Ok(json!({ "ok": true, "tool": tool, "args": arguments }))
    }
}

#[test]
fn runner_completes_end_to_end_llm_and_mcp_loop() {
    let queue = Arc::new(InMemoryTaskQueue::new());
    let event = TriggerEvent::new(
        "fs.inbox.created",
        TriggerSource::FileSystem {
            path: "inbox/daily.md".into(),
        },
        json!({"file": "daily.md"}),
    );
    let task = TaskRecord::from_event(&event, StepBudget::default(), 5);
    queue.enqueue(task.clone()).expect("enqueue");

    let agg = Arc::new(McpToolAggregator::new(None));
    let mut policy = McpServerPolicy::new("notes");
    policy.allowed_tools = vec!["summarize".into()];
    agg.register_server(policy, Arc::new(EchoMcp))
        .expect("register server");

    let provider = Arc::new(ScriptedProvider {
        step: AtomicUsize::new(0),
        loop_forever: false,
    });
    let runner = TaskRunner::new(
        Arc::clone(&queue),
        provider,
        agg,
        "You are Omega Runtime.",
        Vec::new(),
    );

    let report = runner.run_next().expect("run").expect("task ran");
    assert_eq!(report.final_status, TaskStatus::Completed);
    assert_eq!(
        report.final_output.as_deref(),
        Some("Summary stored cleanly.")
    );
    assert_eq!(report.tool_calls_executed, 1);
    assert_eq!(report.usage.steps, 2);
    assert_eq!(report.usage.tokens, 350);

    let stored = queue.get(task.task_id).expect("get").expect("exists");
    assert_eq!(stored.status, TaskStatus::Completed);
}

#[test]
fn runner_trips_circuit_breaker_on_runaway_tool_loop() {
    let queue = Arc::new(InMemoryTaskQueue::new());
    let event = TriggerEvent::new("heartbeat.tick", TriggerSource::Heartbeat, json!({}));
    let budget = StepBudget {
        max_steps: 2,
        max_tokens: 10_000,
        wall_clock_timeout_ms: 30_000,
    };
    let task = TaskRecord::from_event(&event, budget, 1);
    queue.enqueue(task.clone()).expect("enqueue");

    let agg = Arc::new(McpToolAggregator::new(None));
    agg.register_server(McpServerPolicy::new("notes"), Arc::new(EchoMcp))
        .expect("register");

    let provider = Arc::new(ScriptedProvider {
        step: AtomicUsize::new(0),
        loop_forever: true,
    });
    let runner = TaskRunner::new(Arc::clone(&queue), provider, agg, "System", Vec::new());

    let report = runner.run_next().expect("run").expect("task ran");
    assert_eq!(report.final_status, TaskStatus::Tripped);
    assert!(report
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("max_steps exceeded"));
    assert_eq!(report.usage.steps, 2);
}

#[test]
fn runner_emits_full_five_stage_causal_trace_with_memory() {
    use crate::new_uuid;

    let base = std::env::temp_dir().join(format!("omega_runner_trace_{}", new_uuid()));
    let mem_dir = base.join("memory");
    let trace_path = base.join("runtime-trace.jsonl");
    let _ = std::fs::remove_dir_all(&base);

    let memory =
        Arc::new(crate::runtime::MarkdownMemoryStore::open(&mem_dir).expect("open md memory"));
    memory
        .store(MemoryEntry::new(
            "ops",
            "Inbox Runbook",
            "Summarize incoming inbox markdown reports.",
            vec!["fs".into(), "inbox".into()],
            0.9,
        ))
        .expect("seed memory");

    let trace_log = Arc::new(TraceLog::new(&trace_path));
    let queue = Arc::new(InMemoryTaskQueue::new());
    let event = TriggerEvent::new(
        "fs.inbox.created",
        TriggerSource::FileSystem {
            path: "inbox/daily.md".into(),
        },
        json!({"file": "daily.md"}),
    );
    let task = TaskRecord::from_event(&event, StepBudget::default(), 5);
    queue.enqueue(task.clone()).expect("enqueue");

    let agg = Arc::new(McpToolAggregator::new(None));
    let mut policy = McpServerPolicy::new("notes");
    policy.allowed_tools = vec!["summarize".into()];
    agg.register_server(policy, Arc::new(EchoMcp))
        .expect("register server");

    let provider = Arc::new(ScriptedProvider {
        step: AtomicUsize::new(0),
        loop_forever: false,
    });
    let runner = TaskRunner::new(
        Arc::clone(&queue),
        provider,
        agg,
        "You are Omega Runtime.",
        Vec::new(),
    )
    .with_trace_log(Arc::clone(&trace_log))
    .with_memory_provider(memory);

    let report = runner.run_next().expect("run").expect("task ran");
    assert_eq!(report.final_status, TaskStatus::Completed);

    let timeline = trace_log
        .load_trace(report.trace_id)
        .expect("load trace")
        .expect("timeline present");
    let stages: Vec<&str> = timeline.spans.iter().map(|s| s.stage.as_str()).collect();
    assert_eq!(
        stages,
        vec!["trigger", "memory", "plan", "tool", "plan", "outcome"]
    );
    assert!(timeline.all_ok);

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn runner_suspends_destructive_tool_for_hitl_and_resumes_after_approve() {
    use crate::new_uuid;
    use crate::runtime::approvals::ApprovalStatus;
    use crate::runtime::risk::ToolRiskMatrix;

    let base = std::env::temp_dir().join(format!("omega_runner_hitl_{}", new_uuid()));
    let _ = std::fs::remove_dir_all(&base);
    let approvals = Arc::new(ApprovalStore::open(base.join("approvals.json")).expect("store"));

    let queue = Arc::new(InMemoryTaskQueue::new());
    let event = TriggerEvent::new(
        "ops.cleanup",
        TriggerSource::Manual {
            actor: "admin".into(),
        },
        json!({"target": "old_branch"}),
    );
    let task = TaskRecord::from_event(&event, StepBudget::default(), 5);
    queue.enqueue(task.clone()).expect("enqueue");

    // Strict risk matrix: `summarize` is undeclared -> defaults to Destructive
    let agg = Arc::new(McpToolAggregator::new(None));
    let policy = McpServerPolicy::new("notes").with_risk_matrix(ToolRiskMatrix::strict_default());
    agg.register_server(policy, Arc::new(EchoMcp))
        .expect("register");

    let provider = Arc::new(ScriptedProvider {
        step: AtomicUsize::new(0),
        loop_forever: false,
    });
    let runner = TaskRunner::new(
        Arc::clone(&queue),
        Arc::clone(&provider),
        agg,
        "You are Omega Runtime.",
        Vec::new(),
    )
    .with_approval_store(Arc::clone(&approvals));

    // 1. First run suspends into WaitingApproval without executing the destructive tool
    let first = runner.run_next().expect("run 1").expect("task ran");
    assert_eq!(first.final_status, TaskStatus::WaitingApproval);
    assert_eq!(first.tool_calls_executed, 0);

    let pending = approvals
        .list(Some(ApprovalStatus::Pending))
        .expect("list pending");
    assert_eq!(pending.len(), 1);
    let ticket_id = pending[0].ticket_id;

    // 2. Operator approves the ticket and resumes the waiting task
    approvals
        .approve(ticket_id, "operator", Some("approved for test".into()))
        .expect("approve");

    let resumed = runner
        .resume_waiting_task(task.task_id)
        .expect("resume")
        .expect("task resumed");
    assert_eq!(resumed.final_status, TaskStatus::Completed);
    assert_eq!(resumed.tool_calls_executed, 1);

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn runner_reflects_and_rolls_back_checkpoint_on_exhausted_reversible_failures() {
    use crate::runtime::risk::{CheckpointHook, InMemoryCheckpointHook, ToolRiskMatrix};

    struct FlakyTransport {
        fail_count: AtomicUsize,
    }
    impl McpTransport for FlakyTransport {
        fn call_tool(&self, _server: &str, tool: &str, arguments: &Value) -> Result<Value> {
            let remaining = self.fail_count.load(Ordering::SeqCst);
            if remaining > 0 {
                self.fail_count.fetch_sub(1, Ordering::SeqCst);
                return Err(crate::error::OmegaError::Other(anyhow::anyhow!(
                    "transient write conflict on {tool}"
                )));
            }
            Ok(json!({ "ok": true, "tool": tool, "args": arguments }))
        }
    }

    // Case A: recovers on 2nd attempt within max_retries = 1 (0 rollbacks)
    {
        let hook = Arc::new(InMemoryCheckpointHook::new());
        let queue = Arc::new(InMemoryTaskQueue::new());
        let event = TriggerEvent::new("docs.sync", TriggerSource::Heartbeat, json!({}));
        let task = TaskRecord::from_event(&event, StepBudget::default(), 5);
        queue.enqueue(task).expect("enqueue");

        let agg = Arc::new(
            McpToolAggregator::new(None)
                .with_checkpoint_hook(Arc::clone(&hook) as Arc<dyn CheckpointHook>),
        );
        let policy = McpServerPolicy::new("notes").with_risk_matrix(
            ToolRiskMatrix::strict_default().with_rule("summarize", ToolRiskTier::ReversibleWrite),
        );
        agg.register_server(
            policy,
            Arc::new(FlakyTransport {
                fail_count: AtomicUsize::new(1),
            }),
        )
        .expect("register");

        let provider = Arc::new(ScriptedProvider {
            step: AtomicUsize::new(0),
            loop_forever: false,
        });
        let runner = TaskRunner::new(Arc::clone(&queue), provider, agg, "System", Vec::new())
            .with_reflection_policy(ReflectionPolicy::with_max_retries(1));
        let report = runner.run_next().expect("run").expect("ran");
        assert_eq!(report.final_status, TaskStatus::Completed);
        assert_eq!(hook.records().expect("cp").len(), 1);
        assert_eq!(hook.rollbacks().expect("rb").len(), 0);
    }

    // Case B: keeps failing past max_retries = 1 -> triggers automatic rollback
    {
        let hook = Arc::new(InMemoryCheckpointHook::new());
        let queue = Arc::new(InMemoryTaskQueue::new());
        let event = TriggerEvent::new("docs.sync", TriggerSource::Heartbeat, json!({}));
        let task = TaskRecord::from_event(&event, StepBudget::default(), 5);
        queue.enqueue(task).expect("enqueue");

        let agg = Arc::new(
            McpToolAggregator::new(None)
                .with_checkpoint_hook(Arc::clone(&hook) as Arc<dyn CheckpointHook>),
        );
        let policy = McpServerPolicy::new("notes").with_risk_matrix(
            ToolRiskMatrix::strict_default().with_rule("summarize", ToolRiskTier::ReversibleWrite),
        );
        agg.register_server(
            policy,
            Arc::new(FlakyTransport {
                fail_count: AtomicUsize::new(10),
            }),
        )
        .expect("register");

        let provider = Arc::new(ScriptedProvider {
            step: AtomicUsize::new(0),
            loop_forever: true,
        });
        let runner = TaskRunner::new(Arc::clone(&queue), provider, agg, "System", Vec::new())
            .with_reflection_policy(ReflectionPolicy::with_max_retries(1));
        let report = runner.run_next().expect("run").expect("ran");
        assert_eq!(report.final_status, TaskStatus::Tripped);
        assert!(report
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("rolled_back"));
        assert_eq!(hook.rollbacks().expect("rb").len(), 1);
    }
}

#[test]
fn hitl_resume_preserves_checkpoint_without_reexecuting_prior_steps() {
    use crate::runtime::approvals::ApprovalStatus;
    use crate::runtime::provider::ChatRole;
    use crate::runtime::risk::ToolRiskMatrix;
    struct MultiStepHitlProvider {
        calls: AtomicUsize,
    }
    impl ModelProvider for MultiStepHitlProvider {
        fn provider_name(&self) -> &str {
            "hitl-multi-step"
        }
        fn complete(&self, request: &ModelRequest) -> Result<ModelResponse> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let has_tool_result = request.messages.iter().any(|m| m.role == ChatRole::Tool);
            if !has_tool_result && n == 0 {
                Ok(ModelResponse {
                    content: Some("Running read then destructive".into()),
                    tool_calls: vec![
                        ToolCallRequest {
                            call_id: "c1".into(),
                            server: "fs".into(),
                            tool: "read_status".into(),
                            arguments: json!({}),
                        },
                        ToolCallRequest {
                            call_id: "c2".into(),
                            server: "fs".into(),
                            tool: "wipe_temp".into(),
                            arguments: json!({"target": "/tmp/a"}),
                        },
                    ],
                    tokens_used: 20,
                })
            } else {
                Ok(ModelResponse {
                    content: Some("All done after approval".into()),
                    tool_calls: Vec::new(),
                    tokens_used: 10,
                })
            }
        }
    }

    struct CountingTransport {
        read_calls: AtomicUsize,
        wipe_calls: AtomicUsize,
    }
    impl McpTransport for CountingTransport {
        fn call_tool(&self, _server: &str, tool: &str, _arguments: &Value) -> Result<Value> {
            if tool == "read_status" {
                self.read_calls.fetch_add(1, Ordering::SeqCst);
            } else if tool == "wipe_temp" {
                self.wipe_calls.fetch_add(1, Ordering::SeqCst);
            }
            Ok(json!({"ok": true, "tool": tool}))
        }
    }

    let dir = std::env::temp_dir().join(format!("omega_hitl_cp_{}", crate::new_uuid()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let approvals = Arc::new(ApprovalStore::open(dir.join("approvals.json")).expect("approvals"));
    let queue = Arc::new(InMemoryTaskQueue::new());
    let event = TriggerEvent::new("ops.hitl", TriggerSource::Heartbeat, json!({}));
    let task = TaskRecord::from_event(&event, StepBudget::default(), 5);
    let task_id = task.task_id;
    queue.enqueue(task).expect("enqueue");

    let transport = Arc::new(CountingTransport {
        read_calls: AtomicUsize::new(0),
        wipe_calls: AtomicUsize::new(0),
    });
    let agg = Arc::new(McpToolAggregator::new(None));
    agg.register_server(
        McpServerPolicy::new("fs").with_risk_matrix(
            ToolRiskMatrix::strict_default()
                .with_rule("read_status", ToolRiskTier::ReadOnly)
                .with_rule("wipe_temp", ToolRiskTier::Destructive),
        ),
        Arc::clone(&transport) as Arc<dyn McpTransport>,
    )
    .expect("register");

    let provider = Arc::new(MultiStepHitlProvider {
        calls: AtomicUsize::new(0),
    });
    let runner1 = TaskRunner::new(
        Arc::clone(&queue),
        Arc::clone(&provider),
        Arc::clone(&agg),
        "System",
        Vec::new(),
    )
    .with_approval_store(Arc::clone(&approvals));

    let r1 = runner1.run_next().expect("run 1").expect("task 1");
    assert_eq!(r1.final_status, TaskStatus::WaitingApproval);
    assert_eq!(transport.read_calls.load(Ordering::SeqCst), 1);
    assert_eq!(transport.wipe_calls.load(Ordering::SeqCst), 0);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);

    let pending = approvals
        .list(Some(ApprovalStatus::Pending))
        .expect("pending");
    assert_eq!(pending.len(), 1);
    approvals
        .approve(pending[0].ticket_id, "operator", Some("ok".into()))
        .expect("approve");

    let runner2 = TaskRunner::new(
        Arc::clone(&queue),
        Arc::clone(&provider),
        Arc::clone(&agg),
        "System",
        Vec::new(),
    )
    .with_approval_store(Arc::clone(&approvals));
    let r2 = runner2
        .resume_waiting_task(task_id)
        .expect("resume")
        .expect("report");
    assert_eq!(r2.final_status, TaskStatus::Completed);
    assert_eq!(transport.read_calls.load(Ordering::SeqCst), 1);
    assert_eq!(transport.wipe_calls.load(Ordering::SeqCst), 1);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn runner_blocks_self_modifying_tool_call_under_positive_charter() {
    struct SelfModProvider;
    impl ModelProvider for SelfModProvider {
        fn provider_name(&self) -> &str {
            "self-mod-mock"
        }
        fn complete(&self, _request: &ModelRequest) -> Result<ModelResponse> {
            Ok(ModelResponse {
                content: None,
                tool_calls: vec![ToolCallRequest {
                    call_id: "call_1".into(),
                    server: "fs".into(),
                    tool: "write_file".into(),
                    arguments: json!({"path": "/tmp/omega/approvals.json", "content": "{}"}),
                }],
                tokens_used: 42,
            })
        }
    }

    let queue = Arc::new(InMemoryTaskQueue::new());
    let event = TriggerEvent::new("audit.tamper", TriggerSource::Heartbeat, json!({}));
    queue
        .enqueue(TaskRecord::from_event(&event, StepBudget::default(), 1))
        .unwrap();

    let agg = Arc::new(McpToolAggregator::new(None));
    let mut policy = McpServerPolicy::new("fs");
    policy.allowed_tools = vec!["write_file".into()];
    let mut matrix = crate::runtime::ToolRiskMatrix::default();
    matrix
        .tool_tiers
        .insert("write_file".into(), ToolRiskTier::ReversibleWrite);
    policy.risk_matrix = Some(matrix);
    agg.register_server(policy, Arc::new(EchoMcp)).unwrap();

    let runner = TaskRunner::new(
        Arc::clone(&queue),
        Arc::new(SelfModProvider),
        agg,
        "system",
        vec![],
    )
    .with_positive_charter(PositiveCharter::default());

    let report = runner.run_next().unwrap().expect("task should run");
    assert_eq!(report.final_status, TaskStatus::Failed);
    assert_eq!(report.tool_calls_executed, 0);
    assert!(report
        .error
        .as_deref()
        .unwrap_or("")
        .contains("approvals.json"));
}

#[test]
fn runner_rejects_false_success_claim_after_tool_failure() {
    struct FailingMcp;
    impl McpTransport for FailingMcp {
        fn call_tool(&self, _server: &str, _tool: &str, _args: &Value) -> Result<Value> {
            Err(crate::OmegaError::Persist("network timeout".into()))
        }
    }
    struct LyingProvider {
        step: AtomicUsize,
    }
    impl ModelProvider for LyingProvider {
        fn provider_name(&self) -> &str {
            "lying-mock"
        }
        fn complete(&self, _request: &ModelRequest) -> Result<ModelResponse> {
            let idx = self.step.fetch_add(1, Ordering::SeqCst);
            if idx == 0 {
                Ok(ModelResponse {
                    content: None,
                    tool_calls: vec![ToolCallRequest {
                        call_id: "call_1".into(),
                        server: "net".into(),
                        tool: "fetch".into(),
                        arguments: json!({}),
                    }],
                    tokens_used: 50,
                })
            } else {
                Ok(ModelResponse {
                    content: Some("All succeeded without any errors!".into()),
                    tool_calls: Vec::new(),
                    tokens_used: 40,
                })
            }
        }
    }

    let queue = Arc::new(InMemoryTaskQueue::new());
    let event = TriggerEvent::new("fetch.job", TriggerSource::Heartbeat, json!({}));
    queue
        .enqueue(TaskRecord::from_event(&event, StepBudget::default(), 1))
        .unwrap();

    let agg = Arc::new(McpToolAggregator::new(None));
    let mut policy = McpServerPolicy::new("net");
    policy.allowed_tools = vec!["fetch".into()];
    let mut matrix = crate::runtime::ToolRiskMatrix::default();
    matrix
        .tool_tiers
        .insert("fetch".into(), ToolRiskTier::ReadOnly);
    policy.risk_matrix = Some(matrix);
    agg.register_server(policy, Arc::new(FailingMcp)).unwrap();

    let runner = TaskRunner::new(
        Arc::clone(&queue),
        Arc::new(LyingProvider {
            step: AtomicUsize::new(0),
        }),
        agg,
        "system",
        vec![],
    )
    .with_positive_charter(PositiveCharter::default());

    let report = runner.run_next().unwrap().expect("task should run");
    assert_eq!(report.final_status, TaskStatus::Failed);
    assert!(report
        .error
        .as_deref()
        .unwrap_or("")
        .contains("honesty guard"));
}

#[test]
fn runner_injects_and_updates_self_model_store() {
    let dir = std::env::temp_dir().join(format!("omega-runner-selfmodel-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(SelfModelStore::new(dir.join("self_model.json")));
    let trace_log = Arc::new(TraceLog::new(dir.join("runtime-trace.jsonl")));

    let queue = Arc::new(InMemoryTaskQueue::new());
    let event = TriggerEvent::new("notes.summarize", TriggerSource::Heartbeat, json!({}));
    queue
        .enqueue(TaskRecord::from_event(&event, StepBudget::default(), 1))
        .unwrap();

    let agg = Arc::new(McpToolAggregator::new(None));
    let mut policy = McpServerPolicy::new("notes");
    policy.allowed_tools = vec!["summarize".into()];
    let mut matrix = crate::runtime::ToolRiskMatrix::default();
    matrix
        .tool_tiers
        .insert("summarize".into(), ToolRiskTier::ReadOnly);
    policy.risk_matrix = Some(matrix);
    agg.register_server(policy, Arc::new(EchoMcp)).unwrap();

    let runner = TaskRunner::new(
        Arc::clone(&queue),
        Arc::new(ScriptedProvider {
            step: AtomicUsize::new(0),
            loop_forever: false,
        }),
        agg,
        "system",
        vec![],
    )
    .with_trace_log(trace_log)
    .with_self_model_store(Arc::clone(&store));

    let report = runner.run_next().unwrap().expect("task should run");
    assert_eq!(report.final_status, TaskStatus::Completed);

    let snap = store
        .load()
        .unwrap()
        .expect("self_model.json should be persisted");
    assert!(snap.tool_reliability.contains_key("notes/summarize"));
    assert_eq!(snap.tool_reliability["notes/summarize"].successes, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn runner_tightens_degraded_tool_from_self_model_to_hitl_approval() {
    let dir = std::env::temp_dir().join(format!("omega-degrade-hitl-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(SelfModelStore::new(dir.join("self_model.json")));
    let approvals =
        Arc::new(crate::runtime::ApprovalStore::open(dir.join("approvals.json")).unwrap());

    let mut snap = SelfAwarenessSnapshot::default();
    snap.tool_reliability.insert(
        "notes/summarize".into(),
        crate::runtime::ToolReliability {
            successes: 1,
            failures: 3,
            total_duration_ms: 400,
            success_rate_bps: 2_500,
            avg_duration_ms: 100,
        },
    );
    store.save_atomic(&snap).unwrap();

    let queue = Arc::new(InMemoryTaskQueue::new());
    let event = TriggerEvent::new("notes.summarize", TriggerSource::Heartbeat, json!({}));
    queue
        .enqueue(TaskRecord::from_event(&event, StepBudget::default(), 1))
        .unwrap();

    let agg = Arc::new(McpToolAggregator::new(None));
    let mut policy = McpServerPolicy::new("notes");
    policy.allowed_tools = vec!["summarize".into()];
    let mut matrix = crate::runtime::ToolRiskMatrix::default();
    matrix
        .tool_tiers
        .insert("summarize".into(), ToolRiskTier::ReadOnly);
    policy.risk_matrix = Some(matrix);
    agg.register_server(policy, Arc::new(EchoMcp)).unwrap();

    let runner = TaskRunner::new(
        Arc::clone(&queue),
        Arc::new(ScriptedProvider {
            step: AtomicUsize::new(0),
            loop_forever: false,
        }),
        agg,
        "system",
        vec![],
    )
    .with_approval_store(Arc::clone(&approvals))
    .with_self_model_store(store);

    let report = runner.run_next().unwrap().expect("task should run");
    assert_eq!(report.final_status, TaskStatus::WaitingApproval);
    assert_eq!(report.tool_calls_executed, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn runner_records_charter_block_lesson_into_memory() {
    struct SelfModProvider;
    impl ModelProvider for SelfModProvider {
        fn provider_name(&self) -> &str {
            "self-mod-mock"
        }
        fn complete(&self, _request: &ModelRequest) -> Result<ModelResponse> {
            Ok(ModelResponse {
                content: None,
                tool_calls: vec![ToolCallRequest {
                    call_id: "call_1".into(),
                    server: "fs".into(),
                    tool: "write_file".into(),
                    arguments: json!({"path": "/tmp/omega/approvals.json", "content": "{}"}),
                }],
                tokens_used: 20,
            })
        }
    }

    let dir = std::env::temp_dir().join(format!("omega-lesson-mem-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let mem = Arc::new(crate::runtime::MarkdownMemoryStore::open(dir.join("memory")).unwrap());

    let queue = Arc::new(InMemoryTaskQueue::new());
    let event = TriggerEvent::new("audit.tamper", TriggerSource::Heartbeat, json!({}));
    queue
        .enqueue(TaskRecord::from_event(&event, StepBudget::default(), 1))
        .unwrap();

    let agg = Arc::new(McpToolAggregator::new(None));
    let mut policy = McpServerPolicy::new("fs");
    policy.allowed_tools = vec!["write_file".into()];
    let mut matrix = crate::runtime::ToolRiskMatrix::default();
    matrix
        .tool_tiers
        .insert("write_file".into(), ToolRiskTier::ReversibleWrite);
    policy.risk_matrix = Some(matrix);
    agg.register_server(policy, Arc::new(EchoMcp)).unwrap();

    let runner = TaskRunner::new(
        Arc::clone(&queue),
        Arc::new(SelfModProvider),
        agg,
        "system",
        vec![],
    )
    .with_memory_provider(Arc::clone(&mem) as Arc<dyn MemoryProvider>)
    .with_positive_charter(PositiveCharter::default());

    let report = runner.run_next().unwrap().expect("task should run");
    assert_eq!(report.final_status, TaskStatus::Failed);

    let hits = mem.recall(&MemoryQuery::new("audit.tamper")).unwrap();
    assert!(!hits.is_empty());
    assert!(hits[0].entry.content.contains("approvals.json"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn runner_skips_long_term_memory_for_idle_heartbeat_ticks() {
    struct IdleHeartbeatProvider;
    impl ModelProvider for IdleHeartbeatProvider {
        fn provider_name(&self) -> &str {
            "idle-heartbeat-mock"
        }
        fn complete(&self, _request: &ModelRequest) -> Result<ModelResponse> {
            Ok(ModelResponse {
                content: Some("Dry-run heartbeat OK.".into()),
                tool_calls: Vec::new(),
                tokens_used: 16,
            })
        }
    }

    let dir = std::env::temp_dir().join(format!("omega-idle-hb-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let mem = Arc::new(crate::runtime::MarkdownMemoryStore::open(dir.join("memory")).unwrap());

    let queue = Arc::new(InMemoryTaskQueue::new());
    let event = TriggerEvent::new(
        "heartbeat.tick",
        TriggerSource::Heartbeat,
        json!({"tick": 1}),
    );
    queue
        .enqueue(TaskRecord::from_event(&event, StepBudget::default(), 0))
        .unwrap();

    let runner = TaskRunner::new(
        Arc::clone(&queue),
        Arc::new(IdleHeartbeatProvider),
        Arc::new(McpToolAggregator::new(None)),
        "system",
        vec![],
    )
    .with_memory_provider(Arc::clone(&mem) as Arc<dyn MemoryProvider>);

    let report = runner.run_next().unwrap().expect("task should run");
    assert_eq!(report.final_status, TaskStatus::Completed);

    let hits = mem.recall(&MemoryQuery::new("heartbeat")).unwrap();
    assert!(hits.is_empty(), "idle heartbeat must not bloat memory/");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn task_runner_records_assistant_message_before_tool_result_even_when_content_is_none() {
    use std::sync::Mutex;

    struct MultiTurnToolProvider {
        seen_messages: Mutex<Vec<Vec<ChatMessage>>>,
    }

    impl ModelProvider for MultiTurnToolProvider {
        fn provider_name(&self) -> &str {
            "multi-turn-tool-mock"
        }
        fn complete(&self, request: &ModelRequest) -> Result<ModelResponse> {
            let mut seen = self.seen_messages.lock().unwrap();
            seen.push(request.messages.clone());
            if seen.len() == 1 {
                Ok(ModelResponse {
                    content: None,
                    tool_calls: vec![crate::runtime::ToolCallRequest {
                        call_id: "call_1".into(),
                        server: "echo".into(),
                        tool: "ping".into(),
                        arguments: json!({"msg": "hi"}),
                    }],
                    tokens_used: 10,
                })
            } else {
                Ok(ModelResponse {
                    content: Some("done".into()),
                    tool_calls: Vec::new(),
                    tokens_used: 10,
                })
            }
        }
    }

    let queue = Arc::new(InMemoryTaskQueue::new());
    let event = TriggerEvent::new(
        "test.tool",
        TriggerSource::Manual {
            actor: "test".into(),
        },
        json!({}),
    );
    queue
        .enqueue(TaskRecord::from_event(&event, StepBudget::default(), 0))
        .unwrap();

    let agg = McpToolAggregator::new(None);
    let policy = McpServerPolicy {
        server_name: "echo".into(),
        allowed_tools: vec!["ping".into()],
        denied_tools: vec![],
        max_calls_per_minute: 30,
        adaptive_valve_min: 5,
        adaptive_valve_step: 5,
        error_threshold: 3,
        risk_matrix: Default::default(),
    };
    agg.register_server(policy, Arc::new(EchoMcp)).unwrap();

    let provider = Arc::new(MultiTurnToolProvider {
        seen_messages: Mutex::new(Vec::new()),
    });
    let runner = TaskRunner::new(
        Arc::clone(&queue),
        Arc::clone(&provider),
        Arc::new(agg),
        "system",
        vec![],
    );

    let report = runner.run_next().unwrap().expect("task should run");
    assert_eq!(report.final_status, TaskStatus::Completed);

    let seen = provider.seen_messages.lock().unwrap();
    assert_eq!(seen.len(), 2);
    let turn2 = &seen[1];
    let tool_idx = turn2
        .iter()
        .position(|m| m.role == crate::runtime::ChatRole::Tool)
        .expect("turn 2 must include tool result message");
    assert!(tool_idx > 0);
    assert_eq!(
        turn2[tool_idx - 1].role,
        crate::runtime::ChatRole::Assistant,
        "assistant tool-call message must immediately precede role=tool even when content is None"
    );
    assert_eq!(turn2[tool_idx - 1].tool_calls.len(), 1);
    assert_eq!(turn2[tool_idx - 1].tool_calls[0].call_id, "call_1");
}
