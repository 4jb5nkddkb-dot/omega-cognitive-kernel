//! Shared high-level CLI/SDK runner, native `--goal` PlanGraph generator, and
//! HITL approval/denial resume helpers (`v6.2`–`v6.3`).
//!
//! Centralizes the shared application logic used by both the standalone
//! `omega-agent` CLI (`omega-cognitive-cli`) and the converged
//! `omega-kernel agent` subcommand so both entry points stay 100% consistent
//! without duplicating business logic or requiring `clap` inside `omega-agent`.

mod git_workflow;
mod github_pr;
mod goal;
mod mcp_bridge;
mod react;
#[cfg(test)]
mod tests;

pub use git_workflow::{build_pr_summary_markdown, collect_follow_up_context, init_git_repository};
pub use github_pr::{
    create_github_pr, GitHubPrCreateOptions, GitHubPrCreateReport, MAX_PR_BODY_BYTES,
    MAX_PR_TITLE_BYTES,
};
pub use goal::{run_repo_fix_goal, run_repo_fix_goal_with_hooks};
pub use mcp_bridge::{
    build_mcp_bridge, discover_mcp_tools, discover_mcp_tools_json, McpDiscoverOptions,
    McpDiscoveredToolReport, McpDiscoveryReport, McpServerAttachment,
};
pub use react::{
    run_repo_fix_react, run_repo_fix_react_with_hooks, run_repo_fix_react_with_router,
    ReactFixOptions, ReactRunOutcome, ReactRunReport, ReactTurnRecord, DEFAULT_REACT_MAX_TURNS,
    DEFAULT_REACT_MAX_WRITES, MAX_REACT_TURNS, MAX_REACT_WRITES,
};

use crate::autonomy::{ActionRiskTier, AutonomyContext, AutonomyDecision, AutonomyPolicy};
use crate::collab::{CollabHub, CollabServer, CollabServerConfig, CollabServerHandle};
use crate::executor::{
    PlanExecutionTraceEntry, PlanExecutor, PlanRunOutcome, PlanRunReport, ProgressCallback,
};
use crate::memory::HybridMemoryStore;
use crate::perception::{CompositePerception, RepoPerceptionAdapter};
use crate::plan_store::{PlanFileStore, PlanStore};
use crate::planner::{PlanGraph, PlanNodeStatus};
use crate::reasoning::{LlmApiProtocol, ReasoningRouter};
use crate::repo_fix::{GitRepoHandler, RepoFixAction};
use crate::world::{WorldState, DEFAULT_MIN_SENSOR_CONFIDENCE};
use omega_core::{AutonomyLevel, OmegaError, Result, V6ContractManifest};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Default per-request HTTP timeout in seconds for [`RepoFixLlmOptions`].
pub const DEFAULT_RUNNER_LLM_TIMEOUT_SECS: u64 = 60;

/// Secondary HTTP LLM endpoint used for Dual-Model Cascade routing (`v7.0`, e.g., a fast
/// local Ollama model paired with a frontier cloud Planner backend).
#[derive(Clone)]
pub struct LlmTierEndpoint {
    /// Base URL for the secondary LLM endpoint (e.g. `http://127.0.0.1:11434/v1`).
    pub base_url: String,
    /// Model identifier for this tier (e.g. `qwen2.5-coder:7b`).
    pub model: String,
    /// Wire protocol spoken by this endpoint.
    pub protocol: LlmApiProtocol,
    /// Optional API key (redacted in `Debug`).
    pub api_key: Option<String>,
    /// HTTP timeout per completion call in seconds.
    pub timeout_secs: u64,
    /// Cost per 1,000 prompt tokens in micro-USD.
    pub input_cost_micros_per_1k: u64,
    /// Cost per 1,000 completion tokens in micro-USD.
    pub output_cost_micros_per_1k: u64,
    /// Allow plaintext `http://` to non-loopback hosts (default `false`).
    pub allow_insecure_http: bool,
}

impl std::fmt::Debug for LlmTierEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LlmTierEndpoint")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("protocol", &self.protocol)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("timeout_secs", &self.timeout_secs)
            .field("input_cost_micros_per_1k", &self.input_cost_micros_per_1k)
            .field("output_cost_micros_per_1k", &self.output_cost_micros_per_1k)
            .field("allow_insecure_http", &self.allow_insecure_http)
            .finish()
    }
}

impl LlmTierEndpoint {
    /// Creates a secondary tier endpoint with safe defaults (`OpenAiCompatible`, 60s timeout).
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            model: model.into(),
            protocol: LlmApiProtocol::OpenAiCompatible,
            api_key: None,
            timeout_secs: DEFAULT_RUNNER_LLM_TIMEOUT_SECS,
            input_cost_micros_per_1k: 0,
            output_cost_micros_per_1k: 0,
            allow_insecure_http: false,
        }
    }
}

/// Multi-protocol HTTP LLM routing options for repository fix runs
/// (OpenAI-compatible / Ollama, Anthropic Messages API, and Google Gemini API).
#[derive(Clone)]
pub struct RepoFixLlmOptions {
    /// Base URL for the LLM API (e.g. `http://127.0.0.1:11434/v1`, `https://api.openai.com/v1`,
    /// `https://api.anthropic.com`, or `https://generativelanguage.googleapis.com`).
    pub base_url: String,
    /// Primary planner/fast model name.
    pub model: String,
    /// Wire protocol spoken by the target endpoint (defaults to [`LlmApiProtocol::OpenAiCompatible`]).
    pub protocol: LlmApiProtocol,
    /// Optional independent verifier model name (defaults to `model` when `None`).
    pub verifier_model: Option<String>,
    /// Optional API key (omit for local unauthenticated Ollama servers).
    pub api_key: Option<String>,
    /// HTTP timeout per completion call in seconds.
    pub timeout_secs: u64,
    /// Cost per 1,000 prompt tokens in micro-USD.
    pub input_cost_micros_per_1k: u64,
    /// Cost per 1,000 completion tokens in micro-USD.
    pub output_cost_micros_per_1k: u64,
    /// Allow plaintext `http://` to non-loopback hosts (default `false`).
    pub allow_insecure_http: bool,
    /// Optional lightweight/local fast-tier endpoint for Dual-Model Cascade (`v7.0`).
    /// When set, `ReasoningRole::Fast` routes to `fast_tier` first with automatic
    /// failover/escalation to the primary `Planner` model.
    pub fast_tier: Option<LlmTierEndpoint>,
}

impl std::fmt::Debug for RepoFixLlmOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RepoFixLlmOptions")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("protocol", &self.protocol)
            .field("verifier_model", &self.verifier_model)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("timeout_secs", &self.timeout_secs)
            .field("input_cost_micros_per_1k", &self.input_cost_micros_per_1k)
            .field("output_cost_micros_per_1k", &self.output_cost_micros_per_1k)
            .field("allow_insecure_http", &self.allow_insecure_http)
            .field("fast_tier", &self.fast_tier)
            .finish()
    }
}

impl RepoFixLlmOptions {
    /// Creates LLM options with safe defaults (`protocol = OpenAiCompatible`, `timeout_secs = 60`,
    /// `allow_insecure_http = false`).
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            model: model.into(),
            protocol: LlmApiProtocol::OpenAiCompatible,
            verifier_model: None,
            api_key: None,
            timeout_secs: DEFAULT_RUNNER_LLM_TIMEOUT_SECS,
            input_cost_micros_per_1k: 0,
            output_cost_micros_per_1k: 0,
            allow_insecure_http: false,
            fast_tier: None,
        }
    }

    /// Sets the wire protocol ([`LlmApiProtocol`]).
    pub fn with_protocol(mut self, protocol: LlmApiProtocol) -> Self {
        self.protocol = protocol;
        self
    }

    /// Attaches a secondary lightweight/local endpoint for Dual-Model Cascade (`ReasoningRole::Fast`).
    pub fn with_fast_tier(mut self, fast_tier: LlmTierEndpoint) -> Self {
        self.fast_tier = Some(fast_tier);
        self
    }
}

/// Resolves `--llm-provider` (`auto`, `openai`, `anthropic`, `gemini`) into a concrete [`LlmApiProtocol`].
///
/// When `raw` is `"auto"` (or empty), infers the protocol from `base_url` if present,
/// defaulting to [`LlmApiProtocol::OpenAiCompatible`].
pub fn resolve_llm_protocol(raw: &str, base_url: Option<&str>) -> Result<LlmApiProtocol> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        Ok(base_url
            .map(LlmApiProtocol::infer_from_base_url)
            .unwrap_or(LlmApiProtocol::OpenAiCompatible))
    } else {
        LlmApiProtocol::parse(trimmed)
    }
}

/// Execution options shared by `fix-repo` and HITL `resume` flows.
#[derive(Debug, Clone)]
pub struct RepoFixOptions {
    /// Autonomy level governing execution (defaults to `L2BoundedReversible`).
    pub level: AutonomyLevel,
    /// Optional path to a persisted [`HybridMemoryStore`] JSON file (loaded before run and saved after).
    pub memory_path: Option<PathBuf>,
    /// Optional HTTP LLM backend configuration for planning, bounded replanning, and verification.
    pub llm: Option<RepoFixLlmOptions>,
    /// Disable independent Verifier cross-checking on replan patches (offline harnesses only).
    pub skip_verifier: bool,
    /// Pluggable OS/container command sandbox configuration (defaults to `Strict`).
    pub sandbox: crate::sandbox::SandboxConfig,
}

impl Default for RepoFixOptions {
    fn default() -> Self {
        Self {
            level: AutonomyLevel::L2BoundedReversible,
            memory_path: None,
            llm: None,
            skip_verifier: false,
            sandbox: crate::sandbox::SandboxConfig::default(),
        }
    }
}

/// Options for zero-boilerplate natural-language `--goal` repository fixing.
#[derive(Debug, Clone, Default)]
pub struct GoalFixOptions {
    /// Natural-language bug-fixing objective.
    pub objective: String,
    /// Direct argv test command (allowlisted executable, never invoked via a shell).
    pub test_command: Vec<String>,
    /// Optional explicit repository-relative target files; auto-scanned / explored when empty.
    pub target_files: Vec<String>,
    /// Maximum bounded local replans allowed on test failure or world drift.
    pub max_replans: u32,
    /// When `true`, appends a `Destructive` `git_push` node so execution pauses for HITL before push.
    pub include_destructive_push: bool,
    /// Optional isolated Git branch to create before edits (`"auto"` generates `omega/fix-<goal_id>`).
    pub create_branch: Option<String>,
    /// Optional local commit message; when set, stages & commits ONLY verified modified/created files after `verify_tests`.
    pub commit_message: Option<String>,
    /// Optional external MCP servers attached fail-closed for bounded read-only planning context.
    pub mcp_servers: Vec<McpServerAttachment>,
    /// Optional prior-iteration diff & summary context for multi-turn follow-up refinements on the current branch.
    pub follow_up_context: Option<String>,
    /// Optional repository-relative subdirectory scope (for monorepo scanning and search).
    pub repo_subdir: Option<String>,
    /// Optional fail-closed cumulative LLM token budget cap across planning, replanning, and verification.
    pub max_tokens: Option<u64>,
    /// Optional fail-closed cumulative LLM cost cap in micro-USD (1_000_000 = $1.00).
    pub max_cost_micros: Option<u64>,
    /// Shared autonomy, memory, and HTTP LLM execution options.
    pub base: RepoFixOptions,
}

/// Optional live progress, token streaming, and operator cancellation hooks for repository fix runs.
#[derive(Clone, Default)]
pub struct RepoFixRunHooks {
    /// Shared KillSwitch cancellation flag; setting to `true` halts execution fail-closed.
    pub cancel_flag: Option<Arc<AtomicBool>>,
    /// Optional live progress callback invoked as planning stages and DAG steps execute.
    pub on_progress: Option<ProgressCallback>,
    /// Optional token-level LLM streaming callback invoked as Planner deltas arrive over SSE.
    pub on_token: Option<crate::reasoning::TokenStreamCallback>,
}

impl RepoFixRunHooks {
    /// Returns `true` when the operator cancellation flag has been tripped.
    pub fn is_cancelled(&self) -> bool {
        self.cancel_flag
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    /// Emits a live structured progress event if a callback is registered.
    pub fn emit(
        &self,
        node_id: impl Into<String>,
        event: impl Into<String>,
        detail: impl Into<String>,
    ) {
        if let Some(ref sink) = self.on_progress {
            let entry = PlanExecutionTraceEntry {
                node_id: node_id.into(),
                event: event.into(),
                detail: detail.into(),
            };
            sink(&entry);
        }
    }
}

/// Parses a `snake_case` [`AutonomyLevel`] string from CLI flags.
pub fn parse_autonomy_level(raw: &str) -> Result<AutonomyLevel> {
    match raw.trim() {
        "l0" | "l0_observe" => Ok(AutonomyLevel::L0Observe),
        "l1" | "l1_suggest" => Ok(AutonomyLevel::L1Suggest),
        "l2" | "l2_bounded_reversible" => Ok(AutonomyLevel::L2BoundedReversible),
        "l3" | "l3_scoped_autonomous" => Ok(AutonomyLevel::L3ScopedAutonomous),
        "l4" | "l4_sandbox_unattended" => Ok(AutonomyLevel::L4SandboxUnattended),
        other => Err(OmegaError::Config(format!(
            "unsupported autonomy level '{other}' (expected l0_observe|l1_suggest|l2_bounded_reversible|l3_scoped_autonomous|l4_sandbox_unattended)"
        ))),
    }
}

/// Parses a `snake_case` [`ActionRiskTier`] string from CLI flags.
pub fn parse_risk_tier(raw: &str) -> Result<ActionRiskTier> {
    match raw.trim() {
        "read" => Ok(ActionRiskTier::Read),
        "click_safe" => Ok(ActionRiskTier::ClickSafe),
        "reversible_write" => Ok(ActionRiskTier::ReversibleWrite),
        "destructive" => Ok(ActionRiskTier::Destructive),
        other => Err(OmegaError::Config(format!(
            "unsupported risk tier '{other}' (expected read|click_safe|reversible_write|destructive)"
        ))),
    }
}

/// Evaluates an action against [`AutonomyPolicy`] and returns the decision.
pub fn evaluate_autonomy(
    level: AutonomyLevel,
    tier: ActionRiskTier,
    scope: &str,
    has_checkpoint: bool,
    in_hard_sandbox: bool,
    kill_switch_tripped: bool,
) -> AutonomyDecision {
    let mut policy = AutonomyPolicy::with_level(level);
    if kill_switch_tripped {
        policy.trip_kill_switch("cli --kill-switch flag");
    }
    let ctx = AutonomyContext {
        scope: scope.to_string(),
        risk_tier: tier,
        has_rollback_checkpoint: has_checkpoint,
        in_hard_sandbox,
        now_epoch_secs: 0,
    };
    policy.evaluate(&ctx, None)
}

/// Loads and validates a [`PlanGraph`] JSON file, returning `(topological_order, ready_nodes)`.
pub fn validate_plan_file(path: &Path) -> Result<(Vec<String>, Vec<String>)> {
    let raw = fs::read_to_string(path).map_err(|err| {
        OmegaError::Persist(format!(
            "failed to read plan file '{}': {err}",
            path.display()
        ))
    })?;
    let mut graph: PlanGraph = serde_json::from_str(&raw).map_err(|err| {
        OmegaError::Config(format!(
            "failed to parse PlanGraph JSON '{}': {err}",
            path.display()
        ))
    })?;
    let order = graph.validate()?;
    graph.refresh_readiness();
    let ready = graph.ready_node_ids();
    Ok((order, ready))
}

/// Executes a serialized [`PlanGraph`] file against a real Git repository with optional
/// [`HybridMemoryStore`] persistence and OpenAI-compatible HTTP LLM routing.
pub fn run_repo_fix_plan_with_options(
    repo_root: &Path,
    plan_path: &Path,
    state_path: &Path,
    options: &RepoFixOptions,
) -> Result<PlanRunReport> {
    let raw = fs::read_to_string(plan_path).map_err(|err| {
        OmegaError::Persist(format!(
            "failed to read plan file '{}': {err}",
            plan_path.display()
        ))
    })?;
    let graph: PlanGraph = serde_json::from_str(&raw).map_err(|err| {
        OmegaError::Config(format!(
            "failed to parse PlanGraph JSON '{}': {err}",
            plan_path.display()
        ))
    })?;
    let router = Arc::new(build_reasoning_router(options.llm.as_ref())?);
    execute_plan_graph(repo_root, graph, state_path, options, router)
}

/// Resumes a persisted [`PlanGraph`] paused in `WaitingApproval` after an operator
/// explicitly approves `node_id` via CLI/SDK HITL handoff.
pub fn resume_repo_fix_hitl(
    repo_root: &Path,
    state_path: &Path,
    approve_node_id: &str,
    options: &RepoFixOptions,
) -> Result<PlanRunReport> {
    let store = Arc::new(PlanFileStore::new(state_path));
    let Some(graph) = store.load()? else {
        return Err(OmegaError::Persist(format!(
            "no persisted PlanGraph found at '{}'",
            state_path.display()
        )));
    };
    let watched_files = collect_watched_files(&graph);
    let sandbox = crate::sandbox::CommandSandbox::resolve(options.sandbox.clone())?;
    let handler = Arc::new(GitRepoHandler::new(repo_root)?.with_sandbox(sandbox));
    let perception = Arc::new(CompositePerception::new().add_adapter(Arc::new(
        RepoPerceptionAdapter::new(repo_root, watched_files)?,
    )));
    let router = Arc::new(build_reasoning_router(options.llm.as_ref())?);
    let policy = AutonomyPolicy::with_level(options.level);
    let mut executor = PlanExecutor::new(store, handler, router, policy)
        .with_perception(perception)
        .with_require_verifier_for_replan(!options.skip_verifier);

    let memory_arc = load_memory_store(options.memory_path.as_deref())?;
    if let Some((_, ref arc)) = memory_arc {
        executor = executor.with_memory_store(Arc::clone(arc));
    }
    let result = executor.resume_after_hitl_approval(approve_node_id, true);
    persist_memory_store(memory_arc)?;
    result
}

/// Explicitly denies a persisted `WaitingApproval` node in `state_path`, marking it
/// failed (and freezing downstream nodes fail-closed) without executing it.
pub fn deny_repo_fix_hitl(
    state_path: &Path,
    deny_node_id: &str,
    reason: &str,
) -> Result<PlanRunReport> {
    let store = PlanFileStore::new(state_path);
    let Some(mut graph) = store.load()? else {
        return Err(OmegaError::Persist(format!(
            "no persisted PlanGraph found at '{}'",
            state_path.display()
        )));
    };
    let Some(node) = graph.nodes.get(deny_node_id) else {
        return Err(OmegaError::Config(format!(
            "unknown PlanNode '{deny_node_id}'"
        )));
    };
    if node.status != PlanNodeStatus::WaitingApproval {
        return Err(OmegaError::ConstraintViolation(format!(
            "PlanNode '{deny_node_id}' is {:?}, expected WaitingApproval",
            node.status
        )));
    }
    let frozen = graph.mark_failed(deny_node_id)?;
    store.save(&graph)?;
    let detail = if reason.trim().is_empty() {
        "denied by human operator".to_string()
    } else {
        reason.trim().to_string()
    };
    let level = graph.goal.autonomy_level;
    Ok(PlanRunReport {
        outcome: PlanRunOutcome::Halted {
            node_id: deny_node_id.to_string(),
            reason: format!("HITL denied: {detail} (frozen downstream: {frozen:?})"),
        },
        graph,
        steps_executed: 0,
        rollbacks_performed: 0,
        replans_applied: 0,
        final_autonomy_level: level,
        reasoning_ledger: Default::default(),
        world_state_revision: 0,
        world_state_fingerprint: String::new(),
        world_drift_events: 0,
        trace: vec![crate::executor::PlanExecutionTraceEntry {
            node_id: deny_node_id.to_string(),
            event: "halted".into(),
            detail: format!("HITL denied: {detail}"),
        }],
    })
}

/// Captures a live [`WorldState`] snapshot and SHA-256 fingerprint for a Git repository.
pub fn inspect_repo_world_json(repo_root: &Path, watched_files: Vec<String>) -> Result<String> {
    let adapter = RepoPerceptionAdapter::new(repo_root, watched_files)?;
    let perception = CompositePerception::new().add_adapter(Arc::new(adapter));
    let mut state = WorldState::new();
    let _ = perception.refresh_world(&mut state, DEFAULT_MIN_SENSOR_CONFIDENCE)?;
    let payload = serde_json::json!({
        "revision": state.revision,
        "fingerprint": state.fingerprint(),
        "facts": state.facts,
    });
    serde_json::to_string_pretty(&payload)
        .map_err(|err| OmegaError::Persist(format!("failed to serialize WorldState JSON: {err}")))
}

/// Runs offline sleep-phase consolidation on a persisted [`HybridMemoryStore`] file
/// and writes the compacted store back atomically.
pub fn consolidate_memory_file(path: &Path) -> Result<String> {
    let mut store = HybridMemoryStore::load_from(path)?;
    let summary = store.consolidate(current_epoch_secs());
    store.save_to(path)?;
    serde_json::to_string_pretty(&summary).map_err(|err| {
        OmegaError::Persist(format!("failed to serialize ConsolidationSummary: {err}"))
    })
}

/// Renders a human-readable ASCII DAG overview of a [`PlanGraph`] for `top`.
pub fn render_plan_dag_ascii(
    graph: &PlanGraph,
    level: AutonomyLevel,
    world_fingerprint: Option<&str>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "=== Omega Cognitive Kernel v6.0 — Agent Top ===");
    let _ = writeln!(
        out,
        "Goal     : {} ({})",
        graph.goal.goal_id, graph.goal.objective
    );
    let _ = writeln!(
        out,
        "Autonomy : {} | Replans: {}/{} | Step Cap: {}",
        level.as_str(),
        graph.replans_used,
        graph.goal.max_replans,
        graph.goal.max_steps
    );
    if let Some(fp) = world_fingerprint {
        let short_fp = fp.get(..16).unwrap_or(fp);
        let _ = writeln!(out, "World FP : {short_fp}...");
    }
    let _ = writeln!(out, "Nodes ({}):", graph.nodes.len());

    let ordered_ids = graph
        .validate()
        .unwrap_or_else(|_| graph.nodes.keys().cloned().collect());
    for node_id in ordered_ids {
        let Some(node) = graph.nodes.get(&node_id) else {
            continue;
        };
        let badge = match node.status {
            PlanNodeStatus::Verified => "[OK]",
            PlanNodeStatus::Ready => "[READY]",
            PlanNodeStatus::Running => "[RUN]",
            PlanNodeStatus::WaitingApproval => "[WAIT-HITL]",
            PlanNodeStatus::Approved => "[APPROVED]",
            PlanNodeStatus::Failed => "[FAIL]",
            PlanNodeStatus::BlockedByUpstream => "[BLOCKED]",
            PlanNodeStatus::Replanned => "[REPLANNED]",
            PlanNodeStatus::Pending => "[PEND]",
        };
        let risk = match node.risk_tier {
            ActionRiskTier::Read => "read",
            ActionRiskTier::ClickSafe => "click_safe",
            ActionRiskTier::ReversibleWrite => "reversible_write",
            ActionRiskTier::Destructive => "destructive",
        };
        let deps = if node.depends_on.is_empty() {
            "-".to_string()
        } else {
            node.depends_on.join(",")
        };
        let ckpt = node
            .rollback_checkpoint_id
            .map(|id| format!(" ckpt={id}"))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "  {badge:<11} {node_id} [{risk}] deps=[{deps}] attempts={}{ckpt} :: {}",
            node.attempts, node.intent
        );
    }
    out
}

/// Loads persisted plan state from `state_path` and renders the ASCII `top` view.
pub fn render_top_view(state_path: &Path, repo_root: Option<&Path>) -> Result<String> {
    let store = PlanFileStore::new(state_path);
    let Some(graph) = store.load()? else {
        return Err(OmegaError::Persist(format!(
            "no persisted PlanGraph found at '{}'",
            state_path.display()
        )));
    };
    let world_fp = if let Some(root) = repo_root {
        let adapter = RepoPerceptionAdapter::new(root, Vec::new())?;
        let perception = CompositePerception::new().add_adapter(Arc::new(adapter));
        let mut ws = WorldState::new();
        let _ = perception.refresh_world(&mut ws, DEFAULT_MIN_SENSOR_CONFIDENCE)?;
        Some(ws.fingerprint())
    } else {
        None
    };
    Ok(render_plan_dag_ascii(
        &graph,
        graph.goal.autonomy_level,
        world_fp.as_deref(),
    ))
}

/// Starts the authenticated HTTP + SSE [`CollabServer`] reading its Bearer token
/// from environment variable `token_env` (fail-closed if unset or blank).
pub fn start_collab_server(
    bind_addr: &str,
    token_env: &str,
    state_path: &Path,
    level: AutonomyLevel,
) -> Result<CollabServerHandle> {
    let token = std::env::var(token_env).map_err(|_| {
        OmegaError::Config(format!(
            "missing required Bearer token environment variable '{token_env}' (fail-closed)"
        ))
    })?;
    let cfg = CollabServerConfig::new(bind_addr, token)?;
    let store = Arc::new(PlanFileStore::new(state_path));
    let hub = Arc::new(CollabHub::try_new(
        AutonomyPolicy::with_level(level),
        Some(store),
    )?);
    CollabServer::start(cfg, hub)
}

/// Returns the current [`V6ContractManifest`] as pretty JSON.
pub fn render_v6_contract_json() -> Result<String> {
    serde_json::to_string_pretty(&V6ContractManifest::current()).map_err(|err| {
        OmegaError::Persist(format!("failed to serialize V6ContractManifest: {err}"))
    })
}

pub(super) fn execute_plan_graph(
    repo_root: &Path,
    graph: PlanGraph,
    state_path: &Path,
    options: &RepoFixOptions,
    router: Arc<ReasoningRouter>,
) -> Result<PlanRunReport> {
    execute_plan_graph_with_hooks(
        repo_root,
        graph,
        state_path,
        options,
        router,
        &RepoFixRunHooks::default(),
    )
}

pub(super) fn execute_plan_graph_with_hooks(
    repo_root: &Path,
    graph: PlanGraph,
    state_path: &Path,
    options: &RepoFixOptions,
    router: Arc<ReasoningRouter>,
    hooks: &RepoFixRunHooks,
) -> Result<PlanRunReport> {
    execute_plan_graph_with_hooks_and_budget(
        repo_root, graph, state_path, options, router, hooks, None,
    )
}

/// Probes available OS/container hard-sandbox backends on the current host and returns pretty JSON.
pub fn probe_sandboxes_json() -> Result<String> {
    let report = crate::sandbox::probe_available_sandboxes();
    serde_json::to_string_pretty(&report)
        .map_err(|err| OmegaError::Persist(format!("serialize SandboxProbeReport: {err}")))
}

pub(super) fn execute_plan_graph_with_hooks_and_budget(
    repo_root: &Path,
    graph: PlanGraph,
    state_path: &Path,
    options: &RepoFixOptions,
    router: Arc<ReasoningRouter>,
    hooks: &RepoFixRunHooks,
    max_cost_micros: Option<u64>,
) -> Result<PlanRunReport> {
    let watched_files = collect_watched_files(&graph);
    let store = Arc::new(PlanFileStore::new(state_path));
    let sandbox = crate::sandbox::CommandSandbox::resolve(options.sandbox.clone())?;
    let handler = Arc::new(GitRepoHandler::new(repo_root)?.with_sandbox(sandbox));
    let perception = Arc::new(CompositePerception::new().add_adapter(Arc::new(
        RepoPerceptionAdapter::new(repo_root, watched_files)?,
    )));
    let mut policy = AutonomyPolicy::with_level(options.level);
    if let Some(cap) = max_cost_micros {
        policy.max_cost_micros = cap.max(1);
    }
    let mut executor = PlanExecutor::new(store, handler, router, policy)
        .with_perception(perception)
        .with_require_verifier_for_replan(!options.skip_verifier);

    if let Some(ref flag) = hooks.cancel_flag {
        executor = executor.with_cancel_flag(Arc::clone(flag));
    }
    if let Some(ref cb) = hooks.on_progress {
        executor = executor.with_progress_callback(Arc::clone(cb));
    }

    let memory_arc = load_memory_store(options.memory_path.as_deref())?;
    if let Some((_, ref arc)) = memory_arc {
        executor = executor.with_memory_store(Arc::clone(arc));
    }
    let run_result = executor.run(graph);
    persist_memory_store(memory_arc)?;
    run_result
}

fn load_memory_store(
    memory_path: Option<&Path>,
) -> Result<Option<(PathBuf, Arc<Mutex<HybridMemoryStore>>)>> {
    let Some(path) = memory_path else {
        return Ok(None);
    };
    let loaded = if path.exists() {
        HybridMemoryStore::load_from(path)?
    } else {
        HybridMemoryStore::new()
    };
    Ok(Some((path.to_path_buf(), Arc::new(Mutex::new(loaded)))))
}

fn persist_memory_store(slot: Option<(PathBuf, Arc<Mutex<HybridMemoryStore>>)>) -> Result<()> {
    if let Some((path, arc)) = slot {
        let guard = match arc.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.save_to(&path)?;
    }
    Ok(())
}

fn collect_watched_files(graph: &PlanGraph) -> Vec<String> {
    let mut watched_set = BTreeSet::new();
    for node in graph.nodes.values() {
        if let Ok(
            RepoFixAction::InspectFile { relative_path, .. }
            | RepoFixAction::ApplySearchReplace { relative_path, .. }
            | RepoFixAction::ApplyUnifiedDiff { relative_path, .. },
        ) = RepoFixAction::from_intent_json(&node.intent)
        {
            watched_set.insert(relative_path);
        }
    }
    watched_set.into_iter().collect()
}

/// Resolves CLI `--llm-provider`, `--llm-base-url`, `--llm-model`, and `--llm-api-key-env`
/// flags into a normalized [`RepoFixLlmOptions`].
#[allow(clippy::too_many_arguments)]
pub fn resolve_cli_llm_options(
    llm_provider: &str,
    llm_base_url: Option<&str>,
    llm_model: Option<&str>,
    verifier_model: Option<&str>,
    llm_api_key_env: Option<&str>,
    llm_timeout_secs: u64,
    llm_input_cost_micros_per_1k: u64,
    llm_output_cost_micros_per_1k: u64,
    allow_insecure_http: bool,
) -> Result<Option<RepoFixLlmOptions>> {
    let provider_trimmed = llm_provider.trim();
    let explicit_provider =
        !provider_trimmed.is_empty() && !provider_trimmed.eq_ignore_ascii_case("auto");

    match (llm_base_url, llm_model) {
        (Some(base_url), Some(model)) => {
            let protocol = resolve_llm_protocol(provider_trimmed, Some(base_url))?;
            let env_name = llm_api_key_env
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| protocol.default_api_key_env());
            let api_key = std::env::var(env_name)
                .ok()
                .filter(|v| !v.trim().is_empty());
            Ok(Some(RepoFixLlmOptions {
                base_url: base_url.to_string(),
                model: model.to_string(),
                protocol,
                verifier_model: verifier_model.map(ToString::to_string),
                api_key,
                timeout_secs: llm_timeout_secs,
                input_cost_micros_per_1k: llm_input_cost_micros_per_1k,
                output_cost_micros_per_1k: llm_output_cost_micros_per_1k,
                allow_insecure_http,
                fast_tier: None,
            }))
        }
        (None, Some(model)) if explicit_provider => {
            let protocol = resolve_llm_protocol(provider_trimmed, None)?;
            let env_name = llm_api_key_env
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| protocol.default_api_key_env());
            let api_key = std::env::var(env_name)
                .ok()
                .filter(|v| !v.trim().is_empty());
            Ok(Some(RepoFixLlmOptions {
                base_url: protocol.default_base_url().to_string(),
                model: model.to_string(),
                protocol,
                verifier_model: verifier_model.map(ToString::to_string),
                api_key,
                timeout_secs: llm_timeout_secs,
                input_cost_micros_per_1k: llm_input_cost_micros_per_1k,
                output_cost_micros_per_1k: llm_output_cost_micros_per_1k,
                allow_insecure_http,
                fast_tier: None,
            }))
        }
        (Some(_), None) => Err(OmegaError::Config(
            "--llm-model is required when --llm-base-url is provided".into(),
        )),
        (None, Some(_)) => Err(OmegaError::Config(
            "--llm-base-url (or an explicit --llm-provider openai|anthropic|gemini) is required when --llm-model is provided".into(),
        )),
        (None, None) if explicit_provider => Err(OmegaError::Config(
            "--llm-model is required when --llm-provider is explicitly set".into(),
        )),
        (None, None) => Ok(None),
    }
}

/// Resolves optional secondary fast-tier CLI flags (`--fast-llm-*`) into an [`LlmTierEndpoint`]
/// for Dual-Model Cascade routing (`v7.0`).
#[allow(clippy::too_many_arguments)]
pub fn resolve_cli_fast_tier_options(
    fast_provider: &str,
    fast_base_url: Option<&str>,
    fast_model: Option<&str>,
    fast_api_key_env: Option<&str>,
    timeout_secs: u64,
    input_cost_micros_per_1k: u64,
    output_cost_micros_per_1k: u64,
    allow_insecure_http: bool,
) -> Result<Option<LlmTierEndpoint>> {
    let Some(resolved) = resolve_cli_llm_options(
        fast_provider,
        fast_base_url,
        fast_model,
        None,
        fast_api_key_env,
        timeout_secs,
        input_cost_micros_per_1k,
        output_cost_micros_per_1k,
        allow_insecure_http,
    )?
    else {
        return Ok(None);
    };
    Ok(Some(LlmTierEndpoint {
        base_url: resolved.base_url,
        model: resolved.model,
        protocol: resolved.protocol,
        api_key: resolved.api_key,
        timeout_secs: resolved.timeout_secs,
        input_cost_micros_per_1k: resolved.input_cost_micros_per_1k,
        output_cost_micros_per_1k: resolved.output_cost_micros_per_1k,
        allow_insecure_http: resolved.allow_insecure_http,
    }))
}

pub(super) fn build_reasoning_router(llm: Option<&RepoFixLlmOptions>) -> Result<ReasoningRouter> {
    build_reasoning_router_with_hooks(llm, &RepoFixRunHooks::default())
}

pub(crate) fn build_reasoning_router_with_hooks(
    llm: Option<&RepoFixLlmOptions>,
    hooks: &RepoFixRunHooks,
) -> Result<ReasoningRouter> {
    #[cfg_attr(not(feature = "http-llm"), allow(unused_mut))]
    let mut router = ReasoningRouter::new();
    let Some(llm) = llm else {
        return Ok(router);
    };

    #[cfg(feature = "http-llm")]
    {
        use crate::http_llm::{OpenAiCompatibleBackend, OpenAiCompatibleConfig};
        use crate::reasoning::ReasoningRole;

        let mut planner_cfg = OpenAiCompatibleConfig::new(&llm.base_url, &llm.model)
            .with_protocol(llm.protocol)
            .with_api_key(llm.api_key.clone())
            .with_timeout_secs(llm.timeout_secs)
            .with_pricing_micros_per_1k(llm.input_cost_micros_per_1k, llm.output_cost_micros_per_1k)
            .with_allow_insecure_http(llm.allow_insecure_http)
            .with_backend_name(format!("planner:{}", llm.model));
        if let Some(ref on_token) = hooks.on_token {
            planner_cfg = planner_cfg.with_stream_callback(Arc::clone(on_token));
        }
        let planner_backend = Arc::new(OpenAiCompatibleBackend::new(planner_cfg)?);
        router.register_backend(ReasoningRole::Planner, Arc::clone(&planner_backend) as _);

        // Dual-Model Cascade: if a lightweight/local `fast_tier` is configured, register it
        // first on `ReasoningRole::Fast` and register the strong primary Planner as automatic
        // failover fallback.
        if let Some(ref fast) = llm.fast_tier {
            let mut fast_cfg = OpenAiCompatibleConfig::new(&fast.base_url, &fast.model)
                .with_protocol(fast.protocol)
                .with_api_key(fast.api_key.clone())
                .with_timeout_secs(fast.timeout_secs)
                .with_pricing_micros_per_1k(
                    fast.input_cost_micros_per_1k,
                    fast.output_cost_micros_per_1k,
                )
                .with_allow_insecure_http(fast.allow_insecure_http)
                .with_backend_name(format!("fast:{}", fast.model));
            if let Some(ref on_token) = hooks.on_token {
                fast_cfg = fast_cfg.with_stream_callback(Arc::clone(on_token));
            }
            let fast_backend = Arc::new(OpenAiCompatibleBackend::new(fast_cfg)?);
            router.register_backend(ReasoningRole::Fast, fast_backend);
        }
        router.register_backend(ReasoningRole::Fast, planner_backend);

        let verifier_model = llm
            .verifier_model
            .as_deref()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or(&llm.model);
        let verifier_cfg = OpenAiCompatibleConfig::new(&llm.base_url, verifier_model)
            .with_protocol(llm.protocol)
            .with_api_key(llm.api_key.clone())
            .with_timeout_secs(llm.timeout_secs)
            .with_pricing_micros_per_1k(llm.input_cost_micros_per_1k, llm.output_cost_micros_per_1k)
            .with_allow_insecure_http(llm.allow_insecure_http)
            .with_backend_name(format!("verifier:{verifier_model}"));
        let verifier_backend = Arc::new(OpenAiCompatibleBackend::new(verifier_cfg)?);
        router.register_backend(ReasoningRole::Verifier, verifier_backend);
        Ok(router)
    }

    #[cfg(not(feature = "http-llm"))]
    {
        let _ = (llm, hooks);
        Err(OmegaError::Config(
            "HTTP LLM routing requires building with the `http-llm` (or `ureq`) feature enabled"
                .into(),
        ))
    }
}

pub(super) fn current_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
