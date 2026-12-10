//! Autonomous Agent Runtime contracts, event bus, durable task queue, model-agnostic
//! reasoning providers, outbound MCP tool aggregation, and step-budget guardrails.
//!
//! This module provides the `v2.2.0` building blocks for running `omega-cognitive-kernel`
//! as an event-driven, crash-recoverable background runtime while keeping `no_std`,
//! `wasm32`, and Rust 1.89 MSRV core boundaries untouched.

pub mod approvals;
#[cfg(any(feature = "runtime", feature = "async"))]
#[cfg_attr(docsrs, doc(cfg(any(feature = "runtime", feature = "async"))))]
pub mod bus;
pub mod mcp_client;
pub mod memory_store;
pub mod metacognition;
pub mod provider;
pub mod queue;
pub mod reflection;
pub mod risk;
pub mod runner;
pub mod sensors;
#[cfg(feature = "sqlite")]
#[cfg_attr(docsrs, doc(cfg(feature = "sqlite")))]
pub mod sqlite_queue;
pub mod trace;
pub mod types;

#[cfg(feature = "ureq")]
#[cfg_attr(docsrs, doc(cfg(feature = "ureq")))]
pub use approvals::HttpApprovalNotifier;
pub use approvals::{
    ApprovalNotifier, ApprovalStatus, ApprovalStore, ApprovalTicket, DEFAULT_APPROVAL_TTL_SECS,
};
#[cfg(any(feature = "runtime", feature = "async"))]
#[cfg_attr(docsrs, doc(cfg(any(feature = "runtime", feature = "async"))))]
pub use bus::{EventBus, EventSubscription};
#[cfg(feature = "ureq")]
#[cfg_attr(docsrs, doc(cfg(feature = "ureq")))]
pub use mcp_client::HttpMcpTransport;
#[cfg(any(unix, windows))]
pub use mcp_client::StdioMcpTransport;
pub use mcp_client::{
    McpServerPolicy, McpServerTransport, McpToolAggregator, McpTransport, ToolAuditRecord,
};
#[cfg(feature = "sqlite")]
#[cfg_attr(docsrs, doc(cfg(feature = "sqlite")))]
pub use memory_store::SqliteMemoryStore;
pub use memory_store::{
    ConsolidationReport, InMemoryVectorIndex, MarkdownMemoryStore, MemoryEntry, MemoryHit,
    MemoryProvider, MemoryQuery, VectorIndex,
};
pub use metacognition::{
    CharterPrinciple, CharterVerdict, PositiveCharter, QueueCounts, SelfAwarenessSnapshot,
    SelfModel, SelfModelStore, ToolReliability,
};
#[cfg(feature = "ureq")]
#[cfg_attr(docsrs, doc(cfg(feature = "ureq")))]
pub use provider::OpenAiCompatibleProvider;
pub use provider::{
    parse_openai_chat_response, split_qualified_tool_name, ChatMessage, ChatRole, ModelProvider,
    ModelRequest, ModelResponse, OpenAiCompatibleConfig, ToolCallRequest, ToolSpec,
};
pub use queue::{InMemoryTaskQueue, TaskQueue};
pub use reflection::{
    BoundedReflector, ReflectionOutcome, ReflectionPolicy, DEFAULT_MAX_REFLECTION_RETRIES,
};
pub use risk::{
    CheckpointHook, InMemoryCheckpointHook, RiskDecision, ToolCheckpointRecord, ToolRiskMatrix,
    ToolRiskTier,
};
pub use runner::{TaskExecutionReport, TaskRunner};
pub use sensors::{
    CronSchedule, CronSensor, FileWatchConfig, FileWatchSensor, WebhookConfig, WebhookOutcome,
    WebhookSensor, DEFAULT_FS_DEBOUNCE_MS, DEFAULT_MAX_WEBHOOK_BODY_BYTES,
};
#[cfg(feature = "sqlite")]
#[cfg_attr(docsrs, doc(cfg(feature = "sqlite")))]
pub use sqlite_queue::SqliteTaskQueue;
pub use trace::{
    extract_timelines_from_records, TraceLog, TraceSpanEntry, TraceStage, TraceTimeline,
};
pub use types::{
    BudgetUsage, BudgetVerdict, BudgetViolation, RuntimeConfig, StepBudget, TaskRecord, TaskStatus,
    TriggerEvent, TriggerSource, DEFAULT_EVENT_BUS_CAPACITY, DEFAULT_MAX_CONCURRENT_TASKS,
    DEFAULT_MAX_STEPS, DEFAULT_MAX_TOKENS, DEFAULT_WALL_CLOCK_TIMEOUT_MS,
};

/// RAII advisory file-lock guard backed by `fs2::FileExt` (automatically unlocked on drop).
#[derive(Debug)]
pub struct StateFileLockGuard {
    _file: std::fs::File,
}

/// Acquire an exclusive advisory lock on `<state_dir>/events_inbox.lock` for safe multi-process
/// appending and rotation of `events_inbox.jsonl`.
pub fn acquire_inbox_lock(state_dir: &std::path::Path) -> crate::error::Result<StateFileLockGuard> {
    #[cfg(not(target_arch = "wasm32"))]
    use fs2::FileExt;
    crate::private_fs::create_dir_all(state_dir).map_err(|error| {
        crate::error::OmegaError::Persist(format!("create runtime state_dir: {error}"))
    })?;
    let lock_path = state_dir.join("events_inbox.lock");
    let file = crate::private_fs::open_options()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|error| {
            crate::error::OmegaError::Persist(format!("open inbox lock file: {error}"))
        })?;
    #[cfg(not(target_arch = "wasm32"))]
    file.lock_exclusive()
        .map_err(|error| crate::error::OmegaError::Persist(format!("lock inbox file: {error}")))?;
    Ok(StateFileLockGuard { _file: file })
}

/// Atomically append a [`TriggerEvent`] to `<state_dir>/events_inbox.jsonl` under `events_inbox.lock`
/// and `fsync` before releasing the lock.
pub fn append_inbox_event(
    state_dir: &std::path::Path,
    event: &TriggerEvent,
) -> crate::error::Result<std::path::PathBuf> {
    use std::io::Write;
    let _lock = acquire_inbox_lock(state_dir)?;
    let inbox_path = state_dir.join("events_inbox.jsonl");
    let line = serde_json::to_string(event).map_err(|error| {
        crate::error::OmegaError::Persist(format!("serialize inbox event: {error}"))
    })?;
    let mut file = crate::private_fs::open_options()
        .create(true)
        .append(true)
        .open(&inbox_path)
        .map_err(|error| {
            crate::error::OmegaError::Persist(format!("open events_inbox.jsonl: {error}"))
        })?;
    writeln!(file, "{line}").map_err(|error| {
        crate::error::OmegaError::Persist(format!("write events_inbox.jsonl: {error}"))
    })?;
    file.sync_all().map_err(|error| {
        crate::error::OmegaError::Persist(format!("fsync events_inbox.jsonl: {error}"))
    })?;
    Ok(inbox_path)
}

/// Try to acquire an exclusive non-blocking daemon lock on `<state_dir>/daemon.lock`.
/// Fails closed if another `omega-kernel daemon` instance is already active for `state_dir`.
pub fn try_acquire_daemon_lock(
    state_dir: &std::path::Path,
) -> crate::error::Result<StateFileLockGuard> {
    #[cfg(not(target_arch = "wasm32"))]
    use fs2::FileExt;
    crate::private_fs::create_dir_all(state_dir).map_err(|error| {
        crate::error::OmegaError::Persist(format!("create runtime state_dir: {error}"))
    })?;
    let lock_path = state_dir.join("daemon.lock");
    let file = crate::private_fs::open_options()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|error| {
            crate::error::OmegaError::Persist(format!("open daemon lock file: {error}"))
        })?;
    #[cfg(not(target_arch = "wasm32"))]
    file.try_lock_exclusive().map_err(|error| {
        crate::error::OmegaError::ExecutionBlocked(format!(
            "another omega-kernel daemon is already running for state_dir {} ({error})",
            state_dir.display()
        ))
    })?;
    Ok(StateFileLockGuard { _file: file })
}
