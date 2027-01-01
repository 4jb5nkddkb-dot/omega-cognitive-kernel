//! Bounded Autonomous Agent Engine (`v6.0`) built on top of [`omega_core`].
//!
//! Provides the core `std` runtime building blocks for long-horizon autonomous
//! execution under deterministic safety gates:
//! - [`autonomy`]: Five-level autonomy policy (defaulting to
//!   [`omega_core::AutonomyLevel::L2BoundedReversible`]) and HMAC-signed
//!   [`autonomy::AutonomyLease`] enforcement with automatic downgrade on budget,
//!   TTL, or drift violations.
//! - [`planner`]: Durable [`planner::GoalSpec`], acyclic [`planner::PlanGraph`]
//!   scheduling, fail-closed downstream freezing on node failure, and bounded
//!   local [`planner::PlanPatch`] replanning.
//! - [`reasoning`]: Multi-tier [`reasoning::ReasoningRouter`] (`Fast` / `Planner`
//!   / `Verifier`) with automatic failover and JSON schema validation + repair.
//! - [`plan_store`]: Crash-safe atomic persistence for [`planner::PlanGraph`].
//! - [`world`] & [`perception`]: Explicit incremental [`world::WorldState`],
//!   [`world::StateDelta`] differencing, [`world::StatePredicate`] checks, and
//!   multimodal [`perception::PerceptionAdapter`]s (Git repo + DOM/vision).
//! - [`memory`]: Hybrid BM25 + dense vector RRF memory, Alaya v6
//!   [`memory::ParameterizedSkill`] distillation with SHA-256 tamper verification
//!   and instant revocation, [`memory::NegativeConstraint`] lessons, and offline
//!   consolidation.
//! - [`orchestrator`]: Active [`orchestrator::ToolRegistry`] Top-K semantic
//!   selection, deterministic [`orchestrator::ToolPipeline`], and verified
//!   [`orchestrator::SkillSynthesizer`] gate.
//! - [`executor`]: Autonomous [`executor::PlanExecutor`] wiring policy,
//!   `EntropyWatchdog`, `WorldState` drift detection, memory constraints,
//!   checkpoints, and Verifier-checked local replanning.
//! - [`collab`]: Authenticated HTTP + SSE human-agent collaboration protocol
//!   with HITL approval/denial, guidance injection, and emergency kill switch.
//! - [`repo_fix`]: Real Git repository bug-fixing handler & North Star benchmark.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

/// Standard Agent-to-Agent (A2A) Agent Card (`/.well-known/agent.json`) exporter & validator (`v7.0` Route 3).
pub mod a2a;
/// Live A2A `v0.2.5` JSON-RPC 2.0 execution control plane (`tasks/send`, `get`, `cancel`, `sendSubscribe`) (`v7.1` Track B).
pub mod a2a_server;
/// Bounded online adaptive cascade routing controller (`Keep` / `Shadow` / `Active`) (`v7.1` Track B).
pub mod adaptive_router;
/// Graded autonomy policy (`L0`–`L4`, default `L2BoundedReversible`) and signed leases.
pub mod autonomy;
/// Event-driven Headless CI / Issue Auto-Fix pipeline with multi-role audit evidence (`v7.0` Route 3).
pub mod ci_autofix;
/// Authenticated HTTP + SSE human-agent collaboration protocol (`v6.0` Phase 4).
pub mod collab;
/// Unified `v8.0` Control Tower HTTP API & CSP-hardened HTML console (`v8.0` Phase 3).
pub mod control_tower;
/// Structured compiler/test diagnostics parser & workspace symbol reference lookup (`v7.1` Track C).
pub mod diagnostics;
/// Verifiable coding & safety evaluation harness and leaderboard comparator (`v7.0` Route 2).
pub mod eval;
/// End-to-end bounded autonomous `PlanGraph` executor with checkpoint rollback & replanning.
pub mod executor;
/// Federated A2A `v0.2.5` multi-agent discovery, governance verification & skill router (`v8.0` Phase 2).
pub mod federation;
/// Durable multi-repository job queue & bounded concurrent fleet scheduler (`v8.0` Phase 1).
pub mod fleet;
/// Optional OpenAI-compatible HTTP reasoning backend (OpenAI / Ollama / vLLM / DeepSeek).
#[cfg(feature = "http-llm")]
pub mod http_llm;
/// Lightweight Stdio LSP 3.17 Semantic Bridge (`goto_definition`, `find_references`, symbols, diagnostics) (`v9.0`).
pub mod lsp;
/// Fail-closed Model Context Protocol (MCP) tool ecosystem adapter (`stdio` & HTTP JSON-RPC).
pub mod mcp;
/// Hybrid BM25 + vector memory, Alaya v6 `ParameterizedSkill`, and `NegativeConstraint` store.
pub mod memory;
/// Deterministic multi-role isolated orchestration (`Coder` + `L0 Auditor` + `Verifier`) (`v7.0` Route 3).
pub mod multi_role;
/// Active `ToolRegistry`, deterministic `ToolPipeline`, and verified `SkillSynthesizer`.
pub mod orchestrator;
/// Multimodal perception adapters (real Git repo + browser DOM / vision summaries).
pub mod perception;
/// Durable atomic persistence for `PlanGraph` execution and HITL resume.
pub mod plan_store;
/// Durable `GoalSpec`, `PlanGraph` DAG scheduling, and bounded `PlanPatch` replanning.
pub mod planner;
/// Multi-tier `ReasoningRouter` (`Fast`/`Planner`/`Verifier`) with failover and schema repair.
pub mod reasoning;
/// Zero-config repository ecosystem loader (`AGENTS.md`, `CLAUDE.md`, `SKILL.md`, `.mcp.json`).
pub mod repo_config;
/// Real Git repository bug-fixing handler (`v6.0` North Star Benchmark).
pub mod repo_fix;
/// Zero-dependency multi-language repository symbol index and compact Repo Map (`v6.9.0`).
pub mod repo_map;
/// Shared CLI/SDK runner, native `--goal` PlanGraph generator, controlled ReAct loop, and HITL resume helpers.
pub mod runner;
/// Pluggable OS and container hard-sandbox execution layer (`Bubblewrap`, `Seatbelt`, `Docker`).
pub mod sandbox;
/// Enterprise OpenTelemetry OTLP/JSON v1, W3C Trace Context & Prometheus Control Plane Observability (`v10.0` Route C).
pub mod telemetry;
/// Continuous 24/7 Control Tower daemon uniting HTTP console, Fleet workers, and Federation discovery (`v8.1`).
pub mod tower_daemon;
/// Explicit incremental `WorldState`, `StateDelta`, `StatePredicate`, and drift attribution.
pub mod world;

pub use a2a::{
    build_omega_agent_card, build_omega_agent_card_for_repo, render_omega_agent_card_json,
    validate_agent_card, A2aAgentCard, A2aAuthentication, A2aCapabilities, A2aCardOptions,
    A2aGovernanceExtension, A2aProvider, A2aSkill, A2A_PROTOCOL_VERSION,
};
pub use a2a_server::{
    a2a_execution_error, dispatch_a2a_jsonrpc, verify_a2a_task_chain, A2aArtifact,
    A2aDispatchReply, A2aExecutionOutcome, A2aGovernanceProof, A2aMessage, A2aPart, A2aTask,
    A2aTaskExecutor, A2aTaskState, A2aTaskStatus, A2aTaskStore, MAX_A2A_REQUEST_BYTES,
    MAX_A2A_TASKS, MAX_A2A_TEXT_BYTES,
};
pub use adaptive_router::{
    AdaptiveCascadeAction, AdaptiveCascadeAuditEntry, AdaptiveCascadeController,
    AdaptiveCascadeMode, AdaptiveCascadePolicy, AdaptiveCascadeSummary, CascadeEpisodeOutcome,
    MAX_ADAPTIVE_AUDIT_ENTRIES, MAX_ADAPTIVE_CASCADE_WINDOW,
};
pub use autonomy::{
    parse_action_risk_tier, ActionRiskTier, AutonomyContext, AutonomyDecision, AutonomyLease,
    AutonomyPolicy,
};
pub use ci_autofix::{
    run_ci_autofix, run_ci_autofix_with_router, CiAutofixEvent, CiAutofixOptions, CiAutofixReport,
    CiEventKind, MAX_CI_EVENT_BYTES,
};
pub use collab::{
    CollabEvent, CollabHub, CollabServer, CollabServerConfig, CollabServerHandle, CollabSnapshot,
    GuidanceMessage,
};
pub use control_tower::{
    build_tower_summary_json, escape_html, render_control_tower_html, ControlTowerState,
    CONTROL_TOWER_CSP,
};
pub use diagnostics::{
    find_symbol_references, parse_compiler_diagnostics, run_structured_diagnostics,
    DiagnosticSeverity, DiagnosticsReport, StructuredDiagnostic, SymbolReferenceHit,
    MAX_DIAGNOSTIC_TAIL_BYTES, MAX_STRUCTURED_DIAGNOSTICS,
};
pub use eval::{
    builtin_eval_suite, compare_eval_reports, expanded_eval_suite, load_eval_report_file,
    render_eval_report_markdown, render_leaderboard_markdown, resolve_eval_suite, run_eval_suite,
    run_eval_suite_with_hooks, EvalEngineMode, EvalLeaderboardReport, EvalLeaderboardRow,
    EvalRunOptions, EvalSuiteReport, EvalSuiteSpec, EvalSuiteSummary, EvalTaskCategory,
    EvalTaskResult, EvalTaskSpec, MAX_EVAL_FILE_BYTES, MAX_EVAL_SUITE_BYTES, MAX_EVAL_TASKS,
};
pub use executor::{
    encode_json_intent, NodeActionHandler, NodeExecutionResult, PlanExecutionTraceEntry,
    PlanExecutor, PlanRunOutcome, PlanRunReport, ProgressCallback,
};
#[cfg(feature = "http-llm")]
pub use federation::HttpFederatedTransport;
pub use federation::{
    FederatedAgentRegistry, FederatedDispatchAttempt, FederatedDispatchReport,
    FederatedDispatchRequest, FederatedGovernancePolicy, FederatedPeerHealth, FederatedPeerRecord,
    FederatedPeerSpec, FederatedTransport, LoopbackFederatedTransport, MAX_FEDERATED_PEERS,
    MAX_FEDERATION_RESPONSE_BYTES, MAX_FEDERATION_STORE_BYTES,
};
pub use fleet::{
    compute_federated_audit_root, compute_fleet_audit_entry_hash, current_unix_secs,
    sign_node_envelope, validate_node_token, validate_sha256_hex, verify_fleet_audit_chain,
    verify_signed_node_envelope, FederatedAuditAggregator, FederatedAuditSummary,
    FederatedNodeStatus, FleetAuditEntry, FleetAuditEventKind, FleetAuditLedger, FleetBatchReport,
    FleetExecutionOutput, FleetJobEngine, FleetJobExecutor, FleetJobPriority, FleetJobRecord,
    FleetJobSpec, FleetJobStatus, FleetJobStore, FleetNodeIdentity, FleetNodeRegistry,
    FleetNodeRole, FleetNodeTrustPolicy, FleetQueueSummary, FleetScheduler, FleetSchedulerConfig,
    FleetTransportSecurityMode, NodeAuditBundle, NodeAuthVerificationReceipt, NodeKeyResolver,
    NonceReplayWindow, RemoteDispatchRequest, RemoteDispatchResponse, RemoteWorkerClient,
    RemoteWorkerHandler, RemoteWorkerServer, RemoteWorkerServerConfig, RemoteWorkerServerHandle,
    SignedNodeEnvelope, DEFAULT_REMOTE_DISPATCH_TIMEOUT_SECS, FLEET_AUDIT_GENESIS_HASH,
    FLEET_PROTOCOL_VERSION, MAX_FEDERATED_AUDIT_BYTES, MAX_FEDERATED_AUDIT_NODES,
    MAX_FLEET_AUDIT_BYTES, MAX_FLEET_AUDIT_ENTRIES, MAX_FLEET_CONCURRENCY, MAX_FLEET_JOBS,
    MAX_FLEET_JOB_RETRIES, MAX_FLEET_NODES, MAX_FLEET_STORE_BYTES, MAX_NODE_CLOCK_SKEW_SECS,
    MAX_REMOTE_DISPATCH_BYTES, MAX_REPLAY_NONCES,
};
#[cfg(feature = "http-llm")]
pub use http_llm::{
    HttpLlmBackend, HttpLlmConfig, OpenAiCompatibleBackend, OpenAiCompatibleConfig,
    DEFAULT_HTTP_LLM_MAX_RETRIES, DEFAULT_HTTP_LLM_TIMEOUT_SECS, MAX_SSE_LINE_BYTES,
};
pub use lsp::{
    apply_text_edits_to_str, apply_workspace_edit, auto_lsp_server_spec,
    detect_lsp_server_for_repo, extract_identifier_at, file_uri_to_repo_relative,
    find_binary_on_path, lsp_query_definition, lsp_query_diagnostics, lsp_query_document_symbols,
    lsp_query_hover, lsp_query_references, lsp_query_workspace_symbols, lsp_rename_symbol,
    path_to_file_uri, read_lsp_frame, validate_lsp_program, validate_rename_identifier,
    write_lsp_frame, LspDiagnosticItem, LspDocumentSymbol, LspFileEdit, LspFileSnapshot,
    LspHoverInfo, LspLanguage, LspLocation, LspPosition, LspPrepareRenameResult, LspProbeReport,
    LspRange, LspRenameApplyReport, LspSemanticBackend, LspServerSpec, LspStdioClient, LspTextEdit,
    LspWorkspaceEdit, LspWorkspaceSymbol, ALLOWED_LSP_ENV_VARS, ALLOWED_LSP_SERVERS,
    DEFAULT_LSP_TIMEOUT_MS, MAX_LSP_HOVER_BYTES, MAX_LSP_MESSAGE_BYTES, MAX_LSP_RENAME_EDITS,
    MAX_LSP_RENAME_FILES, MAX_LSP_RESULTS,
};
#[cfg(feature = "http-llm")]
pub use mcp::HttpMcpTransport;
pub use mcp::{
    validate_mcp_server_name, McpDiscoveredTool, McpToolAnnotations, McpToolBridge, McpToolPolicy,
    McpTransport, StdioMcpTransport, DEFAULT_MCP_TIMEOUT_SECS, MAX_MCP_RESPONSE_BYTES,
    MAX_MCP_TOOLS_PER_SERVER, MCP_PROTOCOL_VERSION,
};
pub use memory::{
    render_fenced_recall_prompt, ConsolidationSummary, CrossRepoMemoryGraph, CrossRepoRecallHit,
    Embedder, EpisodeGraphInput, EpisodeRecordReceipt, HashedNgramEmbedder, HybridMemoryHit,
    HybridMemoryStore, MemoryGraphEdge, MemoryGraphEdgeKind, MemoryGraphNode, MemoryGraphNodeKind,
    MemoryGraphStats, MemoryKind, MemoryRecord, NegativeConstraint, ParameterizedSkill,
    SkillStepTemplate, DEFAULT_EMBEDDING_DIM, DEFAULT_MEMORY_GRAPH_PROMPT_BYTES,
    MAX_MEMORY_GRAPH_BYTES, MAX_MEMORY_GRAPH_EDGES, MAX_MEMORY_GRAPH_NODES,
};
pub use multi_role::{
    render_multi_role_evidence_markdown, run_multi_role_fix, run_multi_role_fix_with_hooks,
    run_multi_role_fix_with_router, verify_multi_role_audit_chain, MultiRoleAuditEntry,
    MultiRoleAuditVerdict, MultiRoleFixOptions, MultiRoleOutcome, MultiRoleRunReport,
    MAX_AUDIT_DIFF_BYTES,
};
pub use omega_core::contracts::{AutonomyLevel, V6ContractManifest};
pub use orchestrator::{
    audit_synthesized_source, IsolatedPythonTestRunner, PipelineReport, PipelineStep,
    RegisteredTool, SandboxedPythonTestRunner, SkillSynthesizer, SynthesisReceipt,
    SynthesisSandboxRunner, SynthesizedSkillCandidate, ToolInvoker, ToolPipeline, ToolRegistry,
};
pub use perception::{
    CompositePerception, MultimodalSnapshot, MultimodalSummaryAdapter, PerceptionAdapter,
    RepoPerceptionAdapter,
};
pub use plan_store::{InMemoryPlanStore, PlanFileStore, PlanStore};
pub use planner::{GoalSpec, PlanGraph, PlanNode, PlanNodeStatus, PlanPatch};
pub use reasoning::{
    LlmApiProtocol, ReasoningBackend, ReasoningLedger, ReasoningRequest, ReasoningResponse,
    ReasoningRole, ReasoningRouter, SchemaFieldType, StructuredSchema, TokenStreamCallback,
    VerificationVerdict,
};
pub use repo_config::{
    inspect_repo_ecosystem_json, load_repo_ecosystem_config,
    load_repo_ecosystem_config_with_handler, RepoEcosystemConfig, RepoInstructionFile,
    RepoMcpServerSpec, RepoMcpTransportKind, RepoSkillDoc, DEFAULT_ECOSYSTEM_PROMPT_BYTES,
    MAX_DISCOVERED_SKILLS, MAX_INSTRUCTION_FILE_BYTES, MAX_MCP_JSON_BYTES, MAX_SKILL_FILE_BYTES,
};
pub use repo_fix::{
    apply_unified_diff, build_repo_bugfix_plan, default_isolated_branch_name, parse_unified_diff,
    validate_safe_git_ref, validate_safe_new_branch_name, GitRepoHandler, RepoFixAction,
    RepoSearchMatch, UnifiedDiffResult, DEFAULT_MAX_INSPECT_BYTES, DEFAULT_MAX_LIST_ENTRIES,
    DEFAULT_MAX_SEARCH_MATCHES, MAX_CREATE_FILE_BYTES, MAX_UNIFIED_DIFF_BYTES,
    MAX_UNIFIED_DIFF_HUNKS,
};
pub use repo_map::{
    build_repo_map, build_repo_map_with_handler, RepoFileSummary, RepoMap, RepoMapOptions,
    RepoSymbol, RepoSymbolKind, DEFAULT_REPO_MAP_MAX_BYTES, DEFAULT_REPO_MAP_MAX_FILES,
    DEFAULT_REPO_MAP_MAX_SCAN_FILES, DEFAULT_REPO_MAP_MAX_SYMBOLS_PER_FILE,
};
pub use runner::{
    build_mcp_bridge, build_pr_summary_markdown, collect_follow_up_context,
    consolidate_memory_file, create_github_pr, deny_repo_fix_hitl, discover_mcp_tools,
    discover_mcp_tools_json, evaluate_autonomy, init_git_repository, inspect_repo_world_json,
    parse_autonomy_level, parse_risk_tier, probe_sandboxes_json, render_plan_dag_ascii,
    render_top_view, render_v6_contract_json, resolve_cli_fast_tier_options,
    resolve_cli_llm_options, resolve_llm_protocol, resume_repo_fix_hitl, run_repo_fix_goal,
    run_repo_fix_goal_with_hooks, run_repo_fix_plan_with_options, run_repo_fix_react,
    run_repo_fix_react_with_hooks, run_repo_fix_react_with_router, start_collab_server,
    validate_plan_file, GitHubPrCreateOptions, GitHubPrCreateReport, GoalFixOptions,
    LlmTierEndpoint, McpDiscoverOptions, McpDiscoveredToolReport, McpDiscoveryReport,
    McpServerAttachment, ReactFixOptions, ReactRunOutcome, ReactRunReport, ReactTurnRecord,
    RepoFixLlmOptions, RepoFixOptions, RepoFixRunHooks, DEFAULT_REACT_MAX_TURNS,
    DEFAULT_REACT_MAX_WRITES, DEFAULT_RUNNER_LLM_TIMEOUT_SECS, MAX_PR_BODY_BYTES,
    MAX_PR_TITLE_BYTES, MAX_REACT_TURNS, MAX_REACT_WRITES,
};
pub use sandbox::{
    probe_available_sandboxes, validate_docker_image_name, CommandSandbox, SandboxBackendKind,
    SandboxConfig, SandboxMode, SandboxProbeReport, SandboxedCommandSpec,
    DEFAULT_SANDBOX_DOCKER_IMAGE, DEFAULT_SANDBOX_MEMORY_MB, DEFAULT_SANDBOX_PIDS_LIMIT,
    DEFAULT_SANDBOX_TIMEOUT_SECS,
};
pub use telemetry::{
    escape_prometheus_label_value, generate_span_id, generate_trace_id,
    is_sensitive_otel_attribute_key, render_prometheus_metrics, ControlPlaneTelemetryHandle,
    ControlPlaneTelemetryServer, ControlPlaneTelemetryState, EnterpriseMetricsSnapshot, OtelSpan,
    OtelSpanKind, OtelSpanStatus, OtelTraceBuffer, W3cTraceContext, MAX_OTEL_EXPORT_BYTES,
    MAX_OTEL_SPANS, MAX_OTEL_SPAN_ATTRIBUTES, REDACTED_OTEL_VALUE,
};
pub use tower_daemon::{TowerDaemon, TowerDaemonConfig, TowerDaemonHandle};
pub use world::{
    classify_world_drift, DriftCause, FactChange, Modality, PredicateVerdict, StateDelta,
    StatePredicate, WorldDriftReport, WorldFact, WorldObservation, WorldState,
    DEFAULT_MIN_SENSOR_CONFIDENCE,
};
