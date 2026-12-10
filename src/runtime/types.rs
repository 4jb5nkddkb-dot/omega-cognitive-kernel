//! Core configuration, event, task, and budget types for the autonomous agent runtime.

use crate::error::{OmegaError, Result};
use crate::types::UtcTimestamp;
use crate::{new_uuid, now_utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;
use std::path::PathBuf;
use uuid::Uuid;

/// Default maximum reasoning/tool steps allowed for a single autonomous task.
pub const DEFAULT_MAX_STEPS: u32 = 16;
/// Default maximum LLM tokens allowed for a single autonomous task.
pub const DEFAULT_MAX_TOKENS: u64 = 64_000;
/// Default wall-clock execution limit (in milliseconds) for a single autonomous task.
pub const DEFAULT_WALL_CLOCK_TIMEOUT_MS: u64 = 60_000;
/// Default capacity for the in-process broadcast [`super::EventBus`].
pub const DEFAULT_EVENT_BUS_CAPACITY: usize = 256;
/// Default number of tasks the runtime may execute concurrently.
pub const DEFAULT_MAX_CONCURRENT_TASKS: usize = 4;

/// Hard execution guardrails enforced on every autonomous runtime task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepBudget {
    /// Maximum number of reasoning/execution steps before circuit-breaking.
    pub max_steps: u32,
    /// Maximum cumulative token budget before circuit-breaking.
    pub max_tokens: u64,
    /// Maximum wall-clock runtime in milliseconds before circuit-breaking.
    pub wall_clock_timeout_ms: u64,
}

impl Default for StepBudget {
    fn default() -> Self {
        Self {
            max_steps: DEFAULT_MAX_STEPS,
            max_tokens: DEFAULT_MAX_TOKENS,
            wall_clock_timeout_ms: DEFAULT_WALL_CLOCK_TIMEOUT_MS,
        }
    }
}

impl StepBudget {
    /// Validate that every budget limit is strictly positive.
    pub fn validate(&self) -> Result<()> {
        if self.max_steps == 0 {
            return Err(OmegaError::Config(
                "StepBudget.max_steps must be greater than 0".into(),
            ));
        }
        if self.max_tokens == 0 {
            return Err(OmegaError::Config(
                "StepBudget.max_tokens must be greater than 0".into(),
            ));
        }
        if self.wall_clock_timeout_ms == 0 {
            return Err(OmegaError::Config(
                "StepBudget.wall_clock_timeout_ms must be greater than 0".into(),
            ));
        }
        Ok(())
    }

    /// Evaluate current resource consumption against this budget.
    pub fn check(&self, usage: &BudgetUsage) -> BudgetVerdict {
        if usage.steps >= self.max_steps {
            return BudgetVerdict::Tripped(BudgetViolation::MaxStepsExceeded {
                used: usage.steps,
                limit: self.max_steps,
            });
        }
        if usage.tokens >= self.max_tokens {
            return BudgetVerdict::Tripped(BudgetViolation::TokenBudgetExceeded {
                used: usage.tokens,
                limit: self.max_tokens,
            });
        }
        if usage.elapsed_ms >= self.wall_clock_timeout_ms {
            return BudgetVerdict::Tripped(BudgetViolation::WallClockTimeoutExceeded {
                elapsed_ms: usage.elapsed_ms,
                limit_ms: self.wall_clock_timeout_ms,
            });
        }
        BudgetVerdict::Allowed
    }
}

/// Cumulative resource consumption recorded for a task.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetUsage {
    /// Steps executed so far.
    pub steps: u32,
    /// Tokens consumed so far.
    pub tokens: u64,
    /// Elapsed wall-clock duration in milliseconds.
    pub elapsed_ms: u64,
}

impl BudgetUsage {
    /// Record one additional step with its token and elapsed-time deltas using saturating arithmetic.
    pub fn record_step(&mut self, tokens_delta: u64, elapsed_delta_ms: u64) {
        self.steps = self.steps.saturating_add(1);
        self.tokens = self.tokens.saturating_add(tokens_delta);
        self.elapsed_ms = self.elapsed_ms.saturating_add(elapsed_delta_ms);
    }
}

/// Specific guardrail violated when a task trips its [`StepBudget`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BudgetViolation {
    /// Task reached or exceeded `max_steps`.
    MaxStepsExceeded {
        /// Steps already executed.
        used: u32,
        /// Configured step limit.
        limit: u32,
    },
    /// Task reached or exceeded `max_tokens`.
    TokenBudgetExceeded {
        /// Tokens already consumed.
        used: u64,
        /// Configured token limit.
        limit: u64,
    },
    /// Task reached or exceeded `wall_clock_timeout_ms`.
    WallClockTimeoutExceeded {
        /// Elapsed milliseconds so far.
        elapsed_ms: u64,
        /// Configured wall-clock timeout in milliseconds.
        limit_ms: u64,
    },
}

impl fmt::Display for BudgetViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MaxStepsExceeded { used, limit } => {
                write!(f, "max_steps exceeded ({used}/{limit})")
            }
            Self::TokenBudgetExceeded { used, limit } => {
                write!(f, "token_budget exceeded ({used}/{limit})")
            }
            Self::WallClockTimeoutExceeded {
                elapsed_ms,
                limit_ms,
            } => write!(
                f,
                "wall_clock_timeout_ms exceeded ({elapsed_ms}ms/{limit_ms}ms)"
            ),
        }
    }
}

/// Outcome of checking [`BudgetUsage`] against a [`StepBudget`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BudgetVerdict {
    /// Task remains within budget and may proceed.
    Allowed,
    /// Task hit a hard guardrail and must stop immediately.
    Tripped(BudgetViolation),
}

impl BudgetVerdict {
    /// Returns `true` if the task is allowed to continue.
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allowed)
    }
}

/// Top-level configuration for the autonomous agent runtime daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeConfig {
    /// Directory where durable queue, state, and audit files are stored.
    pub state_dir: PathBuf,
    /// Broadcast channel capacity for the in-process event bus.
    pub event_bus_capacity: usize,
    /// Default hard budget applied to newly enqueued tasks.
    pub default_budget: StepBudget,
    /// Maximum number of concurrent worker tasks.
    pub max_concurrent_tasks: usize,
    /// Whether persisted runtime state should be sealed with the encrypted vault.
    pub encrypt_state: bool,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            state_dir: PathBuf::from(".omega-runtime"),
            event_bus_capacity: DEFAULT_EVENT_BUS_CAPACITY,
            default_budget: StepBudget::default(),
            max_concurrent_tasks: DEFAULT_MAX_CONCURRENT_TASKS,
            encrypt_state: false,
        }
    }
}

impl RuntimeConfig {
    /// Validate runtime configuration invariants.
    pub fn validate(&self) -> Result<()> {
        if self.state_dir.as_os_str().is_empty() {
            return Err(OmegaError::Config(
                "RuntimeConfig.state_dir must not be empty".into(),
            ));
        }
        if self.event_bus_capacity == 0 {
            return Err(OmegaError::Config(
                "RuntimeConfig.event_bus_capacity must be greater than 0".into(),
            ));
        }
        if self.max_concurrent_tasks == 0 {
            return Err(OmegaError::Config(
                "RuntimeConfig.max_concurrent_tasks must be greater than 0".into(),
            ));
        }
        self.default_budget.validate()
    }
}

/// Origin that emitted a [`TriggerEvent`] into the runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TriggerSource {
    /// Periodic daemon heartbeat wake-up.
    Heartbeat,
    /// Scheduled cron expression trigger.
    Cron {
        /// Cron expression or schedule identifier.
        schedule: String,
    },
    /// File-system notification (`inotify` / `notify`).
    FileSystem {
        /// Observed path that changed.
        path: String,
    },
    /// Inbound HTTP webhook notification.
    Webhook {
        /// Logical webhook endpoint name.
        endpoint: String,
    },
    /// Continuation or child event emitted by another task.
    Subtask {
        /// Identifier of the parent task.
        parent_task_id: Uuid,
    },
    /// Explicit operator or CLI invocation.
    Manual {
        /// Operator or caller label.
        actor: String,
    },
}

/// Event routed through the runtime event bus to wake task execution on demand.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TriggerEvent {
    /// Unique identifier for this event.
    pub event_id: Uuid,
    /// End-to-end causal trace identifier propagated across memory, planning, and tool calls.
    pub trace_id: Uuid,
    /// Dot-delimited topic used for subscription routing (e.g. `heartbeat.tick`, `fs.inbox`).
    pub topic: String,
    /// Producer that generated this event.
    pub source: TriggerSource,
    /// Structured JSON payload carried by the event.
    pub payload: Value,
    /// UTC timestamp when the event was emitted.
    pub emitted_at: UtcTimestamp,
}

impl TriggerEvent {
    /// Create a new [`TriggerEvent`] with fresh `event_id`, `trace_id`, and current UTC timestamp.
    pub fn new(topic: impl Into<String>, source: TriggerSource, payload: Value) -> Self {
        Self {
            event_id: new_uuid(),
            trace_id: new_uuid(),
            topic: topic.into(),
            source,
            payload,
            emitted_at: now_utc(),
        }
    }

    /// Create a follow-up event that inherits an existing causal `trace_id`.
    pub fn with_trace(
        trace_id: Uuid,
        topic: impl Into<String>,
        source: TriggerSource,
        payload: Value,
    ) -> Self {
        Self {
            event_id: new_uuid(),
            trace_id,
            topic: topic.into(),
            source,
            payload,
            emitted_at: now_utc(),
        }
    }
}

/// Lifecycle state of a persisted runtime task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// Waiting in the queue to be claimed by a worker.
    Queued,
    /// Actively executing.
    Running,
    /// Suspended awaiting explicit human-in-the-loop (HITL) approval.
    WaitingApproval,
    /// Finished successfully.
    Completed,
    /// Terminated due to an execution error.
    Failed,
    /// Terminated by a hard budget or safety circuit breaker.
    Tripped,
}

impl TaskStatus {
    /// Stable lowercase string representation used for SQLite persistence and status views.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::WaitingApproval => "waiting_approval",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Tripped => "tripped",
        }
    }

    /// Parse a persisted status label back into [`TaskStatus`].
    pub fn parse_status(value: &str) -> Result<Self> {
        match value {
            "queued" => Ok(Self::Queued),
            "running" => Ok(Self::Running),
            "waiting_approval" => Ok(Self::WaitingApproval),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "tripped" => Ok(Self::Tripped),
            other => Err(OmegaError::Persist(format!(
                "unknown runtime task status: {other}"
            ))),
        }
    }

    /// Returns `true` if no further automated transitions are expected.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Tripped)
    }
}

/// Durable record of a single autonomous task tracked by the runtime queue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskRecord {
    /// Unique identifier for this task.
    pub task_id: Uuid,
    /// Causal trace identifier inherited from the originating [`TriggerEvent`].
    pub trace_id: Uuid,
    /// Originating [`TriggerEvent::event_id`].
    pub event_id: Uuid,
    /// Event topic that spawned this task.
    pub topic: String,
    /// Scheduling priority (higher values are claimed first; ties broken by FIFO creation order).
    pub priority: i32,
    /// Current lifecycle state.
    pub status: TaskStatus,
    /// Hard budget guardrails enforced on this task.
    pub budget: StepBudget,
    /// Cumulative resource usage recorded so far.
    pub usage: BudgetUsage,
    /// Structured JSON payload forwarded to the task runner.
    pub payload: Value,
    /// Most recent error or circuit-breaker reason, if any.
    pub last_error: Option<String>,
    /// UTC timestamp when the task was created.
    pub created_at: UtcTimestamp,
    /// UTC timestamp when the task was last updated.
    pub updated_at: UtcTimestamp,
    /// Number of times a worker has claimed this task.
    pub attempts: u32,
    /// Optional serialized runner checkpoint used to resume `WaitingApproval` tasks without
    /// re-running earlier tool steps or model turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_checkpoint: Option<Value>,
}

impl TaskRecord {
    /// Create a queued [`TaskRecord`] from an inbound [`TriggerEvent`].
    pub fn from_event(event: &TriggerEvent, budget: StepBudget, priority: i32) -> Self {
        let now = now_utc();
        Self {
            task_id: new_uuid(),
            trace_id: event.trace_id,
            event_id: event.event_id,
            topic: event.topic.clone(),
            priority,
            status: TaskStatus::Queued,
            budget,
            usage: BudgetUsage::default(),
            payload: event.payload.clone(),
            last_error: None,
            created_at: now,
            updated_at: now,
            attempts: 0,
            resume_checkpoint: None,
        }
    }

    /// Check whether this task's current [`BudgetUsage`] remains within its [`StepBudget`].
    pub fn check_budget(&self) -> BudgetVerdict {
        self.budget.check(&self.usage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn default_config_and_budget_validate() {
        let config = RuntimeConfig::default();
        config.validate().expect("default runtime config is valid");
        assert!(config
            .default_budget
            .check(&BudgetUsage::default())
            .is_allowed());
    }

    #[test]
    fn step_budget_trips_on_each_limit() {
        let budget = StepBudget {
            max_steps: 3,
            max_tokens: 1_000,
            wall_clock_timeout_ms: 5_000,
        };

        assert_eq!(
            budget.check(&BudgetUsage {
                steps: 3,
                tokens: 100,
                elapsed_ms: 100,
            }),
            BudgetVerdict::Tripped(BudgetViolation::MaxStepsExceeded { used: 3, limit: 3 })
        );

        assert_eq!(
            budget.check(&BudgetUsage {
                steps: 1,
                tokens: 1_000,
                elapsed_ms: 100,
            }),
            BudgetVerdict::Tripped(BudgetViolation::TokenBudgetExceeded {
                used: 1_000,
                limit: 1_000,
            })
        );

        assert_eq!(
            budget.check(&BudgetUsage {
                steps: 1,
                tokens: 100,
                elapsed_ms: 5_000,
            }),
            BudgetVerdict::Tripped(BudgetViolation::WallClockTimeoutExceeded {
                elapsed_ms: 5_000,
                limit_ms: 5_000,
            })
        );
    }

    #[test]
    fn runtime_config_rejects_zero_limits() {
        let bad_cap = RuntimeConfig {
            event_bus_capacity: 0,
            ..Default::default()
        };
        assert!(bad_cap.validate().is_err());

        let bad_steps = RuntimeConfig {
            default_budget: StepBudget {
                max_steps: 0,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(bad_steps.validate().is_err());
    }

    #[test]
    fn task_record_inherits_trace_id_from_event() {
        let event = TriggerEvent::new(
            "fs.inbox.created",
            TriggerSource::FileSystem {
                path: "/tmp/inbox/note.md".into(),
            },
            json!({"bytes": 42}),
        );
        let task = TaskRecord::from_event(&event, StepBudget::default(), 10);
        assert_eq!(task.trace_id, event.trace_id);
        assert_eq!(task.event_id, event.event_id);
        assert_eq!(task.status, TaskStatus::Queued);
        assert_eq!(task.priority, 10);
    }
}
