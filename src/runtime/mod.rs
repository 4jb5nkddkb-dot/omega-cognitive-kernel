//! Autonomous Agent Runtime contracts, event bus, durable task queue, model-agnostic
//! reasoning providers, outbound MCP tool aggregation, and step-budget guardrails.
//!
//! This module provides the `v2.2.0` building blocks for running `omega-cognitive-kernel`
//! as an event-driven, crash-recoverable background runtime while keeping `no_std`,
//! `wasm32`, and Rust 1.89 MSRV core boundaries untouched.

pub mod agent_bridge;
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

pub use agent_bridge::ModelProviderReasoningAdapter;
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

/// RAII advisory file-lock guard backed by `fs2::FileExt` (explicitly unlocked on drop
/// so concurrent `fork()` windows cannot keep a closed descriptor's `flock` alive).
#[derive(Debug)]
pub struct StateFileLockGuard {
    file: std::fs::File,
}

impl Drop for StateFileLockGuard {
    fn drop(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            use fs2::FileExt;
            let _ = FileExt::unlock(&self.file);
        }
    }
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
    Ok(StateFileLockGuard { file })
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
    {
        const MAX_TRANSIENT_RETRIES: u32 = 3;
        let mut attempt = 0u32;
        loop {
            match file.try_lock_exclusive() {
                Ok(()) => break,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && attempt < MAX_TRANSIENT_RETRIES =>
                {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(error) => {
                    return Err(crate::error::OmegaError::ExecutionBlocked(format!(
                        "another omega-kernel daemon is already running for state_dir {} ({error})",
                        state_dir.display()
                    )));
                }
            }
        }
    }
    Ok(StateFileLockGuard { file })
}

/// Probe whether an `omega-kernel daemon` process currently holds `<state_dir>/daemon.lock`.
///
/// Opens the lock file read-only and attempts a non-blocking shared lock without mutating
/// or creating `state_dir`. Returns `false` if the lock file is missing or unlocked.
pub fn is_daemon_running(state_dir: &std::path::Path) -> bool {
    let lock_path = state_dir.join("daemon.lock");
    if !lock_path.exists() {
        return false;
    }
    let Ok(file) = std::fs::File::open(&lock_path) else {
        return false;
    };
    #[cfg(not(target_arch = "wasm32"))]
    {
        use fs2::FileExt;
        match FileExt::try_lock_shared(&file) {
            Ok(()) => {
                let _ = FileExt::unlock(&file);
                false
            }
            Err(_) => true,
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = file;
        false
    }
}

/// Count unconsumed complete JSONL events in `<state_dir>/events_inbox.jsonl` beyond
/// `<state_dir>/events_inbox.offset`, matching the daemon's `InboxConsumer` semantics.
pub fn count_pending_inbox_events(state_dir: &std::path::Path) -> usize {
    use std::io::{Read, Seek, SeekFrom};

    let inbox_path = state_dir.join("events_inbox.jsonl");
    if !inbox_path.exists() {
        return 0;
    }
    let Ok(meta) = std::fs::metadata(&inbox_path) else {
        return 0;
    };
    let file_len = meta.len();
    let offset = std::fs::read_to_string(state_dir.join("events_inbox.offset"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let effective_offset = if file_len < offset { 0 } else { offset };
    if file_len == effective_offset {
        return 0;
    }

    let Ok(mut file) = std::fs::File::open(&inbox_path) else {
        return 0;
    };
    if file.seek(SeekFrom::Start(effective_offset)).is_err() {
        return 0;
    }
    let mut raw = Vec::new();
    if file.read_to_end(&mut raw).is_err() {
        return 0;
    }
    let Some(last_nl) = raw.iter().rposition(|&b| b == b'\n') else {
        return 0;
    };
    let complete = String::from_utf8_lossy(&raw[..=last_nl]);
    complete.lines().filter(|l| !l.trim().is_empty()).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_running_probe_tracks_lock_lifecycle() {
        let dir = std::env::temp_dir().join(format!("omega_daemon_probe_{}", crate::new_uuid()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!is_daemon_running(&dir));

        let lock = try_acquire_daemon_lock(&dir).expect("acquire daemon lock");
        assert!(is_daemon_running(&dir));

        drop(lock);
        assert!(!is_daemon_running(&dir));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn count_pending_inbox_events_respects_offset_and_partial_lines() {
        let dir = std::env::temp_dir().join(format!("omega_inbox_count_{}", crate::new_uuid()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");

        assert_eq!(count_pending_inbox_events(&dir), 0);

        let line1 = "{\"topic\":\"a\"}\n";
        let line2 = "{\"topic\":\"b\"}\n";
        let partial = "{\"topic\":\"c\"";
        std::fs::write(
            dir.join("events_inbox.jsonl"),
            format!("{line1}{line2}{partial}"),
        )
        .expect("write inbox");
        assert_eq!(count_pending_inbox_events(&dir), 2);

        std::fs::write(dir.join("events_inbox.offset"), line1.len().to_string())
            .expect("write offset");
        assert_eq!(count_pending_inbox_events(&dir), 1);

        std::fs::write(
            dir.join("events_inbox.offset"),
            (line1.len() + line2.len()).to_string(),
        )
        .expect("write offset at line2");
        assert_eq!(count_pending_inbox_events(&dir), 0);

        // Stale offset larger than file length (after rotation/truncation) resets to 0.
        std::fs::write(dir.join("events_inbox.offset"), "999999").expect("write stale offset");
        assert_eq!(count_pending_inbox_events(&dir), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
