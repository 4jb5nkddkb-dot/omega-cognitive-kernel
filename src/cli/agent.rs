//! Converged `omega-kernel agent <subcommand>` entry point delegating directly to
//! `omega-cognitive-agent` (`v6.0` Bounded Autonomous Agent runtime).
//!
//! Keeps the standalone lightweight `omega-agent` binary intact while giving
//! operators a single unified `omega-kernel` CLI surface across Tracks A, B, and C.

use anyhow::{bail, Context, Result};
use omega_agent::{
    ActionRiskTier, AutonomyContext, AutonomyDecision, AutonomyPolicy, CollabHub, CollabServer,
    CollabServerConfig, CompositePerception, GitRepoHandler, HybridMemoryStore, PlanExecutor,
    PlanFileStore, PlanGraph, PlanNodeStatus, PlanStore, ReasoningRouter, RepoFixAction,
    RepoPerceptionAdapter, WorldState, DEFAULT_MIN_SENSOR_CONFIDENCE,
};
use omega_core::{AutonomyLevel, V6ContractManifest};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::cli::args::AgentAction;

pub(crate) fn handle(action: &AgentAction) -> Result<()> {
    match action {
        AgentAction::Contract => {
            println!(
                "{}",
                serde_json::to_string_pretty(&V6ContractManifest::current())
                    .context("failed to serialize V6ContractManifest")?
            );
        }
        AgentAction::AutonomyCheck {
            level,
            tier,
            scope,
            checkpoint,
            sandbox,
            kill_switch,
        } => {
            let level = parse_autonomy_level(level)?;
            let tier = parse_risk_tier(tier)?;
            let decision =
                evaluate_autonomy(level, tier, scope, *checkpoint, *sandbox, *kill_switch);
            println!("{}", serde_json::to_string_pretty(&decision)?);
        }
        AgentAction::PlanValidate { file } => {
            let (order, ready) = validate_plan_file(file)?;
            let summary = serde_json::json!({
                "valid": true,
                "topological_order": order,
                "ready_nodes": ready,
            });
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
        AgentAction::FixRepo {
            repo,
            plan,
            state,
            level,
            memory,
            llm_base_url,
            llm_model,
            verifier_model,
            llm_api_key_env,
            llm_timeout_secs,
            llm_input_cost_micros_per_1k,
            llm_output_cost_micros_per_1k,
            allow_insecure_http,
            skip_verifier,
        } => {
            let level = parse_autonomy_level(level)?;
            let raw = std::fs::read_to_string(plan)
                .with_context(|| format!("failed to read plan file '{}'", plan.display()))?;
            let graph: PlanGraph = serde_json::from_str(&raw)
                .with_context(|| format!("failed to parse PlanGraph JSON '{}'", plan.display()))?;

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

            let store = Arc::new(PlanFileStore::new(state));
            let handler = Arc::new(GitRepoHandler::new(repo).map_err(|e| anyhow::anyhow!("{e}"))?);
            let perception = Arc::new(
                CompositePerception::new().add_adapter(Arc::new(
                    RepoPerceptionAdapter::new(repo, watched_files)
                        .map_err(|e| anyhow::anyhow!("{e}"))?,
                )),
            );

            let router = build_reasoning_router(
                llm_base_url.as_deref(),
                llm_model.as_deref(),
                verifier_model.as_deref(),
                llm_api_key_env,
                *llm_timeout_secs,
                *llm_input_cost_micros_per_1k,
                *llm_output_cost_micros_per_1k,
                *allow_insecure_http,
            )?;

            let policy = AutonomyPolicy::with_level(level);
            let mut executor = PlanExecutor::new(store, handler, Arc::new(router), policy)
                .with_perception(perception)
                .with_require_verifier_for_replan(!*skip_verifier);

            let memory_arc = if let Some(memory_path) = memory {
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

            let report = executor.run(graph).map_err(|e| anyhow::anyhow!("{e}"));
            if let Some((memory_path, arc)) = memory_arc {
                let guard = match arc.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                guard
                    .save_to(&memory_path)
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
            }
            println!("{}", serde_json::to_string_pretty(&report?)?);
        }
        AgentAction::WorldInspect { repo, watch } => {
            let adapter = RepoPerceptionAdapter::new(repo, watch.clone())
                .map_err(|e| anyhow::anyhow!("{e}"))?;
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
            println!("{}", serde_json::to_string_pretty(&payload)?);
        }
        AgentAction::MemoryConsolidate { file } => {
            let mut store =
                HybridMemoryStore::load_from(file).map_err(|e| anyhow::anyhow!("{e}"))?;
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let summary = store.consolidate(now);
            store.save_to(file).map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
        AgentAction::Top { state, repo } => {
            print!("{}", render_top_view(state, repo.as_deref())?);
        }
        AgentAction::CollabServe {
            bind,
            token_env,
            state,
            level,
            max_uptime_secs,
        } => {
            let level = parse_autonomy_level(level)?;
            let token = std::env::var(token_env).with_context(|| {
                format!(
                    "missing required Bearer token environment variable '{token_env}' (fail-closed)"
                )
            })?;
            let cfg = CollabServerConfig::new(bind, token).map_err(|e| anyhow::anyhow!("{e}"))?;
            let store = Arc::new(PlanFileStore::new(state));
            let hub = Arc::new(
                CollabHub::try_new(AutonomyPolicy::with_level(level), Some(store))
                    .map_err(|e| anyhow::anyhow!("{e}"))?,
            );
            let mut handle = CollabServer::start(cfg, hub).map_err(|e| anyhow::anyhow!("{e}"))?;
            let banner = serde_json::json!({
                "status": "listening",
                "bind_addr": handle.local_addr().to_string(),
                "autonomy_level": level.as_str(),
                "state_path": state,
                "routes": [
                    "GET /healthz",
                    "GET /api/v6/status",
                    "GET /api/v6/events?since=<seq>",
                    "POST /api/v6/plan",
                    "POST /api/v6/guidance",
                    "POST /api/v6/approve",
                    "POST /api/v6/kill-switch"
                ]
            });
            println!("{}", serde_json::to_string_pretty(&banner)?);
            if let Some(secs) = max_uptime_secs {
                std::thread::sleep(Duration::from_secs(*secs));
                handle.shutdown();
            } else {
                loop {
                    std::thread::sleep(Duration::from_secs(3600));
                }
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_reasoning_router(
    llm_base_url: Option<&str>,
    llm_model: Option<&str>,
    verifier_model: Option<&str>,
    llm_api_key_env: &str,
    llm_timeout_secs: u64,
    llm_input_cost_micros_per_1k: u64,
    llm_output_cost_micros_per_1k: u64,
    allow_insecure_http: bool,
) -> Result<ReasoningRouter> {
    #[cfg_attr(not(feature = "ureq"), allow(unused_mut))]
    let mut router = ReasoningRouter::new();
    match (llm_base_url, llm_model) {
        (Some(base_url), Some(model)) => {
            #[cfg(feature = "ureq")]
            {
                use omega_agent::{OpenAiCompatibleBackend, OpenAiCompatibleConfig, ReasoningRole};
                let api_key = std::env::var(llm_api_key_env)
                    .ok()
                    .filter(|v| !v.trim().is_empty());
                let planner_cfg = OpenAiCompatibleConfig::new(base_url, model)
                    .with_api_key(api_key.clone())
                    .with_timeout_secs(llm_timeout_secs)
                    .with_pricing_micros_per_1k(
                        llm_input_cost_micros_per_1k,
                        llm_output_cost_micros_per_1k,
                    )
                    .with_allow_insecure_http(allow_insecure_http)
                    .with_backend_name(format!("planner:{model}"));
                let planner_backend = Arc::new(
                    OpenAiCompatibleBackend::new(planner_cfg)
                        .map_err(|e| anyhow::anyhow!("{e}"))?,
                );
                router.register_backend(ReasoningRole::Planner, Arc::clone(&planner_backend) as _);
                router.register_backend(ReasoningRole::Fast, planner_backend);

                let verifier_name = verifier_model
                    .filter(|m| !m.trim().is_empty())
                    .unwrap_or(model);
                let verifier_cfg = OpenAiCompatibleConfig::new(base_url, verifier_name)
                    .with_api_key(api_key)
                    .with_timeout_secs(llm_timeout_secs)
                    .with_pricing_micros_per_1k(
                        llm_input_cost_micros_per_1k,
                        llm_output_cost_micros_per_1k,
                    )
                    .with_allow_insecure_http(allow_insecure_http)
                    .with_backend_name(format!("verifier:{verifier_name}"));
                let verifier_backend = Arc::new(
                    OpenAiCompatibleBackend::new(verifier_cfg)
                        .map_err(|e| anyhow::anyhow!("{e}"))?,
                );
                router.register_backend(ReasoningRole::Verifier, verifier_backend);
            }
            #[cfg(not(feature = "ureq"))]
            {
                let _ = (
                    base_url,
                    model,
                    verifier_model,
                    llm_api_key_env,
                    llm_timeout_secs,
                    llm_input_cost_micros_per_1k,
                    llm_output_cost_micros_per_1k,
                    allow_insecure_http,
                );
                bail!(
                    "--llm-base-url requires building omega-kernel with the `ureq` feature enabled"
                );
            }
        }
        (Some(_), None) => bail!("--llm-model is required when --llm-base-url is provided"),
        (None, Some(_)) => bail!("--llm-base-url is required when --llm-model is provided"),
        (None, None) => {}
    }
    Ok(router)
}

fn parse_autonomy_level(raw: &str) -> Result<AutonomyLevel> {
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

fn parse_risk_tier(raw: &str) -> Result<ActionRiskTier> {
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

fn evaluate_autonomy(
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

fn validate_plan_file(path: &Path) -> Result<(Vec<String>, Vec<String>)> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read plan file '{}'", path.display()))?;
    let mut graph: PlanGraph = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse PlanGraph JSON '{}'", path.display()))?;
    let order = graph.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
    graph.refresh_readiness();
    let ready = graph.ready_node_ids();
    Ok((order, ready))
}

fn render_top_view(state_path: &Path, repo_root: Option<&Path>) -> Result<String> {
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
        graph.goal.autonomy_level.as_str(),
        graph.replans_used,
        graph.goal.max_replans,
        graph.goal.max_steps
    );
    if let Some(fp) = world_fp.as_deref() {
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
        let _ = writeln!(
            out,
            "  {badge:<11} {node_id} [{risk}] deps=[{deps}] attempts={} :: {}",
            node.attempts, node.intent
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converged_agent_autonomy_matches_v6_default_l2_invariants() {
        let level = parse_autonomy_level("l2_bounded_reversible").expect("parse l2");
        let write_tier = parse_risk_tier("reversible_write").expect("parse reversible_write");
        let destructive = parse_risk_tier("destructive").expect("parse destructive");
        assert_eq!(
            evaluate_autonomy(level, write_tier, "repo/src/lib.rs", true, false, false),
            AutonomyDecision::Allow
        );
        assert!(matches!(
            evaluate_autonomy(level, destructive, "repo/main", true, true, false),
            AutonomyDecision::RequireHitl { .. }
        ));
    }
}
