//! CLI library helpers for the `v6.0` `omega-agent` binary.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use anyhow::{bail, Context, Result};
use omega_agent::{
    ActionRiskTier, AutonomyContext, AutonomyDecision, AutonomyPolicy, CollabHub, CollabServer,
    CollabServerConfig, CollabServerHandle, CompositePerception, GitRepoHandler, HybridMemoryStore,
    PlanExecutor, PlanFileStore, PlanGraph, PlanNodeStatus, PlanRunReport, PlanStore,
    ReasoningRouter, RepoPerceptionAdapter, WorldState, DEFAULT_MIN_SENSOR_CONFIDENCE,
};
use omega_core::{AutonomyLevel, V6ContractManifest};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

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
    let raw = std::fs::read_to_string(plan_path)
        .with_context(|| format!("failed to read plan file '{}'", plan_path.display()))?;
    let graph: PlanGraph = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse PlanGraph JSON '{}'", plan_path.display()))?;
    let store = Arc::new(PlanFileStore::new(state_path));
    let handler = Arc::new(GitRepoHandler::new(repo_root).map_err(|e| anyhow::anyhow!("{e}"))?);
    let perception = Arc::new(CompositePerception::new().add_adapter(Arc::new(
        RepoPerceptionAdapter::new(repo_root, Vec::new()).map_err(|e| anyhow::anyhow!("{e}"))?,
    )));
    let router = Arc::new(ReasoningRouter::new());
    let policy = AutonomyPolicy::with_level(level);
    let mut executor =
        PlanExecutor::new(store, handler, router, policy).with_perception(perception);
    executor.run(graph).map_err(|e| anyhow::anyhow!("{e}"))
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
}
