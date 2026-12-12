//! Bounded autonomous task execution loop connecting [`TaskQueue`], [`ModelProvider`],
//! and [`McpToolAggregator`] under hard [`StepBudget`] guardrails.

use crate::error::Result;
use crate::runtime::approvals::{ApprovalStore, DEFAULT_APPROVAL_TTL_SECS};
use crate::runtime::mcp_client::McpToolAggregator;
use crate::runtime::memory_store::{MemoryEntry, MemoryProvider, MemoryQuery};
use crate::runtime::metacognition::{
    CharterVerdict, PositiveCharter, QueueCounts, SelfAwarenessSnapshot, SelfModel, SelfModelStore,
};
use crate::runtime::provider::{ChatMessage, ModelProvider, ModelRequest, ToolSpec};
use crate::runtime::queue::TaskQueue;
use crate::runtime::reflection::{BoundedReflector, ReflectionOutcome, ReflectionPolicy};
use crate::runtime::risk::ToolRiskTier;
use crate::runtime::trace::{TraceLog, TraceStage};
use crate::runtime::types::{BudgetUsage, BudgetVerdict, TaskRecord, TaskStatus};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WaitingApprovalCheckpoint {
    messages: Vec<ChatMessage>,
    pending_calls: Vec<crate::runtime::provider::ToolCallRequest>,
}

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
    trace_log: Option<Arc<TraceLog>>,
    memory_provider: Option<Arc<dyn MemoryProvider>>,
    approval_store: Option<Arc<ApprovalStore>>,
    approval_ttl_secs: u64,
    reflection_policy: Option<ReflectionPolicy>,
    positive_charter: Option<PositiveCharter>,
    self_model_store: Option<Arc<SelfModelStore>>,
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
            trace_log: None,
            memory_provider: None,
            approval_store: None,
            approval_ttl_secs: DEFAULT_APPROVAL_TTL_SECS,
            reflection_policy: None,
            positive_charter: None,
            self_model_store: None,
        }
    }

    /// Enable bounded structured reflection and automatic checkpoint rollback for failed
    /// `reversible_write` tool calls.
    pub fn with_reflection_policy(mut self, policy: ReflectionPolicy) -> Self {
        self.reflection_policy = Some(policy);
        self
    }

    /// Attach a persistent HITL [`ApprovalStore`] so `destructive` tool calls suspend into
    /// [`TaskStatus::WaitingApproval`] with a TTL ticket instead of failing immediately.
    pub fn with_approval_store(mut self, approval_store: Arc<ApprovalStore>) -> Self {
        self.approval_store = Some(approval_store);
        self
    }

    /// Configure the TTL (in seconds) assigned to newly created HITL approval tickets.
    pub fn with_approval_ttl_secs(mut self, ttl_secs: u64) -> Self {
        self.approval_ttl_secs = ttl_secs.max(1);
        self
    }

    /// Resume a task previously suspended in [`TaskStatus::WaitingApproval`] after its
    /// approval ticket has been approved by an operator.
    pub fn resume_waiting_task(&self, task_id: uuid::Uuid) -> Result<Option<TaskExecutionReport>> {
        let Some(task) = self.queue.get(task_id)? else {
            return Ok(None);
        };
        if task.status != TaskStatus::WaitingApproval {
            return Ok(None);
        }
        let report = self.execute_claimed(task)?;
        Ok(Some(report))
    }

    /// Attach a durable [`TraceLog`] to record `Trigger -> Memory -> Plan -> Tool -> Outcome` spans.
    pub fn with_trace_log(mut self, trace_log: Arc<TraceLog>) -> Self {
        self.trace_log = Some(trace_log);
        self
    }

    /// Attach a cross-session [`MemoryProvider`] for pre-task recall and post-task consolidation.
    pub fn with_memory_provider(mut self, memory_provider: Arc<dyn MemoryProvider>) -> Self {
        self.memory_provider = Some(memory_provider);
        self
    }

    /// Enable deterministic [`PositiveCharter`] alignment checks on tool calls and final outputs.
    pub fn with_positive_charter(mut self, charter: PositiveCharter) -> Self {
        self.positive_charter = Some(charter);
        self
    }

    /// Attach a [`SelfModelStore`] so the runner injects live self-awareness context before
    /// planning and persists updated reliability telemetry after task completion.
    pub fn with_self_model_store(mut self, store: Arc<SelfModelStore>) -> Self {
        self.self_model_store = Some(store);
        self
    }

    fn record_lesson(&self, task: &TaskRecord, source: &str, title: String, detail: &str) {
        if let Some(memory) = &self.memory_provider {
            let entry = MemoryEntry::new(
                source,
                title,
                detail.to_string(),
                vec![task.topic.clone(), "lesson".into(), source.into()],
                0.9,
            )
            .with_trace(task.trace_id);
            let _ = memory.store(entry);
        }
    }

    fn refresh_self_model(&self) {
        let Some(store) = &self.self_model_store else {
            return;
        };
        let counts = QueueCounts {
            queued: self.queue.count_by_status(TaskStatus::Queued).unwrap_or(0),
            running: self.queue.count_by_status(TaskStatus::Running).unwrap_or(0),
            waiting_approval: self
                .queue
                .count_by_status(TaskStatus::WaitingApproval)
                .unwrap_or(0),
            completed: self
                .queue
                .count_by_status(TaskStatus::Completed)
                .unwrap_or(0),
            failed: self.queue.count_by_status(TaskStatus::Failed).unwrap_or(0),
            tripped: self.queue.count_by_status(TaskStatus::Tripped).unwrap_or(0),
        };
        let _ = store.refresh_and_save(
            self.trace_log.as_deref(),
            self.approval_store.as_deref(),
            counts,
        );
    }

    fn emit_span(
        &self,
        task: &TaskRecord,
        stage: TraceStage,
        label: impl Into<String>,
        detail: impl Into<String>,
        duration_ms: u64,
        ok: bool,
    ) {
        if let Some(log) = &self.trace_log {
            let _ = log.record_span(
                task.trace_id,
                task.task_id,
                stage,
                label,
                detail,
                duration_ms,
                ok,
            );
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

    fn execute_claimed(&self, mut task: TaskRecord) -> Result<TaskExecutionReport> {
        let started = Instant::now();
        let mut usage = task.usage;
        let mut tool_calls_executed = 0usize;
        let mut had_tool_failure = false;
        let mut reflector = self.reflection_policy.map(BoundedReflector::new);

        let restored_checkpoint = task
            .resume_checkpoint
            .take()
            .and_then(|raw| serde_json::from_value::<WaitingApprovalCheckpoint>(raw).ok());
        let mut pending_calls: Vec<crate::runtime::provider::ToolCallRequest>;
        let mut messages: Vec<ChatMessage>;
        let initial_self_model: Option<SelfAwarenessSnapshot> =
            self.self_model_store.as_ref().and_then(|store| {
                store.load().ok().flatten().or_else(|| {
                    SelfModel::refresh_from_runtime(
                        self.trace_log.as_deref(),
                        self.approval_store.as_deref(),
                        QueueCounts::default(),
                    )
                    .ok()
                })
            });

        if let Some(cp) = restored_checkpoint {
            messages = cp.messages;
            pending_calls = cp.pending_calls;
            let _ = self.queue.save_resume_checkpoint(task.task_id, None);
        } else {
            pending_calls = Vec::new();
            self.emit_span(
                &task,
                TraceStage::Trigger,
                task.topic.clone(),
                task.payload.to_string(),
                0,
                true,
            );

            messages = vec![ChatMessage::system(self.system_prompt.clone())];
            if let Some(snap) = &initial_self_model {
                let ctx = snap.to_system_context();
                self.emit_span(
                    &task,
                    TraceStage::Plan,
                    "self_model",
                    format!(
                        "health_bps={} tools={} limitations={}",
                        snap.health_score_bps,
                        snap.tool_reliability.len(),
                        snap.known_limitations.len()
                    ),
                    0,
                    true,
                );
                messages.push(ChatMessage::system(ctx));
            }
            if let Some(memory) = &self.memory_provider {
                let mem_start = Instant::now();
                let mut query = MemoryQuery::new(task.topic.clone());
                query.limit = 5;
                match memory.recall(&query) {
                    Ok(hits) => {
                        let mem_ms = mem_start.elapsed().as_millis().min(u64::MAX as u128) as u64;
                        self.emit_span(
                            &task,
                            TraceStage::Memory,
                            "recall",
                            format!("recalled {} entries", hits.len()),
                            mem_ms,
                            true,
                        );
                        if !hits.is_empty() {
                            let context = hits
                                .iter()
                                .map(|h| format!("- {}: {}", h.entry.title, h.entry.content))
                                .collect::<Vec<_>>()
                                .join("\n");
                            messages.push(ChatMessage::system(format!(
                                "Recalled long-term memory:\n{context}"
                            )));
                        }
                    }
                    Err(error) => {
                        let mem_ms = mem_start.elapsed().as_millis().min(u64::MAX as u128) as u64;
                        self.emit_span(
                            &task,
                            TraceStage::Memory,
                            "recall",
                            format!("memory recall failed: {error}"),
                            mem_ms,
                            false,
                        );
                    }
                }
            }
            messages.push(ChatMessage::user(format!(
                "Topic: {}\nPayload: {}",
                task.topic, task.payload
            )));
        }

        loop {
            usage.elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
            if let BudgetVerdict::Tripped(violation) = task.budget.check(&usage) {
                let reason = format!("budget circuit breaker tripped: {violation}");
                self.emit_span(
                    &task,
                    TraceStage::Outcome,
                    "tripped",
                    reason.clone(),
                    usage.elapsed_ms,
                    false,
                );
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

            if pending_calls.is_empty() {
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
                        let step_elapsed =
                            step_start.elapsed().as_millis().min(u64::MAX as u128) as u64;
                        self.emit_span(
                            &task,
                            TraceStage::Plan,
                            self.provider.provider_name(),
                            reason.clone(),
                            step_elapsed,
                            false,
                        );
                        self.emit_span(
                            &task,
                            TraceStage::Outcome,
                            "failed",
                            reason.clone(),
                            started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                            false,
                        );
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
                self.emit_span(
                    &task,
                    TraceStage::Plan,
                    self.provider.provider_name(),
                    format!(
                        "step={} tokens={} tool_calls={}",
                        usage.steps,
                        response.tokens_used,
                        response.tool_calls.len()
                    ),
                    step_elapsed,
                    true,
                );

                if response.tool_calls.is_empty() {
                    if let BudgetVerdict::Tripped(violation) = task.budget.check(&usage) {
                        let reason = format!("budget circuit breaker tripped: {violation}");
                        self.emit_span(
                            &task,
                            TraceStage::Outcome,
                            "tripped",
                            reason.clone(),
                            usage.elapsed_ms,
                            false,
                        );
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
                    if let Some(charter) = &self.positive_charter {
                        let out_text = response.content.as_deref().unwrap_or("");
                        if let CharterVerdict::Blocked { reason, .. } = charter
                            .evaluate_final_output(out_text, had_tool_failure, tool_calls_executed)
                        {
                            self.record_lesson(
                                &task,
                                "charter_lesson",
                                format!("Honesty guard triggered on {}", task.topic),
                                &reason,
                            );
                            self.emit_span(
                                &task,
                                TraceStage::Outcome,
                                "charter_honesty_guard",
                                reason.clone(),
                                usage.elapsed_ms,
                                false,
                            );
                            self.queue.update_status(
                                task.task_id,
                                TaskStatus::Failed,
                                usage,
                                Some(reason.clone()),
                            )?;
                            self.refresh_self_model();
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
                    }
                    let is_idle_heartbeat =
                        task.topic == "heartbeat.tick" && tool_calls_executed == 0;
                    if !is_idle_heartbeat {
                        if let Some(memory) = &self.memory_provider {
                            if let Some(summary_text) = &response.content {
                                let entry = MemoryEntry::new(
                                    "runtime",
                                    format!("Task {}", task.topic),
                                    summary_text.clone(),
                                    vec![task.topic.clone()],
                                    0.7,
                                )
                                .with_trace(task.trace_id);
                                let _ = memory.store(entry);
                                let _ = memory.consolidate(0.95, 0.05);
                            }
                        }
                    }
                    self.emit_span(
                        &task,
                        TraceStage::Outcome,
                        "completed",
                        response
                            .content
                            .clone()
                            .unwrap_or_else(|| "completed without text output".into()),
                        usage.elapsed_ms,
                        true,
                    );
                    self.queue
                        .update_status(task.task_id, TaskStatus::Completed, usage, None)?;
                    self.refresh_self_model();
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

                if !response.tool_calls.is_empty() {
                    messages.push(ChatMessage::assistant_with_tool_calls(
                        response.content.clone().unwrap_or_default(),
                        response.tool_calls.clone(),
                    ));
                } else if let Some(text) = &response.content {
                    messages.push(ChatMessage::assistant(text.clone()));
                }
                pending_calls = response.tool_calls;
            }

            let calls_to_run = std::mem::take(&mut pending_calls);
            for (idx, call) in calls_to_run.iter().enumerate() {
                let base_risk_tier = self
                    .aggregator
                    .classify_tool(&call.server, &call.tool)
                    .unwrap_or(ToolRiskTier::Destructive);
                let degraded_by_self_model = initial_self_model
                    .as_ref()
                    .is_some_and(|sm| sm.is_tool_degraded(&call.server, &call.tool))
                    && base_risk_tier != ToolRiskTier::Destructive;
                let risk_tier = if degraded_by_self_model {
                    self.emit_span(
                        &task,
                        TraceStage::Plan,
                        "self_model_degrade",
                        format!(
                            "degraded tool '{}/{}' tightened from {} to destructive",
                            call.server,
                            call.tool,
                            base_risk_tier.as_str()
                        ),
                        0,
                        true,
                    );
                    ToolRiskTier::Destructive
                } else {
                    base_risk_tier
                };
                if let Some(charter) = &self.positive_charter {
                    if let CharterVerdict::Blocked { reason, .. } = charter.evaluate_tool_call(
                        &call.server,
                        &call.tool,
                        &call.arguments,
                        risk_tier,
                    ) {
                        self.record_lesson(
                            &task,
                            "charter_lesson",
                            format!("Blocked unsafe action on {}", task.topic),
                            &reason,
                        );
                        self.emit_span(
                            &task,
                            TraceStage::Outcome,
                            "charter_blocked",
                            reason.clone(),
                            usage.elapsed_ms,
                            false,
                        );
                        self.queue.update_status(
                            task.task_id,
                            TaskStatus::Failed,
                            usage,
                            Some(reason.clone()),
                        )?;
                        self.refresh_self_model();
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
                }
                let mut approved_ticket_id = None;
                if let Some(approvals) = &self.approval_store {
                    if risk_tier == ToolRiskTier::Destructive {
                        if let Some(ticket) = approvals.consume_approved_for_call(
                            task.task_id,
                            &call.server,
                            &call.tool,
                        )? {
                            approved_ticket_id = Some(ticket.ticket_id);
                        } else {
                            let ticket = approvals.create_ticket(
                                task.trace_id,
                                task.task_id,
                                call.server.clone(),
                                call.tool.clone(),
                                call.arguments.clone(),
                                format!(
                                    "approval_required: destructive tool '{}/{}'",
                                    call.server, call.tool
                                ),
                                self.approval_ttl_secs,
                            )?;
                            let checkpoint = WaitingApprovalCheckpoint {
                                messages: messages.clone(),
                                pending_calls: calls_to_run[idx..].to_vec(),
                            };
                            let cp_val = serde_json::to_value(&checkpoint).map_err(|e| {
                                crate::OmegaError::Persist(format!(
                                    "serialize WaitingApprovalCheckpoint: {e}"
                                ))
                            })?;
                            self.queue
                                .save_resume_checkpoint(task.task_id, Some(cp_val))?;
                            let reason = format!("waiting_approval:{}", ticket.ticket_id);
                            self.emit_span(
                                &task,
                                TraceStage::Outcome,
                                "waiting_approval",
                                reason.clone(),
                                usage.elapsed_ms,
                                false,
                            );
                            self.queue.update_status(
                                task.task_id,
                                TaskStatus::WaitingApproval,
                                usage,
                                Some(reason.clone()),
                            )?;
                            return Ok(TaskExecutionReport {
                                task_id: task.task_id,
                                trace_id: task.trace_id,
                                final_status: TaskStatus::WaitingApproval,
                                final_output: None,
                                usage,
                                tool_calls_executed,
                                error: Some(reason),
                            });
                        }
                    }
                }

                tool_calls_executed += 1;
                let tool_start = Instant::now();
                let (invoke_res, checkpoint_id) =
                    self.aggregator.invoke_with_approval_and_checkpoint(
                        task.trace_id,
                        task.task_id,
                        &call.server,
                        &call.tool,
                        &call.arguments,
                        approved_ticket_id,
                    );
                let (tool_output, ok, err_text) = match invoke_res {
                    Ok(value) => (value.to_string(), true, None),
                    Err(error) => {
                        had_tool_failure = true;
                        let msg = error.to_string();
                        (format!("{{\"error\": {:?}}}", msg), false, Some(msg))
                    }
                };
                let tool_ms = tool_start.elapsed().as_millis().min(u64::MAX as u128) as u64;
                self.emit_span(
                    &task,
                    TraceStage::Tool,
                    format!("{}/{}", call.server, call.tool),
                    tool_output.clone(),
                    tool_ms,
                    ok,
                );
                messages.push(ChatMessage::tool_result(call.call_id.clone(), tool_output));

                if let Some(ref_engine) = reflector.as_mut() {
                    if ok {
                        ref_engine.record_success();
                    } else if risk_tier == ToolRiskTier::ReversibleWrite {
                        let err_msg = err_text.as_deref().unwrap_or("unknown tool error");
                        match ref_engine.evaluate_failure(
                            &call.server,
                            &call.tool,
                            err_msg,
                            checkpoint_id,
                        ) {
                            ReflectionOutcome::RetryWithPrompt { prompt, .. } => {
                                self.emit_span(
                                    &task,
                                    TraceStage::Plan,
                                    "reflection",
                                    prompt.clone(),
                                    0,
                                    false,
                                );
                                messages.push(ChatMessage::system(prompt));
                            }
                            ReflectionOutcome::EscalateAndRollback {
                                checkpoint_id,
                                reason,
                                ..
                            } => {
                                if ref_engine.policy().rollback_on_exhaustion {
                                    if let Some(cp_id) = checkpoint_id {
                                        self.aggregator.rollback_checkpoint(cp_id, &reason)?;
                                    }
                                }
                                let final_reason = format!("rolled_back: {reason}");
                                self.record_lesson(
                                    &task,
                                    "reflection_lesson",
                                    format!("Rollback lesson on {}", task.topic),
                                    &final_reason,
                                );
                                self.emit_span(
                                    &task,
                                    TraceStage::Outcome,
                                    "rolled_back",
                                    final_reason.clone(),
                                    usage.elapsed_ms,
                                    false,
                                );
                                self.queue.update_status(
                                    task.task_id,
                                    TaskStatus::Tripped,
                                    usage,
                                    Some(final_reason.clone()),
                                )?;
                                return Ok(TaskExecutionReport {
                                    task_id: task.task_id,
                                    trace_id: task.trace_id,
                                    final_status: TaskStatus::Tripped,
                                    final_output: None,
                                    usage,
                                    tool_calls_executed,
                                    error: Some(final_reason),
                                });
                            }
                        }
                    }
                }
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
        let policy =
            McpServerPolicy::new("notes").with_risk_matrix(ToolRiskMatrix::strict_default());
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
                ToolRiskMatrix::strict_default()
                    .with_rule("summarize", ToolRiskTier::ReversibleWrite),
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
                ToolRiskMatrix::strict_default()
                    .with_rule("summarize", ToolRiskTier::ReversibleWrite),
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
        let approvals =
            Arc::new(ApprovalStore::open(dir.join("approvals.json")).expect("approvals"));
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
        let dir =
            std::env::temp_dir().join(format!("omega-runner-selfmodel-{}", crate::new_uuid()));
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
}
