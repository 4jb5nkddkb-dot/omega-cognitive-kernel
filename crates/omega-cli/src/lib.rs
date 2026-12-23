//! CLI library helpers for the `v6.0` `omega-agent` binary.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use anyhow::{bail, Context, Result};
use omega_agent::{
    ActionRiskTier, AutonomyContext, AutonomyDecision, AutonomyPolicy, CompositePerception,
    GitRepoHandler, HybridMemoryStore, PlanExecutor, PlanFileStore, PlanGraph, PlanRunReport,
    ReasoningRouter, RepoPerceptionAdapter, WorldState, DEFAULT_MIN_SENSOR_CONFIDENCE,
};
use omega_core::{AutonomyLevel, V6ContractManifest};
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

/// Returns the current [`V6ContractManifest`] as pretty JSON.
pub fn render_v6_contract_json() -> Result<String> {
    serde_json::to_string_pretty(&V6ContractManifest::current())
        .context("failed to serialize V6ContractManifest")
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
