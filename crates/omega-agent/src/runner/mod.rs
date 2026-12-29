//! Shared high-level CLI/SDK runner, native `--goal` PlanGraph generator, and
//! HITL approval/denial resume helpers (`v6.2`–`v6.3`).
//!
//! Centralizes the shared application logic used by both the standalone
//! `omega-agent` CLI (`omega-cognitive-cli`) and the converged
//! `omega-kernel agent` subcommand so both entry points stay 100% consistent
//! without duplicating business logic or requiring `clap` inside `omega-agent`.

mod goal;
#[cfg(test)]
mod tests;

pub use goal::{run_repo_fix_goal, run_repo_fix_goal_with_hooks};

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
        }
    }

    /// Sets the wire protocol ([`LlmApiProtocol`]).
    pub fn with_protocol(mut self, protocol: LlmApiProtocol) -> Self {
        self.protocol = protocol;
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
    /// Pluggable OS/container command sandbox configuration (defaults to `Host`).
    pub sandbox: crate::sandbox::SandboxConfig,
}

impl Default for RepoFixOptions {
    fn default() -> Self {
        Self {
            level: AutonomyLevel::L2BoundedReversible,
            memory_path: None,
            llm: None,
            skip_verifier: false,
            sandbox: crate::sandbox::SandboxConfig::host(),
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

/// Optional live progress and operator cancellation hooks for repository fix runs.
#[derive(Clone, Default)]
pub struct RepoFixRunHooks {
    /// Shared KillSwitch cancellation flag; setting to `true` halts execution fail-closed.
    pub cancel_flag: Option<Arc<AtomicBool>>,
    /// Optional live progress callback invoked as planning stages and DAG steps execute.
    pub on_progress: Option<ProgressCallback>,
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
            | RepoFixAction::ApplySearchReplace { relative_path, .. },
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

pub(super) fn build_reasoning_router(llm: Option<&RepoFixLlmOptions>) -> Result<ReasoningRouter> {
    #[cfg_attr(not(feature = "http-llm"), allow(unused_mut))]
    let mut router = ReasoningRouter::new();
    let Some(llm) = llm else {
        return Ok(router);
    };

    #[cfg(feature = "http-llm")]
    {
        use crate::http_llm::{OpenAiCompatibleBackend, OpenAiCompatibleConfig};
        use crate::reasoning::ReasoningRole;

        let planner_cfg = OpenAiCompatibleConfig::new(&llm.base_url, &llm.model)
            .with_protocol(llm.protocol)
            .with_api_key(llm.api_key.clone())
            .with_timeout_secs(llm.timeout_secs)
            .with_pricing_micros_per_1k(llm.input_cost_micros_per_1k, llm.output_cost_micros_per_1k)
            .with_allow_insecure_http(llm.allow_insecure_http)
            .with_backend_name(format!("planner:{}", llm.model));
        let planner_backend = Arc::new(OpenAiCompatibleBackend::new(planner_cfg)?);
        router.register_backend(ReasoningRole::Planner, Arc::clone(&planner_backend) as _);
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
        let _ = llm;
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

/// Configuration for attaching an external MCP server (`stdio` or Streamable HTTP)
/// fail-closed to a `--goal` repository fix run or discovery probe.
#[derive(Clone)]
pub struct McpServerAttachment {
    /// Logical MCP server namespace (`mcp::<server_name>::<tool>`).
    pub server_name: String,
    /// Optional local `stdio` MCP server executable (mutually exclusive with `http_url`).
    pub stdio_command: Option<String>,
    /// Arguments passed to `stdio_command`.
    pub stdio_args: Vec<String>,
    /// Optional Streamable HTTP / JSON-RPC MCP endpoint URL (`https://...` or loopback `http://`).
    pub http_url: Option<String>,
    /// Optional direct Bearer token (e.g., from OS Keyring or session RAM; never logged).
    pub bearer_token: Option<String>,
    /// Optional environment variable name supplying a fallback Bearer token for HTTP MCP requests.
    pub bearer_token_env: Option<String>,
    /// Allow plaintext `http://` to non-loopback hosts (default `false`).
    pub allow_insecure_http: bool,
    /// Per-RPC timeout in seconds.
    pub timeout_secs: u64,
    /// Explicit tool names promoted to `ActionRiskTier::Read` (all other tools remain `Destructive`).
    pub allow_read_tools: Vec<String>,
    /// Explicit tool names denied fail-closed.
    pub deny_tools: Vec<String>,
    /// Opt into promoting tools carrying `readOnlyHint: true` (and not `destructiveHint: true`) to `Read`.
    pub trust_read_only_hint: bool,
}

impl std::fmt::Debug for McpServerAttachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServerAttachment")
            .field("server_name", &self.server_name)
            .field("stdio_command", &self.stdio_command)
            .field("stdio_args", &self.stdio_args)
            .field("http_url", &self.http_url)
            .field(
                "bearer_token",
                &self.bearer_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("bearer_token_env", &self.bearer_token_env)
            .field("allow_insecure_http", &self.allow_insecure_http)
            .field("timeout_secs", &self.timeout_secs)
            .field("allow_read_tools", &self.allow_read_tools)
            .field("deny_tools", &self.deny_tools)
            .field("trust_read_only_hint", &self.trust_read_only_hint)
            .finish()
    }
}

impl Default for McpServerAttachment {
    fn default() -> Self {
        Self {
            server_name: "mcp-server".into(),
            stdio_command: None,
            stdio_args: Vec::new(),
            http_url: None,
            bearer_token: None,
            bearer_token_env: None,
            allow_insecure_http: false,
            timeout_secs: crate::mcp::DEFAULT_MCP_TIMEOUT_SECS,
            allow_read_tools: Vec::new(),
            deny_tools: Vec::new(),
            trust_read_only_hint: false,
        }
    }
}

/// Options for discovering and fail-closed classifying tools from an external MCP server.
#[derive(Clone)]
pub struct McpDiscoverOptions {
    /// Logical MCP server namespace (e.g., `"github"` or `"ops-local"`).
    pub server_name: String,
    /// Optional local `stdio` MCP server command executable.
    pub stdio_command: Option<String>,
    /// Arguments passed to `stdio_command`.
    pub stdio_args: Vec<String>,
    /// Optional Streamable HTTP / JSON-RPC MCP endpoint URL (`https://...` or loopback `http://`).
    pub http_url: Option<String>,
    /// Optional direct Bearer token (overrides `bearer_token_env`; never logged).
    pub bearer_token: Option<String>,
    /// Optional environment variable name supplying a Bearer token for HTTP MCP requests.
    pub bearer_token_env: Option<String>,
    /// Allow plaintext `http://` to non-loopback hosts (default `false`).
    pub allow_insecure_http: bool,
    /// Per-RPC timeout in seconds.
    pub timeout_secs: u64,
    /// Explicit tool names promoted to `ActionRiskTier::Read`.
    pub allow_read_tools: Vec<String>,
    /// Explicit tool names denied fail-closed.
    pub deny_tools: Vec<String>,
    /// Opt into promoting tools carrying `readOnlyHint: true` (and not `destructiveHint: true`) to `Read`.
    pub trust_read_only_hint: bool,
    /// Autonomy level used to preview per-tool decisions (defaults to `L2BoundedReversible`).
    pub level: AutonomyLevel,
}

impl std::fmt::Debug for McpDiscoverOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpDiscoverOptions")
            .field("server_name", &self.server_name)
            .field("stdio_command", &self.stdio_command)
            .field("stdio_args", &self.stdio_args)
            .field("http_url", &self.http_url)
            .field(
                "bearer_token",
                &self.bearer_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("bearer_token_env", &self.bearer_token_env)
            .field("allow_insecure_http", &self.allow_insecure_http)
            .field("timeout_secs", &self.timeout_secs)
            .field("allow_read_tools", &self.allow_read_tools)
            .field("deny_tools", &self.deny_tools)
            .field("trust_read_only_hint", &self.trust_read_only_hint)
            .field("level", &self.level)
            .finish()
    }
}

impl Default for McpDiscoverOptions {
    fn default() -> Self {
        Self {
            server_name: "mcp-server".into(),
            stdio_command: None,
            stdio_args: Vec::new(),
            http_url: None,
            bearer_token: None,
            bearer_token_env: None,
            allow_insecure_http: false,
            timeout_secs: crate::mcp::DEFAULT_MCP_TIMEOUT_SECS,
            allow_read_tools: Vec::new(),
            deny_tools: Vec::new(),
            trust_read_only_hint: false,
            level: AutonomyLevel::L2BoundedReversible,
        }
    }
}

impl McpDiscoverOptions {
    /// Converts discovery options into an [`McpServerAttachment`] for bridge construction.
    pub fn to_attachment(&self) -> McpServerAttachment {
        McpServerAttachment {
            server_name: self.server_name.clone(),
            stdio_command: self.stdio_command.clone(),
            stdio_args: self.stdio_args.clone(),
            http_url: self.http_url.clone(),
            bearer_token: self.bearer_token.clone(),
            bearer_token_env: self.bearer_token_env.clone(),
            allow_insecure_http: self.allow_insecure_http,
            timeout_secs: self.timeout_secs,
            allow_read_tools: self.allow_read_tools.clone(),
            deny_tools: self.deny_tools.clone(),
            trust_read_only_hint: self.trust_read_only_hint,
        }
    }
}

/// Structured governance summary for a single discovered MCP tool.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct McpDiscoveredToolReport {
    /// Canonical tool ID (`mcp::<server>::<name>`).
    pub tool_id: String,
    /// Raw MCP tool name reported by `tools/list`.
    pub name: String,
    /// Tool description from the MCP server.
    pub description: String,
    /// Effective risk tier assigned by [`crate::mcp::McpToolPolicy`].
    pub risk_tier: String,
    /// Effective autonomy evaluation decision at the requested [`AutonomyLevel`].
    pub autonomy_decision: String,
}

/// Typed discovery & governance report returned by [`discover_mcp_tools`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct McpDiscoveryReport {
    /// Logical MCP server namespace.
    pub server: String,
    /// Autonomy level used to preview per-tool decisions.
    pub autonomy_level: String,
    /// Total tools registered after policy classification (excluding denied tools).
    pub registered_count: usize,
    /// Detailed per-tool governance records.
    pub tools: Vec<McpDiscoveredToolReport>,
}

/// Builds a fail-closed [`crate::mcp::McpToolBridge`] from an [`McpServerAttachment`].
pub fn build_mcp_bridge(spec: &McpServerAttachment) -> Result<crate::mcp::McpToolBridge> {
    let transport: Arc<dyn crate::mcp::McpTransport> = match (
        spec.stdio_command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        spec.http_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        (Some(cmd), None) => Arc::new(crate::mcp::StdioMcpTransport::new(
            &spec.server_name,
            cmd,
            spec.stdio_args.clone(),
        )?),
        (None, Some(url)) => {
            #[cfg(feature = "http-llm")]
            {
                let token = spec
                    .bearer_token
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .or_else(|| {
                        spec.bearer_token_env
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .and_then(|env_name| std::env::var(env_name).ok())
                            .filter(|v| !v.trim().is_empty())
                    });
                Arc::new(crate::mcp::HttpMcpTransport::new(
                    &spec.server_name,
                    url,
                    token,
                    spec.timeout_secs.max(1),
                    spec.allow_insecure_http,
                )?)
            }
            #[cfg(not(feature = "http-llm"))]
            {
                let _ = url;
                return Err(OmegaError::Config(
                    "HTTP MCP transport requires building with the `http-llm` (or `ureq`) feature enabled"
                        .into(),
                ));
            }
        }
        (Some(_), Some(_)) => {
            return Err(OmegaError::Config(
                "--mcp-stdio-cmd and --mcp-http-url are mutually exclusive".into(),
            ));
        }
        (None, None) => {
            return Err(OmegaError::Config(
                "either --mcp-stdio-cmd or --mcp-http-url must be specified for MCP server".into(),
            ));
        }
    };

    let mut policy = crate::mcp::McpToolPolicy::fail_closed()
        .with_trust_read_only_hint(spec.trust_read_only_hint);
    for name in &spec.allow_read_tools {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            policy = policy.with_tool_tier(trimmed.to_string(), ActionRiskTier::Read);
        }
    }
    for name in &spec.deny_tools {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            policy = policy.deny_tool(trimmed.to_string());
        }
    }

    Ok(crate::mcp::McpToolBridge::new(transport, policy))
}

/// Connects to an external MCP server (`stdio` or HTTP JSON-RPC), discovers its tools,
/// registers them fail-closed into [`crate::ToolRegistry`], and returns a typed
/// [`McpDiscoveryReport`] showing each tool's effective risk tier and autonomy decision.
pub fn discover_mcp_tools(opts: &McpDiscoverOptions) -> Result<McpDiscoveryReport> {
    let bridge = build_mcp_bridge(&opts.to_attachment())?;
    let embedder =
        crate::memory::HashedNgramEmbedder::with_dim(crate::memory::DEFAULT_EMBEDDING_DIM);
    let mut registry = crate::orchestrator::ToolRegistry::new();
    let tools = bridge.discover_and_register(&mut registry, &embedder)?;

    let mut autonomy = AutonomyPolicy::with_level(opts.level);
    let now = current_epoch_secs();
    let report_tools: Vec<McpDiscoveredToolReport> = tools
        .iter()
        .map(|t| {
            let decision = autonomy.evaluate(
                &AutonomyContext {
                    scope: format!("mcp:{}/{}", t.server, t.name),
                    risk_tier: t.risk_tier,
                    has_rollback_checkpoint: false,
                    in_hard_sandbox: false,
                    now_epoch_secs: now,
                },
                None,
            );
            let decision_str = match decision {
                AutonomyDecision::Allow => "allow".to_string(),
                AutonomyDecision::RequireHitl { reason } => format!("require_hitl: {reason}"),
                AutonomyDecision::Deny { reason } => format!("deny: {reason}"),
            };
            McpDiscoveredToolReport {
                tool_id: t.tool_id.clone(),
                name: t.name.clone(),
                description: t.description.clone(),
                risk_tier: t.risk_tier.to_string(),
                autonomy_decision: decision_str,
            }
        })
        .collect();

    Ok(McpDiscoveryReport {
        server: opts.server_name.clone(),
        autonomy_level: opts.level.as_str().to_string(),
        registered_count: tools.len(),
        tools: report_tools,
    })
}

/// Connects to an external MCP server (`stdio` or HTTP JSON-RPC), discovers its tools,
/// registers them fail-closed into [`crate::ToolRegistry`], and returns a pretty JSON
/// governance report showing each tool's effective risk tier and autonomy decision.
pub fn discover_mcp_tools_json(opts: &McpDiscoverOptions) -> Result<String> {
    let report = discover_mcp_tools(opts)?;
    serde_json::to_string_pretty(&report)
        .map_err(|err| OmegaError::Persist(format!("serialize MCP discovery report: {err}")))
}

const MAX_FOLLOW_UP_DIFF_BYTES: usize = 6 * 1024;

fn run_git_capture(dir: &Path, args: &[&str]) -> std::result::Result<String, String> {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| format!("failed to spawn git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Err(if stderr.is_empty() { stdout } else { stderr })
    }
}

/// Safely initializes a non-Git local folder as a Git repository with an initial baseline
/// commit so `omega-agent` / `Agent Studio` checkpoint rollback works immediately.
///
/// Fails closed if `dir` does not exist, is not a directory, or already contains `.git`.
pub fn init_git_repository(dir: &Path) -> Result<String> {
    if !dir.is_dir() {
        return Err(OmegaError::Config(format!(
            "'{}' is not an existing directory",
            dir.display()
        )));
    }
    if dir.join(".git").exists() {
        return Err(OmegaError::Config(format!(
            "'{}' is already a Git repository",
            dir.display()
        )));
    }

    run_git_capture(dir, &["init"])
        .map_err(|e| OmegaError::Persist(format!("git init failed: {e}")))?;

    // Ensure repo-local author metadata exists when the host has no global git config.
    if run_git_capture(dir, &["config", "user.name"])
        .map(|s| s.trim().is_empty())
        .unwrap_or(true)
    {
        let _ = run_git_capture(dir, &["config", "user.name", "Omega Operator"]);
    }
    if run_git_capture(dir, &["config", "user.email"])
        .map(|s| s.trim().is_empty())
        .unwrap_or(true)
    {
        let _ = run_git_capture(dir, &["config", "user.email", "omega@localhost"]);
    }

    run_git_capture(dir, &["add", "-A"])
        .map_err(|e| OmegaError::Persist(format!("git add -A failed: {e}")))?;
    run_git_capture(
        dir,
        &[
            "commit",
            "--allow-empty",
            "-m",
            "chore: initial baseline before Omega Studio",
        ],
    )
    .map_err(|e| OmegaError::Persist(format!("git commit baseline failed: {e}")))?;

    let branch = run_git_capture(dir, &["rev-parse", "--abbrev-ref", "HEAD"])
        .unwrap_or_else(|_| "main".into());
    Ok(branch.trim().to_string())
}

/// Collects a bounded follow-up context block (current branch, `git status`, recent diff,
/// and optional prior run outcome) so multi-turn follow-up refinements edit cleanly on top
/// of previous work on the same branch.
pub fn collect_follow_up_context(
    repo_root: &Path,
    prior_objective: Option<&str>,
    prior_report: Option<&PlanRunReport>,
) -> Result<String> {
    if !repo_root.join(".git").exists() {
        return Err(OmegaError::Config(format!(
            "'{}' is not a Git repository",
            repo_root.display()
        )));
    }

    let branch = run_git_capture(repo_root, &["rev-parse", "--abbrev-ref", "HEAD"])
        .unwrap_or_else(|_| "HEAD".into());
    let status = run_git_capture(repo_root, &["status", "--short"]).unwrap_or_default();
    let mut diff = run_git_capture(repo_root, &["diff", "HEAD", "--unified=2"]).unwrap_or_default();
    let mut diff_source = "working tree vs HEAD";
    if diff.trim().is_empty() {
        if let Ok(last_commit_diff) =
            run_git_capture(repo_root, &["diff", "HEAD~1..HEAD", "--unified=2"])
        {
            if !last_commit_diff.trim().is_empty() {
                diff = last_commit_diff;
                diff_source = "latest commit (HEAD~1..HEAD)";
            }
        }
    }

    let mut out = String::new();
    let _ = writeln!(out, "Current branch: {}", branch.trim());
    if let Some(obj) = prior_objective.map(str::trim).filter(|s| !s.is_empty()) {
        let _ = writeln!(out, "Prior iteration goal: {obj}");
    }
    if let Some(rep) = prior_report {
        let _ = writeln!(
            out,
            "Prior run outcome: {:?} (steps={}, replans={}, rollbacks={}, tokens={})",
            rep.outcome,
            rep.steps_executed,
            rep.replans_applied,
            rep.rollbacks_performed,
            rep.reasoning_ledger.total_tokens
        );
    }
    if !status.trim().is_empty() {
        let _ = writeln!(out, "Working tree status:\n{}", status.trim());
    }
    if !diff.trim().is_empty() {
        let clipped = if diff.len() > MAX_FOLLOW_UP_DIFF_BYTES {
            let mut end = MAX_FOLLOW_UP_DIFF_BYTES;
            while end > 0 && !diff.is_char_boundary(end) {
                end -= 1;
            }
            format!(
                "{}…\n[diff truncated to {MAX_FOLLOW_UP_DIFF_BYTES} bytes]",
                &diff[..end]
            )
        } else {
            diff
        };
        let _ = writeln!(
            out,
            "Recent changes ({diff_source}):\n```diff\n{}\n```",
            clipped.trim()
        );
    }
    Ok(out)
}

/// Builds a concise, ready-to-paste Markdown Pull Request description summarizing
/// the completed repository fix run, git diff stats, verification command, and usage.
pub fn build_pr_summary_markdown(
    repo_root: &Path,
    report: &PlanRunReport,
    objective: &str,
    test_command: &[String],
) -> String {
    let branch = run_git_capture(repo_root, &["rev-parse", "--abbrev-ref", "HEAD"])
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "HEAD".into());
    let mut diff_stat = run_git_capture(repo_root, &["diff", "--stat", "HEAD"]).unwrap_or_default();
    if diff_stat.trim().is_empty() {
        if let Ok(committed) = run_git_capture(repo_root, &["diff", "--stat", "HEAD~1..HEAD"]) {
            if !committed.trim().is_empty() {
                diff_stat = committed;
            }
        }
    }
    let outcome_label = match &report.outcome {
        crate::executor::PlanRunOutcome::Completed => "Completed (all tests verified)".to_string(),
        crate::executor::PlanRunOutcome::PausedForHitl { node_id, reason } => {
            format!("Paused for HITL approval at `{node_id}` ({reason})")
        }
        crate::executor::PlanRunOutcome::Halted { node_id, reason } => {
            format!("Halted at `{node_id}` ({reason})")
        }
        crate::executor::PlanRunOutcome::Failed { node_id, reason } => {
            format!("Failed at `{node_id}` ({reason})")
        }
    };
    let cost_usd = report.reasoning_ledger.total_cost_micros as f64 / 1_000_000.0;
    let test_cmd_display = if test_command.is_empty() {
        "(not specified)".to_string()
    } else {
        test_command.join(" ")
    };

    let mut md = String::new();
    let _ = writeln!(md, "## Summary\n");
    let _ = writeln!(md, "{}\n", objective.trim());
    let _ = writeln!(md, "- **Branch:** `{branch}`");
    let _ = writeln!(md, "- **Outcome:** {outcome_label}");
    let _ = writeln!(
        md,
        "- **Execution stats:** {} step(s), {} replan(s), {} rollback(s)",
        report.steps_executed, report.replans_applied, report.rollbacks_performed
    );
    let _ = writeln!(
        md,
        "- **LLM usage:** {} tokens (${cost_usd:.4} est.)\n",
        report.reasoning_ledger.total_tokens
    );
    if !diff_stat.trim().is_empty() {
        let _ = writeln!(md, "## Changed Files\n");
        let _ = writeln!(md, "```text\n{}\n```\n", diff_stat.trim());
    }
    let _ = writeln!(md, "## Verification\n");
    let _ = writeln!(md, "- `{test_cmd_display}`");
    md
}
