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
mod tests;
