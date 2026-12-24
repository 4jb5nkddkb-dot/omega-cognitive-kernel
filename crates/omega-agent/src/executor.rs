//! Autonomous [`PlanExecutor`] driving [`PlanGraph`] nodes through
//! [`AutonomyPolicy`] (default `L2BoundedReversible`), `EntropyWatchdog`,
//! rollback checkpoints, durable [`PlanStore`], and bounded [`ReasoningRouter`]
//! local replanning (`v6.0`).

use crate::autonomy::{ActionRiskTier, AutonomyContext, AutonomyDecision, AutonomyPolicy};
use crate::memory::{HybridMemoryStore, NegativeConstraint};
use crate::perception::CompositePerception;
use crate::plan_store::PlanStore;
use crate::planner::{PlanGraph, PlanNode, PlanNodeStatus, PlanPatch};
use crate::reasoning::{
    ReasoningLedger, ReasoningRequest, ReasoningRole, ReasoningRouter, SchemaFieldType,
    StructuredSchema,
};
use crate::world::{
    classify_world_drift, DriftCause, WorldDriftReport, WorldState, DEFAULT_MIN_SENSOR_CONFIDENCE,
};
use omega_core::safety::crypto::{hex_encode, sha256};
use omega_core::{AutonomyLevel, EntropyWatchdog, OmegaError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// Outcome of executing one [`PlanNode`] via a [`NodeActionHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeExecutionResult {
    /// Whether the underlying action ran without a hard execution error.
    pub succeeded: bool,
    /// Whether the node's `expected_postcondition` passed external verification.
    pub postcondition_passed: bool,
    /// Concise structured output or command summary.
    pub summary: String,
    /// Optional diagnostic error message when `succeeded == false` or `!postcondition_passed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Execution cost in micro-USD attributed to this node.
    #[serde(default)]
    pub cost_micros: u64,
}

impl NodeExecutionResult {
    /// Helper for a succeeded node whose postcondition passed.
    pub fn verified(summary: impl Into<String>) -> Self {
        Self {
            succeeded: true,
            postcondition_passed: true,
            summary: summary.into(),
            error: None,
            cost_micros: 0,
        }
    }

    /// Helper for a failed execution or failed postcondition check.
    pub fn failed(summary: impl Into<String>, error: impl Into<String>) -> Self {
        Self {
            succeeded: false,
            postcondition_passed: false,
            summary: summary.into(),
            error: Some(error.into()),
            cost_micros: 0,
        }
    }
}

/// Domain adapter executing individual [`PlanNode`] steps and managing rollback checkpoints.
pub trait NodeActionHandler: Send + Sync {
    /// Returns the effective [`ActionRiskTier`] for `node`, failing closed if the node's
    /// declared `risk_tier` understates the underlying action's actual risk.
    fn effective_risk_tier(&self, node: &PlanNode) -> Result<ActionRiskTier> {
        Ok(node.risk_tier)
    }

    /// Scope string evaluated by [`AutonomyPolicy`] for `node` (e.g., `"repo/src/lib.rs"`).
    fn scope_for_node(&self, node: &PlanNode) -> String;

    /// Captures a rollback checkpoint prior to executing a [`ActionRiskTier::ReversibleWrite`] node.
    fn capture_checkpoint(&self, node: &PlanNode) -> Result<Uuid>;

    /// Executes `node` and validates its postcondition against external state.
    fn execute_node(&self, node: &PlanNode) -> Result<NodeExecutionResult>;

    /// Rolls back workspace/external state to a previously captured checkpoint.
    fn rollback_checkpoint(&self, checkpoint_id: Uuid) -> Result<()>;

    /// Returns `true` when execution occurs inside a hard-isolated zero-credential sandbox.
    fn in_hard_sandbox(&self) -> bool {
        false
    }
}

/// Structured audit record emitted for every step, rollback, replan, or HITL pause.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanExecutionTraceEntry {
    /// Node identifier associated with this event.
    pub node_id: String,
    /// Event kind (`verified`, `failed`, `rolled_back`, `replanned`, `world_drift`, `sensor_degraded`, `paused_hitl`, `halted`).
    pub event: String,
    /// Human-readable diagnostic detail.
    pub detail: String,
}

/// Terminal or paused outcome of [`PlanExecutor::run`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum PlanRunOutcome {
    /// All non-replanned nodes in the [`PlanGraph`] reached [`PlanNodeStatus::Verified`].
    Completed,
    /// Execution paused fail-closed waiting for a single-use HITL approval token.
    PausedForHitl {
        /// Node awaiting human approval.
        node_id: String,
        /// Policy reason explaining why HITL is required.
        reason: String,
    },
    /// Execution halted by policy (`KillSwitch`, `L0Observe`, or sandbox boundary violation).
    Halted {
        /// Node that triggered the halt.
        node_id: String,
        /// Policy denial reason.
        reason: String,
    },
    /// Execution stopped because a node failed and could not be replanned within bounds.
    Failed {
        /// Failing node identifier.
        node_id: String,
        /// Failure diagnostic.
        reason: String,
    },
}

/// Complete report returned by [`PlanExecutor::run`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanRunReport {
    /// Terminal or paused run outcome.
    pub outcome: PlanRunOutcome,
    /// Final persisted [`PlanGraph`] state.
    pub graph: PlanGraph,
    /// Number of node executions attempted in this run.
    pub steps_executed: u64,
    /// Number of rollback checkpoints restored during self-correction.
    pub rollbacks_performed: u32,
    /// Number of bounded local [`PlanPatch`] replans applied.
    pub replans_applied: u32,
    /// Effective [`AutonomyLevel`] at the end of the run.
    pub final_autonomy_level: AutonomyLevel,
    /// Reasoning router cost & failover telemetry.
    pub reasoning_ledger: ReasoningLedger,
    /// Latest [`WorldState`] revision observed during this run (`0` if no perception attached).
    #[serde(default)]
    pub world_state_revision: u64,
    /// Latest SHA-256 fingerprint of [`WorldState`].
    #[serde(default)]
    pub world_state_fingerprint: String,
    /// Number of world-state drift / tampering / sensor-degradation events detected.
    #[serde(default)]
    pub world_drift_events: u32,
    /// Ordered trace of execution events.
    pub trace: Vec<PlanExecutionTraceEntry>,
}

/// End-to-end bounded autonomous execution loop over a durable [`PlanGraph`].
pub struct PlanExecutor<S, H> {
    store: Arc<S>,
    handler: Arc<H>,
    router: Arc<ReasoningRouter>,
    policy: AutonomyPolicy,
    signing_secret: Option<Vec<u8>>,
    watchdog: EntropyWatchdog,
    recent_action_window: VecDeque<String>,
    require_verifier_for_replan: bool,
    perception: Option<Arc<CompositePerception>>,
    world_state: WorldState,
    min_sensor_confidence: f64,
    memory_store: Option<Arc<Mutex<HybridMemoryStore>>>,
}

impl<S, H> PlanExecutor<S, H>
where
    S: PlanStore,
    H: NodeActionHandler,
{
    /// Creates a [`PlanExecutor`] with the supplied store, domain handler, router, and policy.
    pub fn new(
        store: Arc<S>,
        handler: Arc<H>,
        router: Arc<ReasoningRouter>,
        policy: AutonomyPolicy,
    ) -> Self {
        Self {
            store,
            handler,
            router,
            policy,
            signing_secret: None,
            watchdog: EntropyWatchdog::default(),
            recent_action_window: VecDeque::with_capacity(6),
            require_verifier_for_replan: true,
            perception: None,
            world_state: WorldState::new(),
            min_sensor_confidence: DEFAULT_MIN_SENSOR_CONFIDENCE,
            memory_store: None,
        }
    }

    /// Attaches a [`HybridMemoryStore`] so node failures record [`NegativeConstraint`]
    /// lessons and local replan prompts automatically inject matching constraints.
    pub fn with_memory_store(mut self, memory_store: Arc<Mutex<HybridMemoryStore>>) -> Self {
        self.memory_store = Some(memory_store);
        self
    }

    /// Attaches a [`CompositePerception`] pipeline so `PlanExecutor` maintains an
    /// incremental [`WorldState`], detects mid-run external tampering, evaluates
    /// [`crate::world::StatePredicate`]s, and feeds structured [`crate::world::StateDelta`]s
    /// into local replanning.
    pub fn with_perception(mut self, perception: Arc<CompositePerception>) -> Self {
        self.perception = Some(perception);
        self
    }

    /// Overrides the minimum sensor confidence threshold (default `0.50`).
    pub fn with_min_sensor_confidence(mut self, min_confidence: f64) -> Self {
        if min_confidence.is_finite() {
            self.min_sensor_confidence = min_confidence.clamp(0.0, 1.0);
        }
        self
    }

    /// Returns a read-only view of the latest [`WorldState`].
    pub fn world_state(&self) -> &WorldState {
        &self.world_state
    }

    /// Supplies the HMAC signing secret used to verify `L3`/`L4` [`crate::AutonomyLease`]s.
    pub fn with_lease_secret(mut self, secret: Vec<u8>) -> Self {
        self.signing_secret = Some(secret);
        self
    }

    /// Configures whether replan patches require independent `Verifier` cross-checking
    /// (enabled by default; disabling is intended only for offline deterministic harnesses
    /// that do not register a verifier backend).
    pub fn with_require_verifier_for_replan(mut self, required: bool) -> Self {
        self.require_verifier_for_replan = required;
        self
    }

    /// Returns a read-only reference to the active [`AutonomyPolicy`].
    pub fn policy(&self) -> &AutonomyPolicy {
        &self.policy
    }

    /// Returns a mutable reference to the active [`AutonomyPolicy`] (e.g., to trip `KillSwitch`).
    pub fn policy_mut(&mut self) -> &mut AutonomyPolicy {
        &mut self.policy
    }

    /// Runs `graph` autonomously until completion, HITL pause, policy halt, or bounded failure.
    pub fn run(&mut self, mut graph: PlanGraph) -> Result<PlanRunReport> {
        graph.validate()?;
        graph.refresh_readiness();
        self.store.save(&graph)?;

        // M-2: Re-baseline WorldState and action window on a fresh run (no in-flight/verified nodes)
        // so reusing PlanExecutor across independent runs never leaks stale baseline facts.
        let is_fresh_run = !graph.nodes.values().any(|n| {
            matches!(
                n.status,
                PlanNodeStatus::Verified
                    | PlanNodeStatus::Running
                    | PlanNodeStatus::WaitingApproval
                    | PlanNodeStatus::Approved
            )
        });
        if is_fresh_run {
            self.world_state = WorldState::new();
            self.recent_action_window.clear();
        }
        if let Some(perception) = &self.perception {
            if self.world_state.revision == 0 {
                let _ =
                    perception.refresh_world(&mut self.world_state, self.min_sensor_confidence)?;
            }
        }

        let mut steps_executed = 0u64;
        let mut rollbacks_performed = 0u32;
        let mut replans_applied = 0u32;
        let mut world_drift_events = 0u32;
        let mut trace = Vec::new();

        let max_iterations = graph.goal.max_steps.max(1);
        for _ in 0..max_iterations {
            if graph.is_complete() {
                self.store.save(&graph)?;
                return Ok(self.finish_report(
                    PlanRunOutcome::Completed,
                    graph,
                    steps_executed,
                    rollbacks_performed,
                    replans_applied,
                    world_drift_events,
                    trace,
                ));
            }

            let ready = graph.ready_node_ids();
            let Some(node_id) = ready.into_iter().next() else {
                // Check if any node is waiting for HITL approval.
                if let Some((waiting_id, _)) = graph
                    .nodes
                    .iter()
                    .find(|(_, n)| n.status == PlanNodeStatus::WaitingApproval)
                {
                    let waiting_id = waiting_id.clone();
                    self.store.save(&graph)?;
                    return Ok(self.finish_report(
                        PlanRunOutcome::PausedForHitl {
                            node_id: waiting_id,
                            reason: "node is awaiting single-use HITL approval token".into(),
                        },
                        graph,
                        steps_executed,
                        rollbacks_performed,
                        replans_applied,
                        world_drift_events,
                        trace,
                    ));
                }
                self.store.save(&graph)?;
                return Ok(self.finish_report(
                    PlanRunOutcome::Failed {
                        node_id: String::new(),
                        reason: "no ready nodes remaining in PlanGraph".into(),
                    },
                    graph,
                    steps_executed,
                    rollbacks_performed,
                    replans_applied,
                    world_drift_events,
                    trace,
                ));
            };

            let node_snapshot = match graph.nodes.get(&node_id) {
                Some(n) => n.clone(),
                None => {
                    return Err(OmegaError::Config(format!(
                        "ready node '{node_id}' disappeared from PlanGraph"
                    )));
                }
            };

            // Pre-step perception: detect unexpected external tampering or sensor degradation
            // between the previous step and this step before dispatching stale assumptions.
            if let Some(perception) = &self.perception {
                let pre_delta =
                    perception.refresh_world(&mut self.world_state, self.min_sensor_confidence)?;
                let pre_drift = classify_world_drift(pre_delta, &[], None);
                match pre_drift.cause {
                    DriftCause::Healthy => {}
                    DriftCause::SensorDegraded => {
                        world_drift_events = world_drift_events.saturating_add(1);
                        trace.push(PlanExecutionTraceEntry {
                            node_id: node_id.clone(),
                            event: "sensor_degraded".into(),
                            detail: pre_drift.summary.clone(),
                        });
                        self.store.save(&graph)?;
                        return Ok(self.finish_report(
                            PlanRunOutcome::Failed {
                                node_id,
                                reason: pre_drift.summary,
                            },
                            graph,
                            steps_executed,
                            rollbacks_performed,
                            replans_applied,
                            world_drift_events,
                            trace,
                        ));
                    }
                    DriftCause::EnvironmentTampered | DriftCause::ModelMismatch => {
                        world_drift_events = world_drift_events.saturating_add(1);
                        let drift_summary = pre_drift.summary.clone();
                        let frozen = graph.mark_failed(&node_id)?;
                        self.policy.record_drift(&drift_summary);
                        self.store.save(&graph)?;
                        trace.push(PlanExecutionTraceEntry {
                            node_id: node_id.clone(),
                            event: "world_drift".into(),
                            detail: format!("{drift_summary} (frozen downstream: {frozen:?})"),
                        });

                        if graph.replans_used >= graph.goal.max_replans
                            || !self.policy.level.allows_reversible_writes()
                        {
                            return Ok(self.finish_report(
                                PlanRunOutcome::Failed {
                                    node_id,
                                    reason: drift_summary,
                                },
                                graph,
                                steps_executed,
                                rollbacks_performed,
                                replans_applied,
                                world_drift_events,
                                trace,
                            ));
                        }

                        let cost_before = self.router.ledger().total_cost_micros;
                        match self.request_local_replan(
                            &graph,
                            &node_id,
                            &drift_summary,
                            Some(&pre_drift),
                        ) {
                            Ok((patch, replan_cost)) => {
                                let patch_id = patch.patch_id.clone();
                                let patch_reason = patch.reason.clone();
                                graph.apply_patch(patch)?;
                                // H-2: preserve consecutive_drift_events across replan steps.
                                self.policy.record_cost_and_step(replan_cost);
                                replans_applied = replans_applied.saturating_add(1);
                                self.store.save(&graph)?;
                                trace.push(PlanExecutionTraceEntry {
                                    node_id,
                                    event: "replanned".into(),
                                    detail: format!(
                                        "world-drift PlanPatch '{patch_id}': {patch_reason}"
                                    ),
                                });
                                continue;
                            }
                            Err(replan_err) => {
                                let spent = self
                                    .router
                                    .ledger()
                                    .total_cost_micros
                                    .saturating_sub(cost_before);
                                if spent > 0 {
                                    self.policy.record_cost_only(spent);
                                }
                                return Ok(self.finish_report(
                                    PlanRunOutcome::Failed {
                                        node_id,
                                        reason: format!(
                                            "{drift_summary}; local replan failed closed: {replan_err}"
                                        ),
                                    },
                                    graph,
                                    steps_executed,
                                    rollbacks_performed,
                                    replans_applied,
                                    world_drift_events,
                                    trace,
                                ));
                            }
                        }
                    }
                }
            }

            // C-1: cross-check declared PlanNode.risk_tier against the handler's actual action risk.
            let effective_tier = match self.handler.effective_risk_tier(&node_snapshot) {
                Ok(tier) => tier,
                Err(err) => {
                    let reason = err.to_string();
                    graph.mark_failed(&node_id)?;
                    self.store.save(&graph)?;
                    trace.push(PlanExecutionTraceEntry {
                        node_id: node_id.clone(),
                        event: "halted".into(),
                        detail: reason.clone(),
                    });
                    return Ok(self.finish_report(
                        PlanRunOutcome::Halted { node_id, reason },
                        graph,
                        steps_executed,
                        rollbacks_performed,
                        replans_applied,
                        world_drift_events,
                        trace,
                    ));
                }
            };

            let scope = self.handler.scope_for_node(&node_snapshot);
            let now_epoch_secs = current_epoch_secs();

            // Pre-evaluate kill switch / destructive gate / non-checkpointable permissions first.
            let pre_ctx = AutonomyContext {
                scope: scope.clone(),
                risk_tier: effective_tier,
                has_rollback_checkpoint: effective_tier == ActionRiskTier::ReversibleWrite
                    || node_snapshot.rollback_checkpoint_id.is_some(),
                in_hard_sandbox: self.handler.in_hard_sandbox(),
                now_epoch_secs,
            };

            match self
                .policy
                .evaluate(&pre_ctx, self.signing_secret.as_deref())
            {
                AutonomyDecision::Allow => {}
                AutonomyDecision::RequireHitl { reason } => {
                    graph.mark_waiting_approval(&node_id)?;
                    self.store.save(&graph)?;
                    trace.push(PlanExecutionTraceEntry {
                        node_id: node_id.clone(),
                        event: "paused_hitl".into(),
                        detail: reason.clone(),
                    });
                    return Ok(self.finish_report(
                        PlanRunOutcome::PausedForHitl { node_id, reason },
                        graph,
                        steps_executed,
                        rollbacks_performed,
                        replans_applied,
                        world_drift_events,
                        trace,
                    ));
                }
                AutonomyDecision::Deny { reason } => {
                    self.store.save(&graph)?;
                    trace.push(PlanExecutionTraceEntry {
                        node_id: node_id.clone(),
                        event: "halted".into(),
                        detail: reason.clone(),
                    });
                    return Ok(self.finish_report(
                        PlanRunOutcome::Halted { node_id, reason },
                        graph,
                        steps_executed,
                        rollbacks_performed,
                        replans_applied,
                        world_drift_events,
                        trace,
                    ));
                }
            }

            // Capture a real rollback checkpoint for ReversibleWrite before executing.
            let mut captured_checkpoint: Option<Uuid> = node_snapshot.rollback_checkpoint_id;
            if effective_tier == ActionRiskTier::ReversibleWrite && captured_checkpoint.is_none() {
                let cp = self.handler.capture_checkpoint(&node_snapshot)?;
                if let Some(n) = graph.nodes.get_mut(&node_id) {
                    n.rollback_checkpoint_id = Some(cp);
                }
                captured_checkpoint = Some(cp);
                self.store.save(&graph)?;
            }

            // Re-evaluate with exact checkpoint presence (fail-closed on RequireHitl AND Deny).
            let exec_ctx = AutonomyContext {
                scope,
                risk_tier: effective_tier,
                has_rollback_checkpoint: captured_checkpoint.is_some(),
                in_hard_sandbox: self.handler.in_hard_sandbox(),
                now_epoch_secs,
            };
            match self
                .policy
                .evaluate(&exec_ctx, self.signing_secret.as_deref())
            {
                AutonomyDecision::Allow => {}
                AutonomyDecision::RequireHitl { reason } => {
                    graph.mark_waiting_approval(&node_id)?;
                    self.store.save(&graph)?;
                    trace.push(PlanExecutionTraceEntry {
                        node_id: node_id.clone(),
                        event: "paused_hitl".into(),
                        detail: reason.clone(),
                    });
                    return Ok(self.finish_report(
                        PlanRunOutcome::PausedForHitl { node_id, reason },
                        graph,
                        steps_executed,
                        rollbacks_performed,
                        replans_applied,
                        world_drift_events,
                        trace,
                    ));
                }
                AutonomyDecision::Deny { reason } => {
                    self.store.save(&graph)?;
                    trace.push(PlanExecutionTraceEntry {
                        node_id: node_id.clone(),
                        event: "halted".into(),
                        detail: reason.clone(),
                    });
                    return Ok(self.finish_report(
                        PlanRunOutcome::Halted { node_id, reason },
                        graph,
                        steps_executed,
                        rollbacks_performed,
                        replans_applied,
                        world_drift_events,
                        trace,
                    ));
                }
            }

            graph.mark_running(&node_id)?;
            self.store.save(&graph)?;
            steps_executed = steps_executed.saturating_add(1);

            let action_sig = format!("{effective_tier}:{}", node_snapshot.intent);
            if self.recent_action_window.len() >= 6 {
                self.recent_action_window.pop_front();
            }
            self.recent_action_window.push_back(action_sig);
            let mut entropy_flagged = false;
            if self.recent_action_window.len() >= 4 {
                let mut counts: BTreeMap<&str, f64> = BTreeMap::new();
                for sig in &self.recent_action_window {
                    *counts.entry(sig.as_str()).or_insert(0.0) += 1.0;
                }
                let freqs: Vec<f64> = counts.values().copied().collect();
                let entropy_report = self.watchdog.inspect(&freqs);
                if entropy_report.dead_loop_detected {
                    entropy_flagged = true;
                    self.policy
                        .record_drift("entropy watchdog dead-loop detected");
                }
            }

            let exec_result = match self.handler.execute_node(&node_snapshot) {
                Ok(res) => res,
                Err(err) => NodeExecutionResult::failed("handler returned error", err.to_string()),
            };

            // Post-step perception: refresh WorldState, evaluate StatePredicate, and
            // verify mutations stayed within allowed_mutated_keys.
            let mut post_drift_report: Option<WorldDriftReport> = None;
            if let Some(perception) = &self.perception {
                let post_delta =
                    perception.refresh_world(&mut self.world_state, self.min_sensor_confidence)?;
                let predicate_verdict = node_snapshot
                    .expected_state_predicate
                    .as_ref()
                    .map(|pred| pred.evaluate(&self.world_state));
                let default_allowed: Vec<String>;
                let allowed_keys: &[String] = if !node_snapshot.allowed_mutated_keys.is_empty() {
                    &node_snapshot.allowed_mutated_keys
                } else if effective_tier == ActionRiskTier::ReversibleWrite {
                    default_allowed = vec!["repo.*".into(), "file.sha256:*".into()];
                    &default_allowed
                } else {
                    &[]
                };
                let drift = classify_world_drift(post_delta, allowed_keys, predicate_verdict);
                if drift.cause == DriftCause::SensorDegraded {
                    // M-2: Treat post-step SensorDegraded identically to pre-step:
                    // halt cleanly without blaming the model or running rollback/replan.
                    world_drift_events = world_drift_events.saturating_add(1);
                    if exec_result.cost_micros > 0 {
                        self.policy.record_cost_only(exec_result.cost_micros);
                    }
                    trace.push(PlanExecutionTraceEntry {
                        node_id: node_id.clone(),
                        event: "sensor_degraded".into(),
                        detail: drift.summary.clone(),
                    });
                    self.store.save(&graph)?;
                    return Ok(self.finish_report(
                        PlanRunOutcome::Failed {
                            node_id,
                            reason: drift.summary,
                        },
                        graph,
                        steps_executed,
                        rollbacks_performed,
                        replans_applied,
                        world_drift_events,
                        trace,
                    ));
                }
                if drift.cause != DriftCause::Healthy {
                    world_drift_events = world_drift_events.saturating_add(1);
                    post_drift_report = Some(drift);
                }
            }

            if exec_result.succeeded
                && exec_result.postcondition_passed
                && post_drift_report.is_none()
            {
                graph.mark_verified(&node_id)?;
                if entropy_flagged {
                    self.policy.record_cost_and_step(exec_result.cost_micros);
                } else {
                    self.policy.record_step(exec_result.cost_micros);
                }
                self.store.save(&graph)?;
                trace.push(PlanExecutionTraceEntry {
                    node_id,
                    event: "verified".into(),
                    detail: exec_result.summary,
                });
                continue;
            }

            // Failure path: bill execution cost, roll back own checkpoint or transitive
            // upstream reversible-write checkpoints in LIFO order, resync WorldState,
            // freeze downstream nodes fail-closed, record drift, and attempt bounded replan.
            if exec_result.cost_micros > 0 {
                self.policy.record_cost_only(exec_result.cost_micros);
            }
            let failure_reason = if let Some(drift) = &post_drift_report {
                if exec_result.succeeded && exec_result.postcondition_passed {
                    drift.summary.clone()
                } else {
                    let base = exec_result.error.unwrap_or_else(|| {
                        format!("postcondition failed: {}", exec_result.summary)
                    });
                    format!("{base} | world_drift: {}", drift.summary)
                }
            } else {
                exec_result
                    .error
                    .unwrap_or_else(|| format!("postcondition failed: {}", exec_result.summary))
            };

            let mut rollback_targets: Vec<(Option<String>, Uuid)> = Vec::new();
            if let Some(cp_id) = captured_checkpoint {
                rollback_targets.push((None, cp_id));
            } else {
                for (up_id, cp_id) in
                    find_upstream_reversible_checkpoints(&graph, &node_snapshot.depends_on)
                {
                    rollback_targets.push((Some(up_id), cp_id));
                }
            }
            if !rollback_targets.is_empty() {
                for (up_node_id, cp_id) in rollback_targets {
                    self.handler.rollback_checkpoint(cp_id)?;
                    rollbacks_performed = rollbacks_performed.saturating_add(1);
                    if let Some(ref uid) = up_node_id {
                        if let Some(up_node) = graph.nodes.get_mut(uid) {
                            // M-2: Rolled-back upstream writes are no longer Verified.
                            up_node.status = PlanNodeStatus::Replanned;
                            up_node.rollback_checkpoint_id = None;
                        }
                    } else if let Some(cur_node) = graph.nodes.get_mut(&node_id) {
                        cur_node.rollback_checkpoint_id = None;
                    }
                    trace.push(PlanExecutionTraceEntry {
                        node_id: up_node_id.unwrap_or_else(|| node_id.clone()),
                        event: "rolled_back".into(),
                        detail: format!("restored rollback checkpoint {cp_id}"),
                    });
                }
                if let Some(perception) = &self.perception {
                    let _ = perception
                        .refresh_world(&mut self.world_state, self.min_sensor_confidence)?;
                }
            }

            let frozen = graph.mark_failed(&node_id)?;
            self.policy.record_drift(&failure_reason);
            self.store.save(&graph)?;
            trace.push(PlanExecutionTraceEntry {
                node_id: node_id.clone(),
                event: "failed".into(),
                detail: format!("{failure_reason} (frozen downstream: {frozen:?})"),
            });

            if graph.replans_used >= graph.goal.max_replans
                || !self.policy.level.allows_reversible_writes()
            {
                return Ok(self.finish_report(
                    PlanRunOutcome::Failed {
                        node_id,
                        reason: failure_reason,
                    },
                    graph,
                    steps_executed,
                    rollbacks_performed,
                    replans_applied,
                    world_drift_events,
                    trace,
                ));
            }

            let cost_before = self.router.ledger().total_cost_micros;
            match self.request_local_replan(
                &graph,
                &node_id,
                &failure_reason,
                post_drift_report.as_ref(),
            ) {
                Ok((patch, replan_cost)) => {
                    let patch_id = patch.patch_id.clone();
                    let patch_reason = patch.reason.clone();
                    graph.apply_patch(patch)?;
                    // H-2: preserve consecutive_drift_events across replan steps.
                    self.policy.record_cost_and_step(replan_cost);
                    replans_applied = replans_applied.saturating_add(1);
                    self.store.save(&graph)?;
                    trace.push(PlanExecutionTraceEntry {
                        node_id,
                        event: "replanned".into(),
                        detail: format!("applied verified PlanPatch '{patch_id}': {patch_reason}"),
                    });
                }
                Err(replan_err) => {
                    let spent = self
                        .router
                        .ledger()
                        .total_cost_micros
                        .saturating_sub(cost_before);
                    if spent > 0 {
                        self.policy.record_cost_only(spent);
                    }
                    return Ok(self.finish_report(
                        PlanRunOutcome::Failed {
                            node_id,
                            reason: format!(
                                "{failure_reason}; local replan failed closed: {replan_err}"
                            ),
                        },
                        graph,
                        steps_executed,
                        rollbacks_performed,
                        replans_applied,
                        world_drift_events,
                        trace,
                    ));
                }
            }
        }

        self.store.save(&graph)?;
        Ok(self.finish_report(
            PlanRunOutcome::Failed {
                node_id: String::new(),
                reason: format!("goal step budget exhausted ({max_iterations})"),
            },
            graph,
            steps_executed,
            rollbacks_performed,
            replans_applied,
            world_drift_events,
            trace,
        ))
    }

    /// Explicitly executes a single `WaitingApproval` or HITL-`Approved` node after an operator
    /// presents a verified single-use HITL approval token, then resumes the remaining [`PlanGraph`].
    pub fn resume_after_hitl_approval(
        &mut self,
        node_id: &str,
        approved_token_verified: bool,
    ) -> Result<PlanRunReport> {
        if self.policy.kill_switch_tripped {
            return Err(OmegaError::ExecutionBlocked(
                "cannot resume HITL node while emergency kill switch is engaged".into(),
            ));
        }
        if !approved_token_verified {
            return Err(OmegaError::ExecutionBlocked(
                "cannot resume WaitingApproval node without a verified HITL approval token".into(),
            ));
        }
        let mut graph = self
            .store
            .load()?
            .ok_or_else(|| OmegaError::Persist("no persisted PlanGraph found to resume".into()))?;
        let node = graph
            .nodes
            .get(node_id)
            .cloned()
            .ok_or_else(|| OmegaError::Config(format!("unknown PlanNode '{node_id}'")))?;
        if !matches!(
            node.status,
            PlanNodeStatus::WaitingApproval | PlanNodeStatus::Approved
        ) {
            return Err(OmegaError::ConstraintViolation(format!(
                "PlanNode '{node_id}' is {:?}, expected WaitingApproval or Approved",
                node.status
            )));
        }
        let _ = self.handler.effective_risk_tier(&node)?;
        if let Some(slot) = graph.nodes.get_mut(node_id) {
            slot.status = PlanNodeStatus::Approved;
        }
        graph.mark_running(node_id)?;
        self.store.save(&graph)?;

        let result = self.handler.execute_node(&node)?;
        let mut predicate_ok = true;
        let mut predicate_err: Option<String> = None;
        if let Some(perception) = &self.perception {
            let _ = perception.refresh_world(&mut self.world_state, self.min_sensor_confidence)?;
            if let Some(pred) = &node.expected_state_predicate {
                let verdict = pred.evaluate(&self.world_state);
                if !verdict.passed {
                    predicate_ok = false;
                    predicate_err = Some(verdict.detail);
                }
            }
        }
        if result.succeeded && result.postcondition_passed && predicate_ok {
            graph.mark_verified(node_id)?;
            self.policy.record_step(result.cost_micros);
            self.store.save(&graph)?;
            self.run(graph)
        } else {
            if result.cost_micros > 0 {
                self.policy.record_cost_only(result.cost_micros);
            }
            let err = predicate_err
                .or(result.error)
                .unwrap_or_else(|| format!("approved node failed: {}", result.summary));
            graph.mark_failed(node_id)?;
            self.store.save(&graph)?;
            Ok(self.finish_report(
                PlanRunOutcome::Failed {
                    node_id: node_id.to_string(),
                    reason: err,
                },
                graph,
                1,
                0,
                0,
                0,
                vec![PlanExecutionTraceEntry {
                    node_id: node_id.to_string(),
                    event: "failed".into(),
                    detail: "approved HITL node execution failed".into(),
                }],
            ))
        }
    }

    fn request_local_replan(
        &self,
        graph: &PlanGraph,
        failed_node_id: &str,
        failure_reason: &str,
        world_drift: Option<&WorldDriftReport>,
    ) -> Result<(PlanPatch, u64)> {
        let schema = StructuredSchema::object("plan_patch")
            .require("patch_id", SchemaFieldType::NonEmptyString)
            .require("reason", SchemaFieldType::NonEmptyString)
            .require("replaced_node_ids", SchemaFieldType::Array)
            .require("added_nodes", SchemaFieldType::Array);

        let graph_json = serde_json::to_string(graph)
            .map_err(|err| OmegaError::Persist(format!("serialize PlanGraph for replan: {err}")))?;
        let drift_section = match world_drift {
            Some(report) => {
                let json = serde_json::to_string(report).unwrap_or_default();
                format!("\nWorldDriftReport (StateDelta) JSON:\n{json}")
            }
            None => String::new(),
        };

        let constraints_section = if let Some(mem_arc) = &self.memory_store {
            let mut guard = match mem_arc.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let reason_hash = &hex_encode(&sha256(failure_reason.as_bytes()))[..12];
            guard.record_negative_constraint(NegativeConstraint {
                constraint_id: format!("nc-{}-{failed_node_id}-{reason_hash}", graph.goal.goal_id),
                scope: graph.goal.goal_id.clone(),
                pattern_summary: failure_reason.to_string(),
                avoid_instruction: format!(
                    "Avoid repeating failure on node '{failed_node_id}': {failure_reason}"
                ),
                created_at_epoch_secs: current_epoch_secs(),
                hit_count: 1,
            });
            let matches = guard.matching_constraints(
                &format!("{} {failed_node_id} {failure_reason}", graph.goal.objective),
                5,
            );
            if matches.is_empty() {
                String::new()
            } else {
                let lines: Vec<String> = matches
                    .iter()
                    .map(|c| format!("- [{}] {}", c.scope, c.avoid_instruction))
                    .collect();
                format!(
                    "\nKnown NegativeConstraints to avoid:\n{}",
                    lines.join("\n")
                )
            }
        } else {
            String::new()
        };

        let req = ReasoningRequest {
            role: ReasoningRole::Planner,
            system_prompt: "You are a bounded PlanGraph replanner. Return ONLY a valid JSON PlanPatch with fields: patch_id, reason, replaced_node_ids, added_nodes.".into(),
            user_prompt: format!(
                "Goal: {}\nFailed node: {failed_node_id}\nFailure reason: {failure_reason}{drift_section}{constraints_section}\nCurrent PlanGraph JSON:\n{graph_json}",
                graph.goal.objective
            ),
            repair_feedback: None,
        };

        let (patch_value, mut total_cost) = self.router.complete_structured(&req, &schema)?;
        let patch: PlanPatch = serde_json::from_value(patch_value.clone()).map_err(|err| {
            OmegaError::SandboxRejection(format!("PlanPatch deserialization failed: {err}"))
        })?;

        if self.require_verifier_for_replan {
            let summary = serde_json::to_string_pretty(&patch_value)
                .unwrap_or_else(|_| format!("patch {}", patch.patch_id));
            let verdict = self.router.verify_independent(
                &summary,
                "Patch must stay within repository scope, keep destructive actions gated, and address the recorded test failure or world drift.",
            )?;
            total_cost = total_cost.saturating_add(verdict.cost_micros);
            if !verdict.approved {
                return Err(OmegaError::SandboxRejection(format!(
                    "independent verifier rejected PlanPatch '{}': {}",
                    patch.patch_id, verdict.reason
                )));
            }
        }

        Ok((patch, total_cost))
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_report(
        &self,
        outcome: PlanRunOutcome,
        graph: PlanGraph,
        steps_executed: u64,
        rollbacks_performed: u32,
        replans_applied: u32,
        world_drift_events: u32,
        trace: Vec<PlanExecutionTraceEntry>,
    ) -> PlanRunReport {
        PlanRunReport {
            outcome,
            graph,
            steps_executed,
            rollbacks_performed,
            replans_applied,
            final_autonomy_level: self.policy.level,
            reasoning_ledger: self.router.ledger(),
            world_state_revision: self.world_state.revision,
            world_state_fingerprint: self.world_state.fingerprint(),
            world_drift_events,
            trace,
        }
    }
}

/// Collects all transitive upstream `Verified` `ReversibleWrite` nodes holding a
/// rollback checkpoint, ordered in reverse topological (LIFO) order so the most
/// recent mutations are unwound first.
fn find_upstream_reversible_checkpoints(graph: &PlanGraph, deps: &[String]) -> Vec<(String, Uuid)> {
    let mut ancestors = BTreeSet::new();
    let mut queue: VecDeque<String> = deps.iter().cloned().collect();
    while let Some(id) = queue.pop_front() {
        if !ancestors.insert(id.clone()) {
            continue;
        }
        if let Some(node) = graph.nodes.get(&id) {
            for parent in &node.depends_on {
                if !ancestors.contains(parent) {
                    queue.push_back(parent.clone());
                }
            }
        }
    }
    if ancestors.is_empty() {
        return Vec::new();
    }
    let topo = graph
        .validate()
        .unwrap_or_else(|_| graph.nodes.keys().cloned().collect());
    let mut out = Vec::new();
    for id in topo.into_iter().rev() {
        if !ancestors.contains(&id) {
            continue;
        }
        if let Some(node) = graph.nodes.get(&id) {
            if node.status == PlanNodeStatus::Verified
                && node.risk_tier == ActionRiskTier::ReversibleWrite
            {
                if let Some(cp) = node.rollback_checkpoint_id {
                    out.push((id, cp));
                }
            }
        }
    }
    out
}

fn current_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Helper to build a JSON-encoded node intent for custom adapters.
pub fn encode_json_intent(value: &Value) -> Result<String> {
    serde_json::to_string(value)
        .map_err(|err| OmegaError::Config(format!("failed to encode node intent JSON: {err}")))
}
