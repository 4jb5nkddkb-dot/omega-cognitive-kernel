//! Autonomous [`PlanExecutor`] driving [`PlanGraph`] nodes through
//! [`AutonomyPolicy`] (default `L2BoundedReversible`), `EntropyWatchdog`,
//! rollback checkpoints, durable [`PlanStore`], and bounded [`ReasoningRouter`]
//! local replanning (`v6.0`).

mod replan;
mod types;

pub use replan::encode_json_intent;
pub use types::{
    NodeActionHandler, NodeExecutionResult, PlanExecutionTraceEntry, PlanRunOutcome, PlanRunReport,
    ProgressCallback,
};

use crate::autonomy::{ActionRiskTier, AutonomyContext, AutonomyDecision, AutonomyPolicy};
use crate::memory::HybridMemoryStore;
use crate::perception::CompositePerception;
use crate::plan_store::PlanStore;
use crate::planner::{PlanGraph, PlanNodeStatus};
use crate::reasoning::ReasoningRouter;
use crate::world::{
    classify_world_drift, DriftCause, WorldDriftReport, WorldState, DEFAULT_MIN_SENSOR_CONFIDENCE,
};
use omega_core::{EntropyWatchdog, OmegaError, Result};
use replan::{current_epoch_secs, find_upstream_reversible_checkpoints};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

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
    cancel_flag: Option<Arc<AtomicBool>>,
    progress_sink: Option<ProgressCallback>,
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
            cancel_flag: None,
            progress_sink: None,
        }
    }

    /// Attaches a shared operator cancellation / KillSwitch flag checked fail-closed between steps.
    pub fn with_cancel_flag(mut self, cancel_flag: Arc<AtomicBool>) -> Self {
        self.cancel_flag = Some(cancel_flag);
        self
    }

    /// Attaches a live progress callback notified immediately whenever execution events occur.
    pub fn with_progress_callback(mut self, callback: ProgressCallback) -> Self {
        self.progress_sink = Some(callback);
        self
    }

    fn is_cancelled(&self) -> bool {
        self.cancel_flag
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    fn emit_live(&self, entry: &PlanExecutionTraceEntry) {
        if let Some(ref sink) = self.progress_sink {
            sink(entry);
        }
    }

    fn push_trace(&self, trace: &mut Vec<PlanExecutionTraceEntry>, entry: PlanExecutionTraceEntry) {
        self.emit_live(&entry);
        trace.push(entry);
    }

    /// Attaches a [`HybridMemoryStore`] so node failures record [`crate::memory::NegativeConstraint`]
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
            if self.is_cancelled() {
                self.policy.trip_kill_switch("cancelled by operator");
                self.push_trace(
                    &mut trace,
                    PlanExecutionTraceEntry {
                        node_id: "kill_switch".into(),
                        event: "cancelled".into(),
                        detail: "execution halted fail-closed by operator KillSwitch".into(),
                    },
                );
                self.store.save(&graph)?;
                return Ok(self.finish_report(
                    PlanRunOutcome::Halted {
                        node_id: "kill_switch".into(),
                        reason: "cancelled by operator KillSwitch".into(),
                    },
                    graph,
                    steps_executed,
                    rollbacks_performed,
                    replans_applied,
                    world_drift_events,
                    trace,
                ));
            }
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
                        self.push_trace(
                            &mut trace,
                            PlanExecutionTraceEntry {
                                node_id: node_id.clone(),
                                event: "sensor_degraded".into(),
                                detail: pre_drift.summary.clone(),
                            },
                        );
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
                        self.push_trace(
                            &mut trace,
                            PlanExecutionTraceEntry {
                                node_id: node_id.clone(),
                                event: "world_drift".into(),
                                detail: format!("{drift_summary} (frozen downstream: {frozen:?})"),
                            },
                        );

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
                                self.push_trace(
                                    &mut trace,
                                    PlanExecutionTraceEntry {
                                        node_id,
                                        event: "replanned".into(),
                                        detail: format!(
                                            "world-drift PlanPatch '{patch_id}': {patch_reason}"
                                        ),
                                    },
                                );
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
                    self.push_trace(
                        &mut trace,
                        PlanExecutionTraceEntry {
                            node_id: node_id.clone(),
                            event: "halted".into(),
                            detail: reason.clone(),
                        },
                    );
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
                    self.push_trace(
                        &mut trace,
                        PlanExecutionTraceEntry {
                            node_id: node_id.clone(),
                            event: "paused_hitl".into(),
                            detail: reason.clone(),
                        },
                    );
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
                    self.push_trace(
                        &mut trace,
                        PlanExecutionTraceEntry {
                            node_id: node_id.clone(),
                            event: "halted".into(),
                            detail: reason.clone(),
                        },
                    );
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
                    self.push_trace(
                        &mut trace,
                        PlanExecutionTraceEntry {
                            node_id: node_id.clone(),
                            event: "paused_hitl".into(),
                            detail: reason.clone(),
                        },
                    );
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
                    self.push_trace(
                        &mut trace,
                        PlanExecutionTraceEntry {
                            node_id: node_id.clone(),
                            event: "halted".into(),
                            detail: reason.clone(),
                        },
                    );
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
            self.emit_live(&PlanExecutionTraceEntry {
                node_id: node_id.clone(),
                event: "node_started".into(),
                detail: format!(
                    "executing [{}] ({effective_tier})",
                    node_snapshot.expected_postcondition
                ),
            });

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
                    self.push_trace(
                        &mut trace,
                        PlanExecutionTraceEntry {
                            node_id: node_id.clone(),
                            event: "sensor_degraded".into(),
                            detail: drift.summary.clone(),
                        },
                    );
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
                self.push_trace(
                    &mut trace,
                    PlanExecutionTraceEntry {
                        node_id,
                        event: "verified".into(),
                        detail: exec_result.summary,
                    },
                );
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
                    self.push_trace(
                        &mut trace,
                        PlanExecutionTraceEntry {
                            node_id: up_node_id.unwrap_or_else(|| node_id.clone()),
                            event: "rolled_back".into(),
                            detail: format!("restored rollback checkpoint {cp_id}"),
                        },
                    );
                }
                if let Some(perception) = &self.perception {
                    let _ = perception
                        .refresh_world(&mut self.world_state, self.min_sensor_confidence)?;
                }
            }

            let frozen = graph.mark_failed(&node_id)?;
            self.policy.record_drift(&failure_reason);
            self.store.save(&graph)?;
            self.push_trace(
                &mut trace,
                PlanExecutionTraceEntry {
                    node_id: node_id.clone(),
                    event: "failed".into(),
                    detail: format!("{failure_reason} (frozen downstream: {frozen:?})"),
                },
            );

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
                    self.push_trace(
                        &mut trace,
                        PlanExecutionTraceEntry {
                            node_id,
                            event: "replanned".into(),
                            detail: format!(
                                "applied verified PlanPatch '{patch_id}': {patch_reason}"
                            ),
                        },
                    );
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
}
