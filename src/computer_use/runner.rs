//! End-to-end dual-brain computer-use runner with fail-closed kill switch and Akashic JSONL trace.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use chrono::Utc;

use crate::dual_brain::{
    ActionRiskTier, ActionVerification, ActorTier, AlayaMacroStore, AnchoredMacro, ComputerAction,
    DualBrainRouter, FastActor, RouteDecision, SlowPlanner,
};
use crate::l0::HealthRegime;

use super::providers::{ComputerUseStepTrace, DualBrainCostModel, StepOutcome};
use super::storage::{current_epoch_secs, FileAlayaMacroStore, FileKillSwitch};
use super::target::StructuredTarget;

/// End-to-end dual-brain runner tying [`DualBrainRouter`], [`FileKillSwitch`],
/// [`StructuredTarget`], and append-only JSONL tracing together.
pub struct DualBrainRunner<F, S, T> {
    router: DualBrainRouter,
    fast: F,
    slow: S,
    target: T,
    kill_switch: FileKillSwitch,
    trace_file: Option<File>,
    step_index: u64,
    shan_again_fast_steps: u64,
    cost_model: DualBrainCostModel,
    macro_store: AlayaMacroStore,
    macro_store_file: Option<FileAlayaMacroStore>,
    macro_hits: u64,
    active_macro_queue: Option<(String, String, String, Vec<ComputerAction>)>,
    pending_recovery: Option<(String, String, String, Vec<ComputerAction>)>,
    recent_steps: Vec<String>,
    last_execution_error: Option<String>,
}

impl<F: FastActor, S: SlowPlanner, T: StructuredTarget> DualBrainRunner<F, S, T> {
    /// Creates a new runner with optional append-only JSONL trace file at `trace_path`.
    pub fn new(
        router: DualBrainRouter,
        fast: F,
        slow: S,
        target: T,
        kill_switch: FileKillSwitch,
        trace_path: Option<&Path>,
    ) -> Result<Self, std::io::Error> {
        let trace_file = match trace_path {
            Some(p) => {
                if let Some(parent) = p.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                Some(OpenOptions::new().create(true).append(true).open(p)?)
            }
            None => None,
        };
        Ok(Self {
            router,
            fast,
            slow,
            target,
            kill_switch,
            trace_file,
            step_index: 0,
            shan_again_fast_steps: 0,
            cost_model: DualBrainCostModel::default(),
            macro_store: AlayaMacroStore::new(),
            macro_store_file: None,
            macro_hits: 0,
            active_macro_queue: None,
            pending_recovery: None,
            recent_steps: Vec::new(),
            last_execution_error: None,
        })
    }

    /// Returns a shared reference to the underlying [`DualBrainRouter`].
    pub fn router(&self) -> &DualBrainRouter {
        &self.router
    }

    /// Returns a shared reference to the underlying [`StructuredTarget`].
    pub fn target(&self) -> &T {
        &self.target
    }

    /// Returns a shared reference to the fast actor.
    pub fn fast_actor(&self) -> &F {
        &self.fast
    }

    /// Returns a shared reference to the slow planner.
    pub fn slow_planner(&self) -> &S {
        &self.slow
    }

    /// Configures token pricing used for [`DualBrainRunner::to_prometheus_text`].
    pub fn with_cost_model(mut self, cost_model: DualBrainCostModel) -> Self {
        self.cost_model = cost_model;
        self
    }

    /// Supplies an existing [`AlayaMacroStore`] (e.g. carried across runs or loaded from disk).
    pub fn with_macro_store(mut self, store: AlayaMacroStore) -> Self {
        self.macro_store = store;
        self
    }

    /// Attaches a durable [`FileAlayaMacroStore`] path, loading existing macros fail-closed
    /// and automatically persisting future distillations, replay hits, and revocations.
    pub fn with_macro_store_path(mut self, path: impl Into<PathBuf>) -> Result<Self, String> {
        let store_file = FileAlayaMacroStore::new(path);
        self.macro_store = store_file.load()?;
        self.macro_store_file = Some(store_file);
        Ok(self)
    }

    fn persist_macros_if_configured(&self) {
        if let Some(ref file) = self.macro_store_file {
            let _ = file.save(&self.macro_store);
        }
    }

    /// Returns a shared reference to the distilled [`AlayaMacroStore`].
    pub fn macro_store(&self) -> &AlayaMacroStore {
        &self.macro_store
    }

    /// Returns total macro replay steps executed without calling [`SlowPlanner`].
    pub fn macro_hits(&self) -> u64 {
        self.macro_hits
    }

    /// Returns `true` when an Alaya macro still has queued steps waiting to run
    /// on subsequent `step()` calls.
    #[must_use]
    pub fn has_pending_macro_steps(&self) -> bool {
        self.active_macro_queue.is_some()
    }

    /// Returns the execution error string from the most recent step, if any.
    pub fn last_execution_error(&self) -> Option<&str> {
        self.last_execution_error.as_deref()
    }

    /// Returns a bounded summary of recent steps executed in this runner session.
    pub fn recent_steps(&self) -> &[String] {
        &self.recent_steps
    }

    fn push_recent_step(&mut self, entry: String) {
        self.recent_steps.push(entry);
        if self.recent_steps.len() > 8 {
            let excess = self.recent_steps.len() - 8;
            self.recent_steps.drain(0..excess);
        }
    }

    /// Exports dual-brain operational counters, estimated USD cost, and `ShanAgain` hit ratio
    /// in Prometheus text exposition format.
    pub fn to_prometheus_text(&self, fast_tokens: u64, slow_tokens: u64) -> String {
        let stats = self.router.stats();
        let estimated_cost = self.cost_model.estimate_usd(fast_tokens, slow_tokens);
        let hit_ratio = if stats.fast_steps == 0 {
            0.0
        } else {
            self.shan_again_fast_steps as f64 / stats.fast_steps as f64
        };
        format!(
            "# HELP omega_dual_brain_fast_steps_total Total actions executed by the fast actor.
             # TYPE omega_dual_brain_fast_steps_total counter
             omega_dual_brain_fast_steps_total {}
             # HELP omega_dual_brain_slow_escalations_total Total escalations to the slow planner.
             # TYPE omega_dual_brain_slow_escalations_total counter
             omega_dual_brain_slow_escalations_total {}
             # HELP omega_dual_brain_approvals_blocked_total Total destructive actions blocked for HITL approval.
             # TYPE omega_dual_brain_approvals_blocked_total counter
             omega_dual_brain_approvals_blocked_total {}
             # HELP omega_dual_brain_fast_tokens_total Total tokens consumed by the fast actor.
             # TYPE omega_dual_brain_fast_tokens_total counter
             omega_dual_brain_fast_tokens_total {}
             # HELP omega_dual_brain_slow_tokens_total Total tokens consumed by the slow planner.
             # TYPE omega_dual_brain_slow_tokens_total counter
             omega_dual_brain_slow_tokens_total {}
             # HELP omega_dual_brain_estimated_cost_usd Estimated dual-brain USD token cost.
             # TYPE omega_dual_brain_estimated_cost_usd gauge
             omega_dual_brain_estimated_cost_usd {:.6}
             # HELP omega_dual_brain_shan_again_hit_ratio Share of fast steps executed in ShanAgain regime.
             # TYPE omega_dual_brain_shan_again_hit_ratio gauge
             omega_dual_brain_shan_again_hit_ratio {:.6}
",
            stats.fast_steps,
            stats.slow_escalations,
            stats.approvals_blocked,
            fast_tokens,
            slow_tokens,
            estimated_cost,
            hit_ratio
        )
    }

    fn write_trace(&mut self, trace: &ComputerUseStepTrace) {
        if let Some(ref mut f) = self.trace_file {
            if let Ok(line) = serde_json::to_string(trace) {
                let _ = writeln!(f, "{line}");
                let _ = f.flush();
            }
        }
    }

    /// Executes a single gated dual-brain step toward `goal`.
    pub fn step(&mut self, goal: &str) -> StepOutcome {
        let started = Instant::now();
        self.step_index = self.step_index.saturating_add(1);
        self.last_execution_error = None;
        let before_anchor = self.target.snapshot_anchor();

        if let Some(reason) = self.kill_switch.check() {
            self.router.engage_kill_switch(reason.clone());
            let trace = ComputerUseStepTrace {
                step_index: self.step_index,
                timestamp_utc: Utc::now().to_rfc3339(),
                actor_tier: ActorTier::Fast,
                regime: self.router.regime(),
                decision: "halted".to_string(),
                action_name: String::new(),
                action_target: String::new(),
                risk_tier: ActionRiskTier::Read,
                before_hash: before_anchor.state_hash.clone(),
                after_hash: before_anchor.state_hash,
                step_latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                token_cost: 0,
                witness_cycle_id: None,
            };
            self.write_trace(&trace);
            return StepOutcome {
                decision: RouteDecision::Halted { reason },
                verification: None,
                trace,
            };
        }

        // Alaya macro fast-path: replay distilled non-destructive steps with zero SlowPlanner calls.
        let now_secs = current_epoch_secs();
        let macro_step = if let Some((dom, trig, g, mut steps)) = self.active_macro_queue.take() {
            if !steps.is_empty() && g == goal {
                let next_action = steps.remove(0);
                if !steps.is_empty() {
                    self.active_macro_queue = Some((dom.clone(), trig.clone(), g.clone(), steps));
                }
                Some((next_action, dom, trig, g))
            } else {
                None
            }
        } else if let Some(m) = self
            .macro_store
            .lookup_at(&before_anchor, goal, now_secs)
            .cloned()
        {
            let AnchoredMacro {
                domain,
                trigger_state_hash,
                goal: m_goal,
                mut steps,
                ..
            } = m;
            if !steps.is_empty() {
                let first = steps.remove(0);
                if !steps.is_empty() {
                    self.active_macro_queue = Some((
                        domain.clone(),
                        trigger_state_hash.clone(),
                        m_goal.clone(),
                        steps,
                    ));
                }
                Some((first, domain, trigger_state_hash, m_goal))
            } else {
                None
            }
        } else {
            None
        };

        if let Some((action, dom, trig, g)) = macro_step {
            self.macro_store.record_hit_at(&dom, &trig, &g, now_secs);
            self.macro_hits = self.macro_hits.saturating_add(1);
            let mut witness_cycle_id = None;
            let (ver_opt, after_hash, dec_label) = match self.target.execute(&action) {
                Ok(ver) => {
                    let outcome_tag = if ver.matched_expected {
                        "ok"
                    } else {
                        "mismatch"
                    };
                    self.push_recent_step(format!(
                        "#{} {}({}) [macro] -> {}",
                        self.step_index, action.name, action.target, outcome_tag
                    ));
                    if !ver.matched_expected {
                        // UI drifted: immediately revoke stale seed and clear queued macro steps!
                        self.macro_store.revoke(&dom, &trig, &g);
                        self.active_macro_queue = None;
                    }
                    let snap = self.router.record_verification(&action, &ver);
                    if let Some(ref rec) = snap.witness_receipt {
                        witness_cycle_id = Some(rec.cycle_id);
                    }
                    let ah = ver.after_hash.clone();
                    (Some(ver), ah, "execute_alaya_macro".to_string())
                }
                Err(e) => {
                    self.push_recent_step(format!(
                        "#{} {}({}) [macro] -> error: {}",
                        self.step_index, action.name, action.target, e
                    ));
                    self.last_execution_error = Some(e);
                    self.macro_store.revoke(&dom, &trig, &g);
                    self.active_macro_queue = None;
                    let err_ver = ActionVerification {
                        before_hash: before_anchor.state_hash.clone(),
                        after_hash: before_anchor.state_hash.clone(),
                        state_changed: false,
                        matched_expected: false,
                        error: 0.95,
                        sensor_confidence: 1.0,
                    };
                    let _ = self.router.record_verification(&action, &err_ver);
                    (
                        Some(err_ver),
                        before_anchor.state_hash.clone(),
                        "error".to_string(),
                    )
                }
            };
            // Persist hit metadata or revocation so revoked seeds never resurrect across restarts.
            self.persist_macros_if_configured();
            let trace = ComputerUseStepTrace {
                step_index: self.step_index,
                timestamp_utc: Utc::now().to_rfc3339(),
                actor_tier: ActorTier::Fast,
                regime: self.router.regime(),
                decision: dec_label,
                action_name: action.name.clone(),
                action_target: action.target.clone(),
                risk_tier: action.risk_tier,
                before_hash: before_anchor.state_hash,
                after_hash,
                step_latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                token_cost: 0,
                witness_cycle_id,
            };
            self.write_trace(&trace);
            return StepOutcome {
                decision: RouteDecision::ExecuteFast {
                    action,
                    regime: self.router.regime(),
                },
                verification: ver_opt,
                trace,
            };
        }

        let effective_goal = if self.recent_steps.is_empty() {
            goal.to_string()
        } else {
            format!("{goal}\nRecentSteps: {}", self.recent_steps.join(" | "))
        };
        let proposal = self.fast.propose(&before_anchor, &effective_goal);
        let decision = self.router.route_fast_proposal(&before_anchor, proposal);

        match decision {
            RouteDecision::ExecuteFast {
                ref action,
                regime: dispatch_regime,
            } => {
                if dispatch_regime == HealthRegime::ShanAgain {
                    self.shan_again_fast_steps = self.shan_again_fast_steps.saturating_add(1);
                }
                let mut witness_cycle_id = None;
                let (ver_opt, after_hash, dec_label) = match self.target.execute(action) {
                    Ok(ver) => {
                        let outcome_tag = if ver.matched_expected {
                            "ok"
                        } else {
                            "mismatch"
                        };
                        self.push_recent_step(format!(
                            "#{} {}({}) -> {}",
                            self.step_index, action.name, action.target, outcome_tag
                        ));
                        let snap = self.router.record_verification(action, &ver);
                        if let Some(ref rec) = snap.witness_receipt {
                            witness_cycle_id = Some(rec.cycle_id);
                        }
                        let ah = ver.after_hash.clone();
                        (Some(ver), ah, "execute_fast".to_string())
                    }
                    Err(e) => {
                        self.push_recent_step(format!(
                            "#{} {}({}) -> error: {}",
                            self.step_index, action.name, action.target, e
                        ));
                        self.last_execution_error = Some(e);
                        let err_ver = ActionVerification {
                            before_hash: before_anchor.state_hash.clone(),
                            after_hash: before_anchor.state_hash.clone(),
                            state_changed: false,
                            matched_expected: false,
                            error: 0.95,
                            sensor_confidence: 1.0,
                        };
                        let _ = self.router.record_verification(action, &err_ver);
                        (
                            Some(err_ver),
                            before_anchor.state_hash.clone(),
                            "error".to_string(),
                        )
                    }
                };
                let trace = ComputerUseStepTrace {
                    step_index: self.step_index,
                    timestamp_utc: Utc::now().to_rfc3339(),
                    actor_tier: ActorTier::Fast,
                    regime: self.router.regime(),
                    decision: dec_label,
                    action_name: action.name.clone(),
                    action_target: action.target.clone(),
                    risk_tier: action.risk_tier,
                    before_hash: before_anchor.state_hash,
                    after_hash,
                    step_latency_ms: u64::try_from(started.elapsed().as_millis())
                        .unwrap_or(u64::MAX),
                    token_cost: 0,
                    witness_cycle_id,
                };
                self.write_trace(&trace);
                StepOutcome {
                    decision,
                    verification: ver_opt,
                    trace,
                }
            }
            RouteDecision::EscalateSlow {
                ref reason,
                ref anchor,
                ..
            } => {
                let plan =
                    self.slow
                        .plan_recovery(anchor, &effective_goal, reason, &self.recent_steps);
                let slow_decision = self.router.apply_slow_plan(plan);
                match slow_decision {
                    RouteDecision::ExecuteSlow { ref action, .. } => {
                        let mut witness_cycle_id = None;
                        let (ver_opt, after_hash, dec_label) = match self.target.execute(action) {
                            Ok(ver) => {
                                if ver.matched_expected {
                                    let entry = self.pending_recovery.get_or_insert_with(|| {
                                        (
                                            before_anchor.domain.clone(),
                                            before_anchor.state_hash.clone(),
                                            goal.to_string(),
                                            Vec::new(),
                                        )
                                    });
                                    entry.3.push(action.clone());
                                }
                                let snap = self.router.record_verification(action, &ver);
                                if let Some(ref rec) = snap.witness_receipt {
                                    witness_cycle_id = Some(rec.cycle_id);
                                    if let Some((dom, trig, g, steps)) =
                                        self.pending_recovery.take()
                                    {
                                        if self
                                            .macro_store
                                            .distill_from_witness_with_ttl(
                                                rec,
                                                &dom,
                                                &trig,
                                                &g,
                                                steps,
                                                current_epoch_secs(),
                                                None,
                                            )
                                            .is_ok()
                                        {
                                            self.persist_macros_if_configured();
                                        }
                                    }
                                }
                                let outcome_tag = if ver.matched_expected {
                                    "ok"
                                } else {
                                    "mismatch"
                                };
                                self.push_recent_step(format!(
                                    "#{} {}({}) -> {}",
                                    self.step_index, action.name, action.target, outcome_tag
                                ));
                                let ah = ver.after_hash.clone();
                                (Some(ver), ah, "execute_slow".to_string())
                            }
                            Err(e) => {
                                self.push_recent_step(format!(
                                    "#{} {}({}) -> error: {}",
                                    self.step_index, action.name, action.target, e
                                ));
                                self.last_execution_error = Some(e);
                                let err_ver = ActionVerification {
                                    before_hash: before_anchor.state_hash.clone(),
                                    after_hash: before_anchor.state_hash.clone(),
                                    state_changed: false,
                                    matched_expected: false,
                                    error: 0.95,
                                    sensor_confidence: 1.0,
                                };
                                let _ = self.router.record_verification(action, &err_ver);
                                (
                                    Some(err_ver),
                                    before_anchor.state_hash.clone(),
                                    "error".to_string(),
                                )
                            }
                        };
                        let trace = ComputerUseStepTrace {
                            step_index: self.step_index,
                            timestamp_utc: Utc::now().to_rfc3339(),
                            actor_tier: ActorTier::Slow,
                            regime: self.router.regime(),
                            decision: dec_label,
                            action_name: action.name.clone(),
                            action_target: action.target.clone(),
                            risk_tier: action.risk_tier,
                            before_hash: before_anchor.state_hash,
                            after_hash,
                            step_latency_ms: u64::try_from(started.elapsed().as_millis())
                                .unwrap_or(u64::MAX),
                            token_cost: 0,
                            witness_cycle_id,
                        };
                        self.write_trace(&trace);
                        StepOutcome {
                            decision: slow_decision,
                            verification: ver_opt,
                            trace,
                        }
                    }
                    RouteDecision::RequireApproval { ref action, .. } => {
                        let trace = ComputerUseStepTrace {
                            step_index: self.step_index,
                            timestamp_utc: Utc::now().to_rfc3339(),
                            actor_tier: ActorTier::Slow,
                            regime: self.router.regime(),
                            decision: "require_approval".to_string(),
                            action_name: action.name.clone(),
                            action_target: action.target.clone(),
                            risk_tier: action.risk_tier,
                            before_hash: before_anchor.state_hash.clone(),
                            after_hash: before_anchor.state_hash,
                            step_latency_ms: u64::try_from(started.elapsed().as_millis())
                                .unwrap_or(u64::MAX),
                            token_cost: 0,
                            witness_cycle_id: None,
                        };
                        self.write_trace(&trace);
                        StepOutcome {
                            decision: slow_decision,
                            verification: None,
                            trace,
                        }
                    }
                    other => {
                        let trace = ComputerUseStepTrace {
                            step_index: self.step_index,
                            timestamp_utc: Utc::now().to_rfc3339(),
                            actor_tier: ActorTier::Slow,
                            regime: self.router.regime(),
                            decision: "halted".to_string(),
                            action_name: String::new(),
                            action_target: String::new(),
                            risk_tier: ActionRiskTier::Read,
                            before_hash: before_anchor.state_hash.clone(),
                            after_hash: before_anchor.state_hash,
                            step_latency_ms: u64::try_from(started.elapsed().as_millis())
                                .unwrap_or(u64::MAX),
                            token_cost: 0,
                            witness_cycle_id: None,
                        };
                        self.write_trace(&trace);
                        StepOutcome {
                            decision: other,
                            verification: None,
                            trace,
                        }
                    }
                }
            }
            RouteDecision::RequireApproval { ref action, .. } => {
                let blocked_ver = ActionVerification {
                    before_hash: before_anchor.state_hash.clone(),
                    after_hash: before_anchor.state_hash.clone(),
                    state_changed: false,
                    matched_expected: false,
                    sensor_confidence: 1.0,
                    error: 1.0,
                };
                let _ = self.router.record_verification(action, &blocked_ver);
                self.push_recent_step(format!(
                    "#{} {}({}) -> blocked(require_approval)",
                    self.step_index, action.name, action.target
                ));
                let trace = ComputerUseStepTrace {
                    step_index: self.step_index,
                    timestamp_utc: Utc::now().to_rfc3339(),
                    actor_tier: ActorTier::Fast,
                    regime: self.router.regime(),
                    decision: "require_approval".to_string(),
                    action_name: action.name.clone(),
                    action_target: action.target.clone(),
                    risk_tier: action.risk_tier,
                    before_hash: before_anchor.state_hash.clone(),
                    after_hash: before_anchor.state_hash,
                    step_latency_ms: u64::try_from(started.elapsed().as_millis())
                        .unwrap_or(u64::MAX),
                    token_cost: 0,
                    witness_cycle_id: None,
                };
                self.write_trace(&trace);
                StepOutcome {
                    decision,
                    verification: Some(blocked_ver),
                    trace,
                }
            }
            RouteDecision::Halted { .. } | RouteDecision::ExecuteSlow { .. } => {
                let trace = ComputerUseStepTrace {
                    step_index: self.step_index,
                    timestamp_utc: Utc::now().to_rfc3339(),
                    actor_tier: ActorTier::Fast,
                    regime: self.router.regime(),
                    decision: "halted".to_string(),
                    action_name: String::new(),
                    action_target: String::new(),
                    risk_tier: ActionRiskTier::Read,
                    before_hash: before_anchor.state_hash.clone(),
                    after_hash: before_anchor.state_hash,
                    step_latency_ms: u64::try_from(started.elapsed().as_millis())
                        .unwrap_or(u64::MAX),
                    token_cost: 0,
                    witness_cycle_id: None,
                };
                self.write_trace(&trace);
                StepOutcome {
                    decision,
                    verification: None,
                    trace,
                }
            }
        }
    }
}
