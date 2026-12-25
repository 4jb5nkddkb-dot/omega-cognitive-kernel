//! CLI library helpers for the `v6.0` `omega-agent` binary.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use anyhow::{bail, Context, Result};
use omega_agent::{
    ActionRiskTier, AutonomyContext, AutonomyDecision, AutonomyPolicy, CollabHub, CollabServer,
    CollabServerConfig, CollabServerHandle, CompositePerception, GitRepoHandler, HybridMemoryStore,
    OpenAiCompatibleBackend, OpenAiCompatibleConfig, PlanExecutor, PlanFileStore, PlanGraph,
    PlanNodeStatus, PlanRunReport, PlanStore, ReasoningRole, ReasoningRouter, RepoFixAction,
    RepoPerceptionAdapter, WorldState, DEFAULT_HTTP_LLM_TIMEOUT_SECS,
    DEFAULT_MIN_SENSOR_CONFIDENCE,
};
use omega_core::{AutonomyLevel, V6ContractManifest};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// OpenAI-compatible / Ollama HTTP LLM routing options for [`run_repo_fix_plan_with_options`].
#[derive(Debug, Clone)]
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

impl RepoFixLlmOptions {
    /// Creates LLM options with safe defaults (`timeout_secs = 60`, `allow_insecure_http = false`).
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            model: model.into(),
            verifier_model: None,
            api_key: None,
            timeout_secs: DEFAULT_HTTP_LLM_TIMEOUT_SECS,
            input_cost_micros_per_1k: 0,
            output_cost_micros_per_1k: 0,
            allow_insecure_http: false,
        }
    }
}

/// Execution options for [`run_repo_fix_plan_with_options`].
#[derive(Debug, Clone)]
pub struct RepoFixOptions {
    /// Autonomy level governing execution (defaults to `L2BoundedReversible`).
    pub level: AutonomyLevel,
    /// Optional path to a persisted [`HybridMemoryStore`] JSON file (loaded before run and saved after).
    pub memory_path: Option<PathBuf>,
    /// Optional HTTP LLM backend configuration for bounded local replanning & independent verification.
    pub llm: Option<RepoFixLlmOptions>,
    /// Disable independent Verifier cross-checking on replan patches (intended for offline harnesses only).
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

/// Parses a `snake_case` [`AutonomyLevel`] string from CLI flags.
pub fn parse_autonomy_level(raw: &str) -> Result<AutonomyLevel> {
    match raw.trim() {
        "l0" | "l0_observe" => Ok(AutonomyLevel::L0Observe),
        "l1" | "l1_suggest" => Ok(AutonomyLevel::L1Suggest),
        "l2" | "l2_bounded_reversible" => Ok(AutonomyLevel::L2BoundedReversible),
        "l3" | "l3_scoped_autonomous" => Ok(AutonomyLevel::L3ScopedAutonomous),
        "l4" | "l4_sandbox_unattended" => Ok(AutonomyLevel::L4SandboxUnattended),
        other => bail!(
            "unsupported autonomy level '{other}' (expected l0_observe|l1_suggest|l2_bounded_reversible|l3_scoped_autonomous|l4_sandbox_unattended)"
        ),
    }
}

/// Parses a `snake_case` [`ActionRiskTier`] string from CLI flags.
pub fn parse_risk_tier(raw: &str) -> Result<ActionRiskTier> {
    match raw.trim() {
        "read" => Ok(ActionRiskTier::Read),
        "click_safe" => Ok(ActionRiskTier::ClickSafe),
        "reversible_write" => Ok(ActionRiskTier::ReversibleWrite),
        "destructive" => Ok(ActionRiskTier::Destructive),
        other => bail!(
            "unsupported risk tier '{other}' (expected read|click_safe|reversible_write|destructive)"
        ),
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
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read plan file '{}'", path.display()))?;
    let mut graph: PlanGraph = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse PlanGraph JSON '{}'", path.display()))?;
    let order = graph.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
    graph.refresh_readiness();
    let ready = graph.ready_node_ids();
    Ok((order, ready))
}

/// Executes a serialized [`PlanGraph`] against a real Git repository on disk using
/// [`PlanExecutor`] + [`GitRepoHandler`] + [`RepoPerceptionAdapter`] and persists
/// state atomically to `state_path`.
pub fn run_repo_fix_plan(
    repo_root: &Path,
    plan_path: &Path,
    state_path: &Path,
    level: AutonomyLevel,
) -> Result<PlanRunReport> {
    run_repo_fix_plan_with_options(
        repo_root,
        plan_path,
        state_path,
        &RepoFixOptions {
            level,
            ..RepoFixOptions::default()
        },
    )
}

/// Executes a serialized [`PlanGraph`] against a real Git repository with optional
/// [`HybridMemoryStore`] persistence and OpenAI-compatible HTTP LLM routing.
pub fn run_repo_fix_plan_with_options(
    repo_root: &Path,
    plan_path: &Path,
    state_path: &Path,
    options: &RepoFixOptions,
) -> Result<PlanRunReport> {
    let raw = std::fs::read_to_string(plan_path)
        .with_context(|| format!("failed to read plan file '{}'", plan_path.display()))?;
    let graph: PlanGraph = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse PlanGraph JSON '{}'", plan_path.display()))?;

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
    let watched_files: Vec<String> = watched_set.into_iter().collect();

    let store = Arc::new(PlanFileStore::new(state_path));
    let handler = Arc::new(GitRepoHandler::new(repo_root).map_err(|e| anyhow::anyhow!("{e}"))?);
    let perception = Arc::new(CompositePerception::new().add_adapter(Arc::new(
        RepoPerceptionAdapter::new(repo_root, watched_files).map_err(|e| anyhow::anyhow!("{e}"))?,
    )));

    let mut router = ReasoningRouter::new();
    if let Some(llm) = &options.llm {
        let planner_cfg = OpenAiCompatibleConfig::new(&llm.base_url, &llm.model)
            .with_api_key(llm.api_key.clone())
            .with_timeout_secs(llm.timeout_secs)
            .with_pricing_micros_per_1k(llm.input_cost_micros_per_1k, llm.output_cost_micros_per_1k)
            .with_allow_insecure_http(llm.allow_insecure_http)
            .with_backend_name(format!("planner:{}", llm.model));
        let planner_backend = Arc::new(
            OpenAiCompatibleBackend::new(planner_cfg).map_err(|e| anyhow::anyhow!("{e}"))?,
        );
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
        let verifier_backend = Arc::new(
            OpenAiCompatibleBackend::new(verifier_cfg).map_err(|e| anyhow::anyhow!("{e}"))?,
        );
        router.register_backend(ReasoningRole::Verifier, verifier_backend);
    }

    let policy = AutonomyPolicy::with_level(options.level);
    let mut executor = PlanExecutor::new(store, handler, Arc::new(router), policy)
        .with_perception(perception)
        .with_require_verifier_for_replan(!options.skip_verifier);

    let memory_arc = if let Some(memory_path) = &options.memory_path {
        let loaded = if memory_path.exists() {
            HybridMemoryStore::load_from(memory_path).map_err(|e| anyhow::anyhow!("{e}"))?
        } else {
            HybridMemoryStore::new()
        };
        let arc = Arc::new(Mutex::new(loaded));
        executor = executor.with_memory_store(Arc::clone(&arc));
        Some((memory_path.clone(), arc))
    } else {
        None
    };

    let run_result = executor.run(graph).map_err(|e| anyhow::anyhow!("{e}"));
    if let Some((memory_path, arc)) = memory_arc {
        let guard = match arc.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard
            .save_to(&memory_path)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    run_result
}

/// Captures a live [`WorldState`] snapshot and SHA-256 fingerprint for a Git repository.
pub fn inspect_repo_world_json(repo_root: &Path, watched_files: Vec<String>) -> Result<String> {
    let adapter =
        RepoPerceptionAdapter::new(repo_root, watched_files).map_err(|e| anyhow::anyhow!("{e}"))?;
    let perception = CompositePerception::new().add_adapter(Arc::new(adapter));
    let mut state = WorldState::new();
    let _ = perception
        .refresh_world(&mut state, DEFAULT_MIN_SENSOR_CONFIDENCE)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let payload = serde_json::json!({
        "revision": state.revision,
        "fingerprint": state.fingerprint(),
        "facts": state.facts,
    });
    serde_json::to_string_pretty(&payload).context("failed to serialize WorldState JSON")
}

/// Runs offline sleep-phase consolidation on a persisted [`HybridMemoryStore`] file
/// and writes the compacted store back atomically.
pub fn consolidate_memory_file(path: &Path) -> Result<String> {
    let mut store = HybridMemoryStore::load_from(path).map_err(|e| anyhow::anyhow!("{e}"))?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let summary = store.consolidate(now);
    store.save_to(path).map_err(|e| anyhow::anyhow!("{e}"))?;
    serde_json::to_string_pretty(&summary).context("failed to serialize ConsolidationSummary")
}

/// Renders a human-readable ASCII DAG overview of a [`PlanGraph`] for `omega-agent top`.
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
            _ => "[UNKNOWN]",
        };
        let risk = match node.risk_tier {
            ActionRiskTier::Read => "read",
            ActionRiskTier::ClickSafe => "click_safe",
            ActionRiskTier::ReversibleWrite => "reversible_write",
            ActionRiskTier::Destructive => "destructive",
            _ => "other",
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

/// Loads persisted plan state from `state_path` and renders the `omega-agent top` ASCII view.
pub fn render_top_view(state_path: &Path, repo_root: Option<&Path>) -> Result<String> {
    let store = PlanFileStore::new(state_path);
    let Some(graph) = store.load().map_err(|e| anyhow::anyhow!("{e}"))? else {
        bail!("no persisted PlanGraph found at '{}'", state_path.display());
    };
    let world_fp = if let Some(root) = repo_root {
        let adapter =
            RepoPerceptionAdapter::new(root, Vec::new()).map_err(|e| anyhow::anyhow!("{e}"))?;
        let perception = CompositePerception::new().add_adapter(Arc::new(adapter));
        let mut ws = WorldState::new();
        let _ = perception
            .refresh_world(&mut ws, DEFAULT_MIN_SENSOR_CONFIDENCE)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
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
    let token = std::env::var(token_env).with_context(|| {
        format!("missing required Bearer token environment variable '{token_env}' (fail-closed)")
    })?;
    let cfg = CollabServerConfig::new(bind_addr, token).map_err(|e| anyhow::anyhow!("{e}"))?;
    let store = Arc::new(PlanFileStore::new(state_path));
    let hub = Arc::new(
        CollabHub::try_new(AutonomyPolicy::with_level(level), Some(store))
            .map_err(|e| anyhow::anyhow!("{e}"))?,
    );
    CollabServer::start(cfg, hub).map_err(|e| anyhow::anyhow!("{e}"))
}

/// Returns the current [`V6ContractManifest`] as pretty JSON.
pub fn render_v6_contract_json() -> Result<String> {
    serde_json::to_string_pretty(&V6ContractManifest::current())
        .context("failed to serialize V6ContractManifest")
}

#[cfg(test)]
mod tests {
    use super::*;
    use omega_agent::{GoalSpec, PlanNode};

    #[test]
    fn cli_autonomy_evaluation_matches_default_l2_invariants() {
        assert_eq!(
            evaluate_autonomy(
                AutonomyLevel::default(),
                ActionRiskTier::ReversibleWrite,
                "repo/src/lib.rs",
                true,
                false,
                false,
            ),
            AutonomyDecision::Allow
        );
        assert!(matches!(
            evaluate_autonomy(
                AutonomyLevel::default(),
                ActionRiskTier::Destructive,
                "repo/main",
                true,
                true,
                false,
            ),
            AutonomyDecision::RequireHitl { .. }
        ));
    }

    #[test]
    fn contract_json_reports_v6_and_default_l2() {
        let json = render_v6_contract_json().expect("render contract json");
        let value: serde_json::Value = serde_json::from_str(&json).expect("parse json");
        assert_eq!(value["series"], "v6");
        assert_eq!(value["default_autonomy_level"], "l2_bounded_reversible");
    }

    #[test]
    fn render_plan_dag_ascii_displays_goal_autonomy_world_fp_and_nodes() {
        let goal = GoalSpec {
            goal_id: "goal-top-1".into(),
            objective: "Fix off-by-one bug".into(),
            success_criteria: vec!["tests pass".into()],
            max_steps: 10,
            max_replans: 2,
            autonomy_level: AutonomyLevel::L2BoundedReversible,
        };
        let nodes = vec![
            PlanNode {
                node_id: "read_bug".into(),
                depends_on: vec![],
                intent: "Inspect failing test".into(),
                expected_postcondition: "bug located".into(),
                risk_tier: ActionRiskTier::Read,
                rollback_checkpoint_id: None,
                expected_state_predicate: None,
                allowed_mutated_keys: vec![],
                status: PlanNodeStatus::Verified,
                attempts: 1,
            },
            PlanNode {
                node_id: "patch_file".into(),
                depends_on: vec!["read_bug".into()],
                intent: "Apply reversible patch".into(),
                expected_postcondition: "tests pass".into(),
                risk_tier: ActionRiskTier::ReversibleWrite,
                rollback_checkpoint_id: None,
                expected_state_predicate: None,
                allowed_mutated_keys: vec![],
                status: PlanNodeStatus::WaitingApproval,
                attempts: 0,
            },
        ];
        let graph = PlanGraph::new(goal, nodes).expect("valid plan graph");
        let rendered = render_plan_dag_ascii(
            &graph,
            AutonomyLevel::L2BoundedReversible,
            Some("0123456789abcdef99999999"),
        );
        assert!(rendered.contains("goal-top-1"));
        assert!(rendered.contains("l2_bounded_reversible"));
        assert!(rendered.contains("0123456789abcdef"));
        assert!(rendered.contains("[OK]"));
        assert!(rendered.contains("[WAIT-HITL]"));
        assert!(rendered.contains("deps=[read_bug]"));
    }

    #[test]
    fn repo_fix_with_http_llm_replan_and_memory_persistence() {
        use omega_agent::{build_repo_bugfix_plan, PlanPatch, PlanRunOutcome};
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::process::Command;
        use std::thread;
        use std::time::Duration;

        let tmp = std::env::temp_dir().join(format!(
            "omega-cli-llm-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let repo = tmp.join("repo");
        std::fs::create_dir_all(&repo).expect("create repo dir");

        std::fs::write(repo.join("calc.py"), "def add_one(x):\n    return x + 2\n")
            .expect("write buggy calc.py");
        std::fs::write(
            repo.join("test_calc.py"),
            "import unittest\nfrom calc import add_one\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add_one(3), 4)\n\nif __name__ == '__main__':\n    unittest.main()\n",
        )
        .expect("write test_calc.py");

        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "bench@example.com"],
            vec!["config", "user.name", "Omega Bench"],
            vec!["add", "."],
            vec!["commit", "-q", "-m", "initial buggy repo"],
        ] {
            let status = Command::new("git")
                .args(&args)
                .current_dir(&repo)
                .status()
                .expect("run git");
            assert!(status.success(), "git {args:?} failed");
        }

        // Start with an intentionally wrong patch so verify_tests fails, triggers rollback,
        // writes a NegativeConstraint to memory, and calls our real HTTP loopback LLM.
        let plan = build_repo_bugfix_plan(
            "goal-cli-http-1",
            "Fix add_one off-by-one bug",
            "calc.py",
            "return x + 2",
            "return x + 3",
            vec![
                "python3".into(),
                "-B".into(),
                "-m".into(),
                "unittest".into(),
                "test_calc.py".into(),
            ],
            2,
        )
        .expect("build plan");
        let plan_path = tmp.join("plan.json");
        std::fs::write(
            &plan_path,
            serde_json::to_string_pretty(&plan).expect("serialize plan"),
        )
        .expect("write plan");

        let mut rewire = std::collections::BTreeMap::new();
        rewire.insert("git_push".into(), vec!["verify_tests_v2".into()]);
        let fix_patch = PlanPatch {
            patch_id: "replan-http-1".into(),
            reason: "Replace broken +3 patch with +1 fix".into(),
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
                    expected_postcondition: "patched add_one to return x + 1".into(),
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
        let replan_body = serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": serde_json::to_string(&fix_patch).expect("serialize patch")
                }
            }],
            "usage": {"prompt_tokens": 240, "completion_tokens": 90, "total_tokens": 330}
        })
        .to_string();
        let verifier_body = serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": r#"{"approved": true, "reason": "bounded fix within calc.py"}"#
                }
            }],
            "usage": {"prompt_tokens": 120, "completion_tokens": 30, "total_tokens": 150}
        })
        .to_string();

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let server = thread::spawn(move || {
            for body in [replan_body, verifier_body] {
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
                            let header_str = String::from_utf8_lossy(&raw[..pos]);
                            let cl = header_str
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
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let state_path = tmp.join("state.json");
        let memory_path = tmp.join("memory.json");
        let report = run_repo_fix_plan_with_options(
            &repo,
            &plan_path,
            &state_path,
            &RepoFixOptions {
                level: AutonomyLevel::L2BoundedReversible,
                memory_path: Some(memory_path.clone()),
                llm: Some(RepoFixLlmOptions::new(
                    format!("http://{addr}/v1"),
                    "mock-coder",
                )),
                skip_verifier: false,
            },
        )
        .expect("run repo fix");

        server.join().expect("server thread");

        // Must pause fail-closed at destructive git_push after fixing calc.py & passing tests.
        assert!(matches!(
            report.outcome,
            PlanRunOutcome::PausedForHitl { ref node_id, .. } if node_id == "git_push"
        ));
        assert_eq!(report.rollbacks_performed, 1);
        assert_eq!(report.replans_applied, 1);
        assert_eq!(report.reasoning_ledger.total_tokens, 480);

        let fixed_src = std::fs::read_to_string(repo.join("calc.py")).expect("read fixed calc.py");
        assert!(fixed_src.contains("return x + 1"));

        let saved_mem = HybridMemoryStore::load_from(&memory_path).expect("load persisted memory");
        assert!(
            !saved_mem.negative_constraints.is_empty(),
            "failure must persist a NegativeConstraint into HybridMemoryStore"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
