#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(feature = "std", doc = include_str!("../README.md"))]
#![cfg_attr(
    not(feature = "std"),
    doc = "Core cognitive-kernel types and algorithms that can run without the Rust standard library. Enable the `std` feature for persistence, configuration files, and the product-facing `Kernel` API."
)]
#![cfg_attr(docsrs, feature(doc_cfg))]

extern crate alloc;

use core::sync::atomic::{AtomicU32, Ordering};

static UUID_SEQUENCE: AtomicU32 = AtomicU32::new(1);

/// Generates unique identifiers across process restarts when `std` is enabled,
/// falling back to a monotonic process-local sequence in `no_std` or `wasm32` builds.
#[cfg(all(feature = "std", not(target_arch = "wasm32")))]
pub fn new_uuid() -> uuid::Uuid {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0) as u128;
    let pid = std::process::id() as u128;
    let sequence = UUID_SEQUENCE.fetch_add(1, Ordering::Relaxed) as u128;
    uuid::Uuid::from_u128((nanos << 64) | (pid << 32) | sequence)
}

/// Generates process-local identifiers without requiring an OS random source.
#[cfg(any(not(feature = "std"), target_arch = "wasm32"))]
pub fn new_uuid() -> uuid::Uuid {
    let sequence = UUID_SEQUENCE.fetch_add(1, Ordering::Relaxed) as u128;
    uuid::Uuid::from_u128(0x4f4d_4547_412d_4b45_524e_454c_0000_0000u128 | sequence)
}

/// Returns the current UTC time, or the Unix epoch when built without `std`.
pub fn now_utc() -> crate::types::UtcTimestamp {
    crate::types::UtcTimestamp::now()
}

/// Returns the current UTC time as RFC 3339, or the Unix epoch without `std`.
#[cfg(feature = "std")]
pub fn now_utc_string() -> alloc::string::String {
    now_utc().to_rfc3339()
}

#[cfg(not(feature = "std"))]
/// Returns the fixed Unix-epoch timestamp because `no_std` builds have no clock source.
pub fn now_utc_string() -> alloc::string::String {
    "1970-01-01T00:00:00+00:00".into()
}

#[doc(hidden)]
pub mod prelude {
    pub use alloc::{
        boxed::Box,
        format,
        string::{String, ToString},
        vec,
        vec::Vec,
    };
}

/// Adaptive Kernel Protocol v1 contract types and pure `no_std` state machine.
pub mod adaptive;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod api;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod audit;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod checkpoint;
/// Structured Computer Use runner, file kill switch, and JSONL trace (`computer-use` feature).
#[cfg(feature = "computer-use")]
pub mod computer_use;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod config;
#[cfg(all(feature = "std", feature = "toml"))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "std", feature = "toml"))))]
pub mod config_toml;
/// Bounded Autonomous Agent engine (`v6.0`: `AutonomyPolicy`, signed `AutonomyLease`, `PlanGraph`).
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub use omega_agent as agent;
/// Frozen `v5.0` and `v6.0` compatibility contract manifests (`no_std + alloc`).
pub use omega_core::contracts;
#[doc(hidden)]
pub mod critic;
/// Dual-brain Computer Use routing protocol (`FastActor` + `SlowPlanner` + risk gate).
pub mod dual_brain;
#[doc(hidden)]
pub use omega_core::error;
/// High-availability single-active leader lease management.
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod ha;
/// Shannon-entropy dead-loop and attractor watchdog wired into [`dual_brain::DualBrainRouter`].
pub use omega_core::introspect;
/// World-interaction layer for observation, prediction, decision-making, and execution.
pub mod l0;
/// Cognitive reflection, learning, and safely bounded policy-patching layer.
pub mod l1;
/// Meta-cognitive control, stability monitoring, and policy-gating layer.
pub mod l2;
#[doc(hidden)]
pub mod llm;
/// Memory stores and utilities for cases, strategies, and serialized weights.
pub mod memory;
/// Coordinates the L0, L1, and L2 layers for each kernel step.
pub mod orchestrator;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod persist;
#[cfg(feature = "std")]
mod private_fs;
/// Autonomous agent runtime contracts, async event bus, durable task queue, and budget guardrails.
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod runtime;
/// Authorization, action-boundary, and storage-protection APIs.
pub mod safety;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod task;
/// Optional OpenTelemetry OTLP/gRPC telemetry exporter.
#[cfg(all(feature = "std", feature = "otel"))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "std", feature = "otel"))))]
pub mod telemetry;
/// Shared domain and state types used by the public kernel API.
pub mod types;

#[cfg(feature = "std")]
pub use adaptive::{AdaptiveGuard, GuardProposalResult, GuardStats, ScopedAdaptiveGuard};
pub use adaptive::{Bridge, Experience, Memory, Signal, SignalHandler, Training};
#[cfg(feature = "std")]
pub use api::{
    replay_trajectory_file, Kernel, KernelMetricsSnapshot, KernelStatus, RunReport,
    TrajectoryReplayRow, TrajectoryReplaySummary, DEFAULT_MAX_TRAJECTORY_BYTES,
};
#[cfg(feature = "std")]
pub use audit::{AuditEvent, AuditLog, AuditRecord, AuditSummary, KernelEvent};
#[cfg(feature = "std")]
pub use config::{
    InterventionLevel, InterventionMode, InterventionPolicy, KernelConfig, L2Config, PrivacyConfig,
};
pub use critic::{Critic, ReflectionReport, RewardSignal, TrialBudget};
pub use error::{OmegaError, Result};
#[cfg(feature = "std")]
pub use ha::{
    InMemoryLeaseBackend, LeaseBackend, LeaseConfig, LeaseError, LeaseManager, LeaseState,
};
pub use orchestrator::{OmegaOrchestrator, StepResult};
#[cfg(all(feature = "std", feature = "async"))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "std", feature = "async"))))]
pub use persist::AsyncStateStore;
#[cfg(feature = "std")]
pub use persist::{KernelSnapshot, CURRENT_SCHEMA_VERSION, DEFAULT_STATE_PATH};
#[cfg(all(feature = "std", any(unix, windows)))]
pub use runtime::StdioMcpTransport;
#[cfg(feature = "std")]
pub use runtime::{
    ApprovalNotifier, ApprovalStatus, ApprovalStore, ApprovalTicket, BoundedReflector, BudgetUsage,
    BudgetVerdict, BudgetViolation, ChatMessage, ChatRole, CheckpointHook, ConsolidationReport,
    CronSchedule, CronSensor, FileWatchConfig, FileWatchSensor, InMemoryCheckpointHook,
    InMemoryTaskQueue, InMemoryVectorIndex, MarkdownMemoryStore, McpServerPolicy,
    McpServerTransport, McpToolAggregator, McpTransport, MemoryEntry, MemoryHit, MemoryProvider,
    MemoryQuery, ModelProvider, ModelProviderReasoningAdapter, ModelRequest, ModelResponse,
    OpenAiCompatibleConfig, ReflectionOutcome, ReflectionPolicy, RiskDecision, RuntimeConfig,
    StepBudget, TaskExecutionReport, TaskQueue, TaskRecord, TaskRunner, TaskStatus,
    ToolAuditRecord, ToolCallRequest, ToolCheckpointRecord, ToolRiskMatrix, ToolRiskTier, ToolSpec,
    TraceLog, TraceSpanEntry, TraceStage, TraceTimeline, TriggerEvent, TriggerSource, VectorIndex,
    WebhookConfig, WebhookOutcome, WebhookSensor,
};
#[cfg(any(feature = "runtime", feature = "async"))]
#[cfg_attr(docsrs, doc(cfg(any(feature = "runtime", feature = "async"))))]
pub use runtime::{EventBus, EventSubscription};
#[cfg(all(feature = "std", feature = "ureq"))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "std", feature = "ureq"))))]
pub use runtime::{HttpApprovalNotifier, HttpMcpTransport, OpenAiCompatibleProvider};
#[cfg(feature = "sqlite")]
#[cfg_attr(docsrs, doc(cfg(feature = "sqlite")))]
pub use runtime::{SqliteMemoryStore, SqliteTaskQueue};
#[cfg(feature = "std")]
pub use task::{
    run_bandit_task, run_l1_l2_factorial_benchmark, run_l2_benchmark, run_l2_benchmark_scenario,
    run_l2_benchmark_scenario_with_gate, run_l2_gain_matrix, BanditReport, FactorialArm,
    FactorialBenchmarkReport, FactorialEffect, FactorialRun, L2BenchmarkAggregate,
    L2BenchmarkReport, L2GainAssessment, L2GainMatrixReport, L2GainScenarioAssessment,
    L2GainSeedSet, L2PairedRun, PairedMeanDifference, L2_GAIN_DEFAULT_EPISODES,
    L2_GAIN_DEFAULT_RUNS, L2_GAIN_DEFAULT_STEPS, L2_GAIN_DISCOVERY_SEED, L2_GAIN_SCENARIOS,
    L2_GAIN_VALIDATION_SEED,
};
#[cfg(all(feature = "std", feature = "otel"))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "std", feature = "otel"))))]
pub use telemetry::{init_otel, OtelConfig, OtelError, OtelExporter};
pub use types::*;

// Public adapter surface — implement these to plug real world I/O into the kernel.
pub use contracts::{
    AutonomyLevel, V5ContractManifest, V6ContractManifest, AKASHIC_LEDGER_VERSION,
    ALAYA_MACRO_CONTRACT_VERSION, AUTONOMY_CONTRACT_VERSION, CONTRACT_SERIES, CORE_SURFACE_VERSION,
    MCP_SANDBOX_GATEWAY_VERSION, PLAN_GRAPH_CONTRACT_VERSION, POLICY_CONTRACT_VERSION,
    REASONING_ROUTER_CONTRACT_VERSION, SKILL_SCHEMA_VERSION, SNAPSHOT_SCHEMA_VERSION,
    TOOL_ORCHESTRATOR_CONTRACT_VERSION, V6_CONTRACT_SERIES, WEIGHTS_PAYLOAD_VERSION,
    WORKSPACE_LAYOUT_VERSION, WORLD_STATE_CONTRACT_VERSION,
};
pub use introspect::{EntropyReport, EntropyWatchdog};
pub use l0::bandit_decision::{BanditUcbDecisionMaker, BanditUcbSnapshot};
pub use l0::decision::{ConstrainedDecisionMaker, DecisionMaker};
#[cfg(feature = "async")]
#[cfg_attr(docsrs, doc(cfg(feature = "async")))]
pub use l0::executor::{AsyncExecutor, AsyncExecutorAdapter, AsyncLoggingExecutor};
pub use l0::executor::{Executor, SandboxedExecutor};
#[cfg(feature = "std")]
pub use l0::executor::{LoggingExecutor, ToolGateExecutor};
pub use l0::hybrid_predictor::{HybridWorldModel, HybridWorldPredictor, TinyAttentionPredictor};
#[cfg(feature = "async")]
#[cfg_attr(docsrs, doc(cfg(feature = "async")))]
pub use l0::observer::{
    AsyncDirSnapshotObserver, AsyncFileObserver, AsyncHttpObserver, AsyncObserver,
    AsyncObserverAdapter,
};
#[cfg(feature = "std")]
pub use l0::observer::{DirSnapshotObserver, FileObserver, HttpObserver};
pub use l0::observer::{MultiModalObserver, Observer};
pub use l0::predictor::{ModelBasedPredictor, Predictor};
pub use l1::{L1SpectralReflector, SpectralBin, SpectralPatch};
pub use l2::{
    CognitiveRealm, KernelStepOutput, L2CognitiveGate, L2Decision, L2State, SpectralGateConfig,
};
pub use llm::{parse_suggestion_json, LlmBridge, LlmProposal, SchemaResult};
pub use memory::{
    export_weights, migrate_payload, squash_delta_history, verify_weights, WeightsPayload,
    WEIGHTS_MAGIC, WEIGHTS_VERSION,
};
pub use safety::{ActionBoundary, AuthorizationToken, TokenBook};
#[cfg(feature = "std")]
pub use safety::{StorageLock, Vault};

/// Ensures a default `rustls` `CryptoProvider` is installed when `ureq` is built
/// with `rustls-no-provider` (keeping `ring` for `wasm32-wasip1` portability
/// without pulling in C `aws-lc-sys`). Respects any provider already installed
/// by the host application.
#[cfg(feature = "ureq")]
#[doc(hidden)]
pub fn ensure_ureq_tls_provider() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
}
