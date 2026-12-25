//! Shared high-level CLI/SDK runner, native `--goal` PlanGraph generator, and
//! HITL approval/denial resume helpers (`v6.2`).
//!
//! Centralizes the shared application logic used by both the standalone
//! `omega-agent` CLI (`omega-cognitive-cli`) and the converged
//! `omega-kernel agent` subcommand so both entry points stay 100% consistent
//! without duplicating business logic or requiring `clap` inside `omega-agent`.

use crate::autonomy::{ActionRiskTier, AutonomyContext, AutonomyDecision, AutonomyPolicy};
use crate::collab::{CollabHub, CollabServer, CollabServerConfig, CollabServerHandle};
use crate::executor::{PlanExecutor, PlanRunOutcome, PlanRunReport};
use crate::memory::HybridMemoryStore;
use crate::perception::{CompositePerception, RepoPerceptionAdapter};
use crate::plan_store::{PlanFileStore, PlanStore};
use crate::planner::{GoalSpec, PlanGraph, PlanNode, PlanNodeStatus};
use crate::reasoning::{
    ReasoningRequest, ReasoningRole, ReasoningRouter, SchemaFieldType, StructuredSchema,
};
use crate::repo_fix::{GitRepoHandler, RepoFixAction, DEFAULT_MAX_INSPECT_BYTES};
use crate::world::{WorldState, DEFAULT_MIN_SENSOR_CONFIDENCE};
use omega_core::{AutonomyLevel, OmegaError, Result, V6ContractManifest};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Default per-request HTTP timeout in seconds for [`RepoFixLlmOptions`].
pub const DEFAULT_RUNNER_LLM_TIMEOUT_SECS: u64 = 60;
/// Maximum number of repository source files automatically scanned in `--goal` mode.
const MAX_AUTO_SCAN_FILES: usize = 12;
/// Maximum total source bytes injected into the initial `--goal` planning prompt.
const MAX_AUTO_SCAN_TOTAL_BYTES: usize = 32 * 1024;
/// Maximum bytes read from a single auto-scanned source file.
const MAX_AUTO_SCAN_SINGLE_FILE_BYTES: usize = 8 * 1024;
/// Directory names skipped during repository auto-scanning.
const IGNORED_SCAN_DIRS: &[&str] = &[
    ".git",
    ".omega-runtime",
    ".omega-panel",
    "target",
    "node_modules",
    "__pycache__",
    ".venv",
    "venv",
    "dist",
    "build",
];

/// OpenAI-compatible / Ollama HTTP LLM routing options for repository fix runs.
#[derive(Clone)]
pub struct RepoFixLlmOptions {
    /// Base URL for the `/chat/completions` API (e.g. `http://127.0.0.1:11434/v1` or `https://api.openai.com/v1`).
    pub base_url: String,
    /// Primary planner/fast model name.
    pub model: String,
    /// Optional independent verifier model name (defaults to `model` when `None`).
    pub verifier_model: Option<String>,
    /// Optional Bearer API key (omit for local unauthenticated Ollama servers).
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
    /// Creates LLM options with safe defaults (`timeout_secs = 60`, `allow_insecure_http = false`).
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            model: model.into(),
            verifier_model: None,
            api_key: None,
            timeout_secs: DEFAULT_RUNNER_LLM_TIMEOUT_SECS,
            input_cost_micros_per_1k: 0,
            output_cost_micros_per_1k: 0,
            allow_insecure_http: false,
        }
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
}

impl Default for RepoFixOptions {
    fn default() -> Self {
        Self {
            level: AutonomyLevel::L2BoundedReversible,
            memory_path: None,
            llm: None,
            skip_verifier: false,
        }
    }
}

/// Options for zero-boilerplate natural-language `--goal` repository fixing.
#[derive(Debug, Clone)]
pub struct GoalFixOptions {
    /// Natural-language bug-fixing objective.
    pub objective: String,
    /// Direct argv test command (allowlisted executable, never invoked via a shell).
    pub test_command: Vec<String>,
    /// Optional explicit repository-relative target files; auto-scanned when empty.
    pub target_files: Vec<String>,
    /// Maximum bounded local replans allowed on test failure or world drift.
    pub max_replans: u32,
    /// When `true`, appends a `Destructive` `git_push` node so execution pauses for HITL before push.
    pub include_destructive_push: bool,
    /// Shared autonomy, memory, and HTTP LLM execution options.
    pub base: RepoFixOptions,
}

#[derive(Debug, Deserialize, Serialize)]
struct ProposedPatch {
    relative_path: String,
    search: String,
    replace: String,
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

/// Zero-boilerplate natural-language repository bug-fixing flow:
/// 1. Opens and validates the target Git repository via [`GitRepoHandler`].
/// 2. Collects target source files (explicit or bounded safe auto-scan).
/// 3. Reproduces the failure using the allowlisted `test_command`.
/// 4. Loads matching [`crate::NegativeConstraint`] lessons from `memory_path` (if configured).
/// 5. Calls [`ReasoningRouter`] (`Planner`) to synthesize validated repo-scoped search/replace patches.
/// 6. Builds a [`PlanGraph`] and runs it end-to-end through [`PlanExecutor`] (checkpoint rollback,
///    bounded local replanning, independent verification, HITL gating, and memory persistence).
pub fn run_repo_fix_goal(
    repo_root: &Path,
    state_path: &Path,
    goal_opts: &GoalFixOptions,
) -> Result<PlanRunReport> {
    if goal_opts.objective.trim().is_empty() {
        return Err(OmegaError::Config(
            "goal objective must not be empty".into(),
        ));
    }
    if goal_opts.test_command.is_empty() {
        return Err(OmegaError::Config(
            "goal mode requires a non-empty --test-cmd argv".into(),
        ));
    }
    let Some(llm_opts) = goal_opts.base.llm.as_ref() else {
        return Err(OmegaError::Config(
            "goal mode requires --llm-base-url and --llm-model".into(),
        ));
    };

    let handler = GitRepoHandler::new(repo_root)?;
    let scanned_files = collect_context_files(&handler, &goal_opts.target_files)?;
    if scanned_files.is_empty() {
        return Err(OmegaError::Config(format!(
            "no readable source files found in repository '{}'",
            handler.repo_root().display()
        )));
    }

    let (pre_passed, repro_output) = handler.run_allowed_command(&goal_opts.test_command)?;

    let memory_constraints = if let Some(mem_path) = &goal_opts.base.memory_path {
        if mem_path.exists() {
            let store = HybridMemoryStore::load_from(mem_path)?;
            let query = format!("{} {repro_output}", goal_opts.objective);
            store
                .matching_constraints(&query, 5)
                .into_iter()
                .map(|c| format!("[{}] {}", c.scope, c.avoid_instruction))
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let router = Arc::new(build_reasoning_router(Some(llm_opts))?);
    let schema =
        StructuredSchema::object("goal_patch_plan").require("patches", SchemaFieldType::Array);

    let files_block = scanned_files
        .iter()
        .map(|(rel, content)| format!("--- FILE: {rel} ---\n{content}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    let constraints_block = if memory_constraints.is_empty() {
        String::new()
    } else {
        format!(
            "\nKnown NegativeConstraints to avoid:\n{}\n",
            memory_constraints
                .iter()
                .map(|c| format!("- {c}"))
                .collect::<Vec<_>>()
                .join("\n")
        )
    };
    let repro_status = if pre_passed {
        "Note: test command currently exits 0 before edits."
    } else {
        "Bug reproduced (test command exited non-zero)."
    };

    let request = ReasoningRequest {
        role: ReasoningRole::Planner,
        system_prompt: concat!(
            "You are a bounded code bug-fixing planner. ",
            "Return ONLY a valid JSON object of the form ",
            "{\"summary\":\"...\",\"patches\":[{\"relative_path\":\"...\",\"search\":\"exact unique snippet\",\"replace\":\"replacement\"}]}. ",
            "Every relative_path MUST stay inside the repository (no '..' or '.git') ",
            "and every search snippet MUST match exactly once in the target file."
        )
        .into(),
        user_prompt: format!(
            "Objective: {}\nTest command: {}\n{repro_status}\nTest output:\n{repro_output}\n{constraints_block}\nRepository source files:\n{files_block}\n",
            goal_opts.objective,
            goal_opts.test_command.join(" "),
        ),
        repair_feedback: None,
    };

    let (parsed, _plan_cost) = router.complete_structured(&request, &schema)?;
    let patches_val = parsed.get("patches").cloned().unwrap_or_default();
    let patches: Vec<ProposedPatch> = serde_json::from_value(patches_val).map_err(|err| {
        OmegaError::SandboxRejection(format!("goal planner patches JSON invalid: {err}"))
    })?;
    if patches.is_empty() {
        return Err(OmegaError::SandboxRejection(
            "goal planner returned an empty patches array".into(),
        ));
    }

    // Fail-closed pre-flight validation of every proposed path before building PlanGraph.
    let mut target_files_set = BTreeSet::new();
    for patch in &patches {
        let _ = handler.resolve_safe_path(&patch.relative_path)?;
        if patch.search.is_empty() {
            return Err(OmegaError::SandboxRejection(format!(
                "goal planner proposed an empty search snippet for '{}'",
                patch.relative_path
            )));
        }
        target_files_set.insert(patch.relative_path.clone());
    }
    let inspect_files: Vec<String> = target_files_set.into_iter().collect();

    let goal_id = format!("goal-{}", current_epoch_secs());
    let graph = build_goal_plan_graph(
        goal_id,
        &goal_opts.objective,
        goal_opts.base.level,
        &inspect_files,
        &patches,
        &goal_opts.test_command,
        goal_opts.max_replans,
        goal_opts.include_destructive_push,
    )?;

    execute_plan_graph(repo_root, graph, state_path, &goal_opts.base, router)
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
    let handler = Arc::new(GitRepoHandler::new(repo_root)?);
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

fn execute_plan_graph(
    repo_root: &Path,
    graph: PlanGraph,
    state_path: &Path,
    options: &RepoFixOptions,
    router: Arc<ReasoningRouter>,
) -> Result<PlanRunReport> {
    let watched_files = collect_watched_files(&graph);
    let store = Arc::new(PlanFileStore::new(state_path));
    let handler = Arc::new(GitRepoHandler::new(repo_root)?);
    let perception = Arc::new(CompositePerception::new().add_adapter(Arc::new(
        RepoPerceptionAdapter::new(repo_root, watched_files)?,
    )));
    let policy = AutonomyPolicy::with_level(options.level);
    let mut executor = PlanExecutor::new(store, handler, router, policy)
        .with_perception(perception)
        .with_require_verifier_for_replan(!options.skip_verifier);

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

fn build_reasoning_router(llm: Option<&RepoFixLlmOptions>) -> Result<ReasoningRouter> {
    #[cfg_attr(not(feature = "http-llm"), allow(unused_mut))]
    let mut router = ReasoningRouter::new();
    let Some(llm) = llm else {
        return Ok(router);
    };

    #[cfg(feature = "http-llm")]
    {
        use crate::http_llm::{OpenAiCompatibleBackend, OpenAiCompatibleConfig};

        let planner_cfg = OpenAiCompatibleConfig::new(&llm.base_url, &llm.model)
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

fn collect_context_files(
    handler: &GitRepoHandler,
    explicit_files: &[String],
) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let mut total_bytes = 0usize;

    if !explicit_files.is_empty() {
        for rel in explicit_files {
            let safe = handler.resolve_safe_path(rel)?;
            let content = read_bounded_utf8(&safe, MAX_AUTO_SCAN_SINGLE_FILE_BYTES)?;
            total_bytes = total_bytes.saturating_add(content.len());
            out.push((rel.clone(), content));
            if total_bytes >= MAX_AUTO_SCAN_TOTAL_BYTES {
                break;
            }
        }
        return Ok(out);
    }

    let mut rel_paths = Vec::new();
    walk_repo_files(handler.repo_root(), Path::new(""), &mut rel_paths);
    rel_paths.sort();

    for rel in rel_paths.into_iter().take(MAX_AUTO_SCAN_FILES) {
        let Ok(safe) = handler.resolve_safe_path(&rel) else {
            continue;
        };
        let Ok(content) = read_bounded_utf8(&safe, MAX_AUTO_SCAN_SINGLE_FILE_BYTES) else {
            continue;
        };
        if total_bytes.saturating_add(content.len()) > MAX_AUTO_SCAN_TOTAL_BYTES && !out.is_empty()
        {
            break;
        }
        total_bytes = total_bytes.saturating_add(content.len());
        out.push((rel, content));
    }
    Ok(out)
}

fn walk_repo_files(repo_root: &Path, rel_dir: &Path, out: &mut Vec<String>) {
    if out.len() >= MAX_AUTO_SCAN_FILES * 4 {
        return;
    }
    let dir = repo_root.join(rel_dir);
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();
    paths.sort();

    for path in paths {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || IGNORED_SCAN_DIRS.contains(&name) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let child_rel = rel_dir.join(name);
        if meta.is_dir() {
            walk_repo_files(repo_root, &child_rel, out);
        } else if meta.is_file() && meta.len() <= (MAX_AUTO_SCAN_SINGLE_FILE_BYTES as u64) * 4 {
            if let Some(rel_str) = child_rel.to_str() {
                out.push(rel_str.replace('\\', "/"));
            }
        }
    }
}

fn read_bounded_utf8(path: &Path, max_bytes: usize) -> Result<String> {
    use std::io::Read;
    let file = fs::File::open(path).map_err(|err| {
        OmegaError::Persist(format!("failed to open '{}': {err}", path.display()))
    })?;
    let mut buf = Vec::new();
    file.take(max_bytes as u64)
        .read_to_end(&mut buf)
        .map_err(|err| {
            OmegaError::Persist(format!("failed to read '{}': {err}", path.display()))
        })?;
    String::from_utf8(buf).map_err(|err| {
        OmegaError::Config(format!(
            "file '{}' is not valid UTF-8: {err}",
            path.display()
        ))
    })
}

#[allow(clippy::too_many_arguments)]
fn build_goal_plan_graph(
    goal_id: String,
    objective: &str,
    autonomy_level: AutonomyLevel,
    inspect_files: &[String],
    patches: &[ProposedPatch],
    test_command: &[String],
    max_replans: u32,
    include_destructive_push: bool,
) -> Result<PlanGraph> {
    let goal = GoalSpec {
        goal_id,
        objective: objective.to_string(),
        success_criteria: vec![format!("{} exits 0", test_command.join(" "))],
        max_steps: 24,
        max_replans,
        autonomy_level,
    };

    let mut nodes = Vec::new();
    nodes.push(PlanNode {
        node_id: "repro".into(),
        depends_on: vec![],
        intent: RepoFixAction::ReproduceBug {
            test_command: test_command.to_vec(),
        }
        .to_intent_json()?,
        expected_postcondition: "bug reproduction observed".into(),
        risk_tier: ActionRiskTier::ClickSafe,
        rollback_checkpoint_id: None,
        expected_state_predicate: None,
        allowed_mutated_keys: vec!["tests.*".into()],
        status: PlanNodeStatus::Pending,
        attempts: 0,
    });

    let mut inspect_ids = Vec::new();
    for (idx, rel) in inspect_files.iter().enumerate() {
        let nid = if inspect_files.len() == 1 {
            "inspect".to_string()
        } else {
            format!("inspect_{}", idx + 1)
        };
        inspect_ids.push(nid.clone());
        nodes.push(PlanNode {
            node_id: nid,
            depends_on: vec!["repro".into()],
            intent: RepoFixAction::InspectFile {
                relative_path: rel.clone(),
                max_bytes: DEFAULT_MAX_INSPECT_BYTES,
            }
            .to_intent_json()?,
            expected_postcondition: format!("read {rel} within repo scope"),
            risk_tier: ActionRiskTier::Read,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: Vec::new(),
            status: PlanNodeStatus::Pending,
            attempts: 0,
        });
    }

    let mut prev_deps = inspect_ids;
    for (idx, patch) in patches.iter().enumerate() {
        let nid = if patches.len() == 1 {
            "patch".to_string()
        } else {
            format!("patch_{}", idx + 1)
        };
        nodes.push(PlanNode {
            node_id: nid.clone(),
            depends_on: prev_deps,
            intent: RepoFixAction::ApplySearchReplace {
                relative_path: patch.relative_path.clone(),
                search: patch.search.clone(),
                replace: patch.replace.clone(),
            }
            .to_intent_json()?,
            expected_postcondition: format!("reversible patch applied to {}", patch.relative_path),
            risk_tier: ActionRiskTier::ReversibleWrite,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: vec![
                format!("file.sha256:{}", patch.relative_path),
                "repo.dirty_files".into(),
            ],
            status: PlanNodeStatus::Pending,
            attempts: 0,
        });
        prev_deps = vec![nid];
    }

    nodes.push(PlanNode {
        node_id: "verify_tests".into(),
        depends_on: prev_deps,
        intent: RepoFixAction::RunTests {
            test_command: test_command.to_vec(),
        }
        .to_intent_json()?,
        expected_postcondition: "all repository tests pass".into(),
        risk_tier: ActionRiskTier::ClickSafe,
        rollback_checkpoint_id: None,
        expected_state_predicate: None,
        allowed_mutated_keys: vec!["tests.*".into()],
        status: PlanNodeStatus::Pending,
        attempts: 0,
    });

    if include_destructive_push {
        nodes.push(PlanNode {
            node_id: "git_push".into(),
            depends_on: vec!["verify_tests".into()],
            intent: RepoFixAction::GitPush {
                remote: "origin".into(),
                branch: "HEAD".into(),
            }
            .to_intent_json()?,
            expected_postcondition: "remote branch updated after HITL approval".into(),
            risk_tier: ActionRiskTier::Destructive,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: vec!["repo.*".into()],
            status: PlanNodeStatus::Pending,
            attempts: 0,
        });
    }

    PlanGraph::new(goal, nodes)
}

fn current_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_helpers_reject_unknown_values_fail_closed() {
        assert_eq!(
            parse_autonomy_level("l2").expect("parse l2"),
            AutonomyLevel::L2BoundedReversible
        );
        assert!(parse_autonomy_level("l99").is_err());
        assert_eq!(
            parse_risk_tier("destructive").expect("parse destructive"),
            ActionRiskTier::Destructive
        );
        assert!(parse_risk_tier("root").is_err());
    }

    #[cfg(feature = "http-llm")]
    mod http_goal_tests {
        use super::*;
        use crate::planner::PlanPatch;
        use std::collections::BTreeMap;
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::process::Command;
        use std::thread;
        use std::time::Duration;

        fn make_temp_dir(prefix: &str) -> PathBuf {
            let dir = std::env::temp_dir().join(format!(
                "{prefix}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            fs::create_dir_all(&dir).expect("create temp dir");
            dir
        }

        fn git_ok(dir: &Path, args: &[&str]) {
            let status = Command::new("git")
                .args(args)
                .current_dir(dir)
                .status()
                .expect("spawn git");
            assert!(status.success(), "git {args:?} failed in {}", dir.display());
        }

        fn init_buggy_repo(repo: &Path) {
            fs::create_dir_all(repo).expect("create repo");
            fs::write(repo.join(".gitignore"), "__pycache__/\n*.pyc\n").expect("gitignore");
            fs::write(repo.join("calc.py"), "def add_one(x):\n    return x + 2\n")
                .expect("calc.py");
            fs::write(
                repo.join("test_calc.py"),
                "import unittest\nfrom calc import add_one\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add_one(3), 4)\n\nif __name__ == '__main__':\n    unittest.main()\n",
            )
            .expect("test_calc.py");
            git_ok(repo, &["init", "-q"]);
            git_ok(repo, &["config", "user.email", "bench@example.com"]);
            git_ok(repo, &["config", "user.name", "Omega Bench"]);
            git_ok(repo, &["add", "."]);
            git_ok(repo, &["commit", "-q", "-m", "initial buggy repo"]);
        }

        fn spawn_sequence_server(
            bodies: Vec<String>,
        ) -> (String, Arc<Mutex<Vec<String>>>, thread::JoinHandle<()>) {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
            let addr = listener.local_addr().expect("local addr");
            let recorded = Arc::new(Mutex::new(Vec::new()));
            let rec_clone = Arc::clone(&recorded);
            let handle = thread::spawn(move || {
                for body in bodies {
                    let (mut stream, _) = listener.accept().expect("accept");
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 4096];
                    let mut expected_total: Option<usize> = None;
                    loop {
                        let n = stream.read(&mut buf).unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        raw.extend_from_slice(&buf[..n]);
                        if expected_total.is_none() {
                            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                                let header = String::from_utf8_lossy(&raw[..pos]);
                                let cl = header
                                    .lines()
                                    .find_map(|line| {
                                        let (k, v) = line.split_once(':')?;
                                        if k.eq_ignore_ascii_case("content-length") {
                                            v.trim().parse::<usize>().ok()
                                        } else {
                                            None
                                        }
                                    })
                                    .unwrap_or(0);
                                expected_total = Some(pos + 4 + cl);
                            }
                        }
                        if let Some(total) = expected_total {
                            if raw.len() >= total {
                                break;
                            }
                        }
                    }
                    rec_clone
                        .lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&raw).into_owned());
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
            });
            (format!("http://{addr}/v1"), recorded, handle)
        }

        fn wrap_completion(content: String, total_tokens: u64) -> String {
            serde_json::json!({
                "choices": [{"message": {"role": "assistant", "content": content}}],
                "usage": {
                    "prompt_tokens": total_tokens / 2,
                    "completion_tokens": total_tokens - total_tokens / 2,
                    "total_tokens": total_tokens
                }
            })
            .to_string()
        }

        #[test]
        fn goal_mode_auto_scans_plans_rolls_back_replans_and_resumes_hitl() {
            let tmp = make_temp_dir("omega-goal-e2e");
            let repo = tmp.join("repo");
            let bare_remote = tmp.join("remote.git");
            init_buggy_repo(&repo);
            fs::create_dir_all(&bare_remote).expect("create bare remote");
            git_ok(&bare_remote, &["init", "--bare", "-q"]);
            git_ok(
                &repo,
                &[
                    "remote",
                    "add",
                    "origin",
                    bare_remote.to_str().expect("utf8 remote"),
                ],
            );

            // Turn 1 (goal planner): intentionally proposes wrong `+ 3` patch to exercise rollback+replan.
            let initial_plan_json = serde_json::json!({
                "summary": "Initial candidate patch",
                "patches": [{
                    "relative_path": "calc.py",
                    "search": "return x + 2",
                    "replace": "return x + 3"
                }]
            })
            .to_string();

            // Turn 2 (local replanner): fixes calc.py to `+ 1` and rewires git_push -> verify_tests_v2.
            let mut rewire = BTreeMap::new();
            rewire.insert("git_push".into(), vec!["verify_tests_v2".into()]);
            let replan_patch = PlanPatch {
                patch_id: "goal-replan-1".into(),
                reason: "Fix add_one to return x + 1".into(),
                replaced_node_ids: vec!["verify_tests".into()],
                rewire_dependencies: rewire,
                added_nodes: vec![
                    PlanNode {
                        node_id: "patch_v2".into(),
                        depends_on: vec!["inspect".into()],
                        intent: RepoFixAction::ApplySearchReplace {
                            relative_path: "calc.py".into(),
                            search: "return x + 2".into(),
                            replace: "return x + 1".into(),
                        }
                        .to_intent_json()
                        .expect("intent"),
                        expected_postcondition: "patched add_one".into(),
                        risk_tier: ActionRiskTier::ReversibleWrite,
                        rollback_checkpoint_id: None,
                        expected_state_predicate: None,
                        allowed_mutated_keys: vec![
                            "file.sha256:calc.py".into(),
                            "repo.dirty_files".into(),
                        ],
                        status: PlanNodeStatus::Pending,
                        attempts: 0,
                    },
                    PlanNode {
                        node_id: "verify_tests_v2".into(),
                        depends_on: vec!["patch_v2".into()],
                        intent: RepoFixAction::RunTests {
                            test_command: vec![
                                "python3".into(),
                                "-B".into(),
                                "-m".into(),
                                "unittest".into(),
                                "test_calc.py".into(),
                            ],
                        }
                        .to_intent_json()
                        .expect("intent"),
                        expected_postcondition: "tests pass".into(),
                        risk_tier: ActionRiskTier::ClickSafe,
                        rollback_checkpoint_id: None,
                        expected_state_predicate: None,
                        allowed_mutated_keys: vec!["tests.*".into()],
                        status: PlanNodeStatus::Pending,
                        attempts: 0,
                    },
                ],
            };

            let (base_url, recorded, server) = spawn_sequence_server(vec![
                wrap_completion(initial_plan_json, 200),
                wrap_completion(serde_json::to_string(&replan_patch).unwrap(), 300),
                wrap_completion(
                    r#"{"approved": true, "reason": "bounded fix verified"}"#.into(),
                    100,
                ),
            ]);

            let state_path = tmp.join("plan_state.json");
            let memory_path = tmp.join("memory.json");
            let opts = GoalFixOptions {
                objective: "Fix add_one off-by-one bug in calc.py".into(),
                test_command: vec![
                    "python3".into(),
                    "-B".into(),
                    "-m".into(),
                    "unittest".into(),
                    "test_calc.py".into(),
                ],
                target_files: Vec::new(), // auto-scan!
                max_replans: 2,
                include_destructive_push: true,
                base: RepoFixOptions {
                    level: AutonomyLevel::L2BoundedReversible,
                    memory_path: Some(memory_path.clone()),
                    llm: Some(RepoFixLlmOptions::new(base_url, "mock-coder")),
                    skip_verifier: false,
                },
            };

            let report = run_repo_fix_goal(&repo, &state_path, &opts).expect("goal run");
            server.join().expect("join server");

            assert!(matches!(
                report.outcome,
                PlanRunOutcome::PausedForHitl { ref node_id, .. } if node_id == "git_push"
            ));
            assert_eq!(report.rollbacks_performed, 1);
            assert_eq!(report.replans_applied, 1);
            // Ledger includes initial goal planner (200) + replanner (300) + verifier (100) = 600.
            assert_eq!(report.reasoning_ledger.total_tokens, 600);
            assert!(fs::read_to_string(repo.join("calc.py"))
                .unwrap()
                .contains("return x + 1"));
            assert!(!HybridMemoryStore::load_from(&memory_path)
                .unwrap()
                .negative_constraints
                .is_empty());
            // Confirm auto-scan included calc.py in the very first LLM prompt.
            assert!(recorded.lock().unwrap()[0].contains("--- FILE: calc.py ---"));

            // Commit locally, then approve `git_push` via `resume_repo_fix_hitl` and verify it pushes!
            git_ok(&repo, &["add", "calc.py"]);
            git_ok(&repo, &["commit", "-q", "-m", "fix calc"]);
            let resumed =
                resume_repo_fix_hitl(&repo, &state_path, "git_push", &RepoFixOptions::default())
                    .expect("resume approved git_push");
            assert_eq!(resumed.outcome, PlanRunOutcome::Completed);

            let _ = fs::remove_dir_all(&tmp);
        }

        #[test]
        fn goal_mode_rejects_path_escape_patches_fail_closed() {
            let tmp = make_temp_dir("omega-goal-escape");
            let repo = tmp.join("repo");
            init_buggy_repo(&repo);

            let malicious_plan = serde_json::json!({
                "summary": "escape attempt",
                "patches": [{
                    "relative_path": "../outside.py",
                    "search": "x",
                    "replace": "y"
                }]
            })
            .to_string();

            let (base_url, _rec, server) =
                spawn_sequence_server(vec![wrap_completion(malicious_plan, 120)]);

            let err = run_repo_fix_goal(
                &repo,
                &tmp.join("state.json"),
                &GoalFixOptions {
                    objective: "Fix bug".into(),
                    test_command: vec![
                        "python3".into(),
                        "-B".into(),
                        "-m".into(),
                        "unittest".into(),
                        "test_calc.py".into(),
                    ],
                    target_files: vec!["calc.py".into()],
                    max_replans: 1,
                    include_destructive_push: false,
                    base: RepoFixOptions {
                        level: AutonomyLevel::L2BoundedReversible,
                        memory_path: None,
                        llm: Some(RepoFixLlmOptions::new(base_url, "mock-evil")),
                        skip_verifier: true,
                    },
                },
            )
            .expect_err("path traversal must fail closed");
            server.join().expect("join server");
            assert!(err.to_string().contains("path traversal"));

            let _ = fs::remove_dir_all(&tmp);
        }
    }
}
