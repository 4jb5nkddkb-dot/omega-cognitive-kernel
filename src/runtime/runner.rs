//! Bounded autonomous task execution loop connecting [`TaskQueue`], [`ModelProvider`],
//! and [`McpToolAggregator`] under hard [`StepBudget`] guardrails.

use crate::error::Result;
use crate::runtime::mcp_client::McpToolAggregator;
use crate::runtime::provider::{ChatMessage, ModelProvider, ModelRequest, ToolSpec};
use crate::runtime::queue::TaskQueue;
use crate::runtime::types::{BudgetUsage, BudgetVerdict, TaskRecord, TaskStatus};
use std::sync::Arc;
use std::time::Instant;

/// Summary returned after executing one claimed runtime task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskExecutionReport {
    /// Identifier of the executed task.
    pub task_id: uuid::Uuid,
    /// Causal trace identifier propagated through every tool call.
    pub trace_id: uuid::Uuid,
    /// Terminal status recorded in the [`TaskQueue`].
    pub final_status: TaskStatus,
    /// Final assistant output text, if the task completed normally.
    pub final_output: Option<String>,
    /// Resource usage accumulated during execution.
    pub usage: BudgetUsage,
    /// Number of MCP tool invocations attempted during execution.
    pub tool_calls_executed: usize,
    /// Terminal error or circuit-breaker message, if any.
    pub error: Option<String>,
}

/// Executes queued autonomous tasks through a model-agnostic [`ModelProvider`] and
/// policy-enforced [`McpToolAggregator`] while enforcing [`super::StepBudget`].
pub struct TaskRunner<Q, P> {
    queue: Arc<Q>,
    provider: Arc<P>,
    aggregator: Arc<McpToolAggregator>,
    system_prompt: String,
    available_tools: Vec<ToolSpec>,
}

impl<Q, P> TaskRunner<Q, P>
where
    Q: TaskQueue,
    P: ModelProvider,
{
    /// Construct a new [`TaskRunner`].
    pub fn new(
        queue: Arc<Q>,
        provider: Arc<P>,
        aggregator: Arc<McpToolAggregator>,
        system_prompt: impl Into<String>,
        available_tools: Vec<ToolSpec>,
    ) -> Self {
        Self {
            queue,
            provider,
            aggregator,
            system_prompt: system_prompt.into(),
            available_tools,
        }
    }

    /// Claim and execute the next queued task, returning `Ok(None)` if the queue is empty.
    pub fn run_next(&self) -> Result<Option<TaskExecutionReport>> {
        let Some(task) = self.queue.claim_next()? else {
            return Ok(None);
        };
        let report = self.execute_claimed(task)?;
        Ok(Some(report))
    }

    fn execute_claimed(&self, task: TaskRecord) -> Result<TaskExecutionReport> {
        let started = Instant::now();
        let mut usage = task.usage;
        let mut tool_calls_executed = 0usize;
        let mut messages = vec![
            ChatMessage::system(self.system_prompt.clone()),
            ChatMessage::user(format!("Topic: {}\nPayload: {}", task.topic, task.payload)),
        ];

        loop {
            usage.elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
            if let BudgetVerdict::Tripped(violation) = task.budget.check(&usage) {
                let reason = format!("budget circuit breaker tripped: {violation}");
                self.queue.update_status(
                    task.task_id,
                    TaskStatus::Tripped,
                    usage,
                    Some(reason.clone()),
                )?;
                return Ok(TaskExecutionReport {
                    task_id: task.task_id,
                    trace_id: task.trace_id,
                    final_status: TaskStatus::Tripped,
                    final_output: None,
                    usage,
                    tool_calls_executed,
                    error: Some(reason),
                });
            }

            let step_start = Instant::now();
            let request = ModelRequest {
                model: None,
                messages: messages.clone(),
                tools: self.available_tools.clone(),
                temperature: Some(0.0),
            };
            let response = match self.provider.complete(&request) {
                Ok(resp) => resp,
                Err(error) => {
                    let reason = format!("model provider failed: {error}");
                    self.queue.update_status(
                        task.task_id,
                        TaskStatus::Failed,
                        usage,
                        Some(reason.clone()),
                    )?;
                    return Ok(TaskExecutionReport {
                        task_id: task.task_id,
                        trace_id: task.trace_id,
                        final_status: TaskStatus::Failed,
                        final_output: None,
                        usage,
                        tool_calls_executed,
                        error: Some(reason),
                    });
                }
            };

            let step_elapsed = step_start.elapsed().as_millis().min(u64::MAX as u128) as u64;
            usage.record_step(response.tokens_used, step_elapsed);
            usage.elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;

            if response.tool_calls.is_empty() {
                if let BudgetVerdict::Tripped(violation) = task.budget.check(&usage) {
                    let reason = format!("budget circuit breaker tripped: {violation}");
                    self.queue.update_status(
                        task.task_id,
                        TaskStatus::Tripped,
                        usage,
                        Some(reason.clone()),
                    )?;
                    return Ok(TaskExecutionReport {
                        task_id: task.task_id,
                        trace_id: task.trace_id,
                        final_status: TaskStatus::Tripped,
                        final_output: None,
                        usage,
                        tool_calls_executed,
                        error: Some(reason),
                    });
                }
                self.queue
                    .update_status(task.task_id, TaskStatus::Completed, usage, None)?;
                return Ok(TaskExecutionReport {
                    task_id: task.task_id,
                    trace_id: task.trace_id,
                    final_status: TaskStatus::Completed,
                    final_output: response.content,
                    usage,
                    tool_calls_executed,
                    error: None,
                });
            }

            if let Some(text) = &response.content {
                messages.push(ChatMessage::assistant(text.clone()));
            }

            for call in response.tool_calls {
                tool_calls_executed += 1;
                let tool_output = match self.aggregator.invoke(
                    task.trace_id,
                    task.task_id,
                    &call.server,
                    &call.tool,
                    &call.arguments,
                ) {
                    Ok(value) => value.to_string(),
                    Err(error) => format!("{{\"error\": {:?}}}", error.to_string()),
                };
                messages.push(ChatMessage::tool_result(call.call_id, tool_output));
            }
        }
    }
}

#[cfg(test)]
mod tests {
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
}
