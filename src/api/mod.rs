//! Public product API (S2 + S3 hardening + adapter injection + config).

#[allow(unused_imports)]
use crate::prelude::*;

use crate::audit::{AuditEvent, AuditLog, DEFAULT_MAX_AUDIT_BYTES};
use crate::checkpoint::{CheckpointMeta, CheckpointStore};
use crate::config::KernelConfig;
#[cfg(feature = "toml")]
use crate::config_toml;
use crate::error::{OmegaError, Result};
use crate::l0::bandit_decision::BanditUcbDecisionMaker;
use crate::l0::decision::ConstrainedDecisionMaker;
use crate::l0::executor::{Executor, SandboxedExecutor};
use crate::l0::observer::{MultiModalObserver, Observer};
use crate::l0::predictor::ModelBasedPredictor;
use crate::l0::L0WorldLayer;
use crate::l1::learner::Learner;
use crate::l1::L1CognitiveLayer;
use crate::l2::L2MetaLayer;
use crate::memory::MemoryFacade;
use crate::orchestrator::{OmegaOrchestrator, StepResult};
use crate::persist::{
    resolve_state_path, ExternalLoopState, FileStateStore, KernelSnapshot, StateStore,
    CURRENT_SCHEMA_VERSION, DEFAULT_STATE_PATH,
};
use crate::safety;
use alloc::collections::BTreeMap;
use serde::Serialize;

use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Default concrete kernel type (simulation observer + sandboxed executor).
pub type DefaultKernel = Kernel<MultiModalObserver, ConstrainedDecisionMaker, SandboxedExecutor>;

/// Kernel using standard UCB decision maker for bandit tasks.
pub type BanditKernel = Kernel<MultiModalObserver, BanditUcbDecisionMaker, SandboxedExecutor>;

/// In-process event callback (after audit append).
pub type EventHook = Box<dyn FnMut(&AuditEvent) + Send>;

mod closed_loop;
mod journal;
mod metrics;
mod trajectory;

pub use closed_loop::{
    l2_step_damping, resolve_l1_gate, run_closed_loop_matrix_benchmark, ClosedLoopKernel,
    ClosedLoopSession, ControlDirective, ExternalOutcome, L2PriorPayload, LoopBenchmarkScenario,
    LoopMatrixBenchmarkReport, LoopPresetBenchmarkRow, ParamPatch, RulePatchPayload, StepTelemetry,
};
pub use metrics::KernelMetricsSnapshot;
pub use trajectory::{
    replay_trajectory_file, TrajectoryReplayRow, TrajectoryReplaySummary,
    DEFAULT_MAX_TRAJECTORY_BYTES,
};

#[cfg(any(unix, windows))]
use journal::step_journal_lock_path;
use journal::{
    append_step_journal, fresh_step_id, read_step_journal, step_goal_digest,
    step_journal_goal_matches_record, StepJournalRecord, StepJournalStatus,
};
use trajectory::append_trajectory_record;

/// Product-facing kernel. Generic over world I/O and decision maker so callers can inject adapters.
///
/// The default `Kernel` is `Send` but not `Sync`: its event hook is `FnMut + Send` and does not
/// require `Sync`. Use external synchronization, such as `Mutex`, before sharing it across
/// threads. The hook signature is kept intentionally compatible with existing adapters.
///
/// # Examples
///
/// Run a few steps using an in-memory state store:
///
/// ```
/// use omega_cognitive_kernel::{persist::MemoryStateStore, Kernel};
///
/// fn main() -> omega_cognitive_kernel::Result<()> {
///     let mut kernel = Kernel::open_with_store(Box::new(MemoryStateStore::new()))?;
///     let report = kernel.run("stabilize prediction error", 2)?;
///     assert_eq!(report.steps, 2);
///     assert!(report.final_avg_err.is_finite());
///     Ok(())
/// }
/// ```
///
/// `Kernel` is not `Sync` even with the default adapters:
///
/// ```compile_fail
/// use omega_cognitive_kernel::Kernel;
///
/// fn require_sync<T: Sync>() {}
/// fn main() {
///     require_sync::<Kernel>();
/// }
/// ```
pub struct Kernel<O = MultiModalObserver, D = ConstrainedDecisionMaker, E = SandboxedExecutor>
where
    O: Observer,
    D: crate::l0::decision::DecisionMaker,
    E: Executor,
{
    inner: OmegaOrchestrator<O, ModelBasedPredictor, D, E>,
    state_path: PathBuf,
    autosave: bool,
    auto_checkpoint_on_patch: bool,
    /// When true, append full step trajectory to trajectory.jsonl beside state.
    dump_trajectory: bool,
    trajectory_max_bytes: u64,
    /// Whether known user-provided text is redacted from persisted output.
    redact_user_content: bool,
    audit_max_bytes: u64,
    /// Optional in-process hook invoked after each audit event is appended.
    event_hook: Option<EventHook>,
    external_loop_state: Option<ExternalLoopState>,
    custom_state_store: Option<Box<dyn StateStore>>,
}

#[derive(Debug, Clone, Serialize)]
#[non_exhaustive]
/// Snapshot of the kernel's current operational status and L0/L2 metrics.
pub struct KernelStatus {
    /// Version of the serialized kernel-state schema.
    pub schema_version: u32,
    /// Total number of kernel steps completed.
    pub total_steps: u64,
    /// Average prediction error recorded by the kernel.
    pub avg_prediction_error: f64,
    /// Current score summarizing the kernel's adaptation.
    pub adaptation_score: f64,
    /// Factor applied to reduce prediction error.
    pub error_damping: f64,
    /// Score adjustment that favors exploration over exploitation.
    pub explore_bonus: f64,
    /// Risk threshold used when choosing actions.
    pub risk_tolerance: f64,
    /// Number of active cognitive modules.
    pub active_modules: usize,
    /// Number of stored strategies.
    pub strategy_count: usize,
    /// Number of remembered cases.
    pub case_count: usize,
    /// Path to the persisted kernel state.
    pub state_path: String,
    /// Number of available checkpoints.
    pub checkpoint_count: usize,
    /// Whether L2 is currently in a fixed-point regime.
    pub in_fixed_point: bool,
    /// Number of steps spent in the current regime or arm.
    pub dwell_steps: u64,
    /// Most recent L2 alignment score.
    pub last_alignment_score: f64,
    /// Maximum risk permitted by the active policy.
    pub max_risk: f64,
    /// Whether L1 self-modification is enabled.
    pub self_modify_enabled: bool,
    /// Whether the L2 meta-controller is enabled.
    pub l2_enabled: bool,
    /// Steps remaining before another L2 policy commit is allowed.
    pub l2_commit_cooldown: u64,
    /// Most recent consequence score observed by L2.
    pub last_l2_consequence_score: f64,
    /// Whether L2 is operating in defensive mode.
    pub l2_defensive_mode: bool,
    /// Number of consecutive negative consequences observed by L2.
    pub l2_negative_consequence_streak: u32,
    /// Most recent L2 decision, if one has been recorded.
    pub last_l2_decision: Option<crate::types::L2DecisionRecord>,
    /// Current L2 gate state.
    pub l2_gate_state: crate::l2::control::L2GateState,
    /// L2 policy learning-rate parameter.
    pub l2_alpha: f64,
    /// Current weights assigned to L2 experts.
    pub l2_expert_weights: BTreeMap<String, f64>,
    /// L2 policy regularization parameter.
    pub l2_beta: f64,
    /// Current Lyapunov stability potential.
    pub l2_lyapunov_potential: f64,
    /// Whether the stability monitor vetoed an L2 change.
    pub l2_lyapunov_veto: bool,
    /// Whether the most recent L2 lookup hit the meta-cache.
    pub l2_meta_cache_hit: bool,
    /// Residual used by the L2 Dayan stability calculation.
    pub l2_dayan_residual: f64,
    /// L2 policy currently applied at the control boundary.
    pub l2_applied_policy: crate::types::L2Policy,
    /// L2 policy proposed but not yet applied.
    pub l2_pending_policy: crate::types::L2Policy,
    /// Number of entries currently held by the L2 meta-cache.
    pub l2_meta_cache_entries: usize,
    /// Reason the most recent L2 policy proposal was rejected, if any.
    pub l2_last_rejection_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[non_exhaustive]
/// Summary of the steps, accepted patches, and prediction-error change from a run.
pub struct RunReport {
    /// Number of steps completed by the run.
    pub steps: u64,
    /// Number of patches accepted during the run.
    pub patches_accepted: u64,
    /// Average prediction error during the early part of the run.
    pub early_avg_err: f64,
    /// Average prediction error at the end of the run.
    pub final_avg_err: f64,
    /// Prediction-error damping factor at the end of the run.
    pub final_damping: f64,
    /// Whether average prediction error fell during the run.
    pub error_decreased: bool,
    /// Actions selected during the latest steps of the run.
    pub last_actions: Vec<String>,
}

fn default_allowed_actions() -> Vec<String> {
    vec![
        "noop".into(),
        "observe".into(),
        "explore".into(),
        "exploit".into(),
        "stabilize".into(),
    ]
}

impl Kernel<MultiModalObserver, ConstrainedDecisionMaker, SandboxedExecutor> {
    /// Creates a new value of this type.
    pub fn new() -> Self {
        Self::with_state_path(DEFAULT_STATE_PATH)
    }

    /// Creates or updates a value with state path.
    pub fn with_state_path(path: impl Into<PathBuf>) -> Self {
        let l0 = L0WorldLayer {
            observer: MultiModalObserver::new(),
            predictor: ModelBasedPredictor,
            decision: ConstrainedDecisionMaker,
            executor: SandboxedExecutor::new(default_allowed_actions()),
            memory: MemoryFacade::new(),
            learner: Learner::default(),
        };
        Self {
            inner: OmegaOrchestrator {
                l0,
                l1: L1CognitiveLayer::new(),
                l2: L2MetaLayer::new(),
                biases: BTreeMap::new(),
                constraints: safety::default_constraints(),
                total_steps: 0,
            },
            state_path: path.into(),
            autosave: true,
            auto_checkpoint_on_patch: true,
            dump_trajectory: true,
            trajectory_max_bytes: DEFAULT_MAX_TRAJECTORY_BYTES,
            redact_user_content: false,
            audit_max_bytes: DEFAULT_MAX_AUDIT_BYTES,
            event_hook: None,
            external_loop_state: None,
            custom_state_store: None,
        }
    }

    /// Construct a Kernel with the standard UCB bandit decision maker.
    pub fn with_bandit_ucb(path: impl Into<PathBuf>) -> BanditKernel {
        let l0 = L0WorldLayer {
            observer: MultiModalObserver::new(),
            predictor: ModelBasedPredictor,
            decision: BanditUcbDecisionMaker::default(),
            executor: SandboxedExecutor::new(default_allowed_actions()),
            memory: MemoryFacade::new(),
            learner: Learner::default(),
        };
        BanditKernel {
            inner: OmegaOrchestrator {
                l0,
                l1: L1CognitiveLayer::new(),
                l2: L2MetaLayer::new(),
                biases: BTreeMap::new(),
                constraints: safety::default_constraints(),
                total_steps: 0,
            },
            state_path: path.into(),
            autosave: true,
            auto_checkpoint_on_patch: true,
            dump_trajectory: true,
            trajectory_max_bytes: DEFAULT_MAX_TRAJECTORY_BYTES,
            redact_user_content: false,
            audit_max_bytes: DEFAULT_MAX_AUDIT_BYTES,
            event_hook: None,
            external_loop_state: None,
            custom_state_store: None,
        }
    }

    /// Performs open for this type.
    pub fn open(path: Option<&str>) -> Result<Self> {
        let path = resolve_state_path(path);
        if path.exists() {
            let mut k = Self::with_state_path(path.clone());
            k.load()?;
            Ok(k)
        } else {
            Ok(Self::with_state_path(path))
        }
    }

    /// Open a kernel backed by a pluggable [`StateStore`] (for example [`crate::persist::MemoryStateStore`]).
    pub fn open_with_store(store: Box<dyn StateStore>) -> Result<Self> {
        let mut kernel = Self::new();
        kernel.dump_trajectory = false;
        kernel.auto_checkpoint_on_patch = false;
        if let Some(snap) = store.load_snapshot()? {
            kernel.apply_snapshot(snap);
        }
        kernel.custom_state_store = Some(store);
        Ok(kernel)
    }

    #[cfg(feature = "toml")]
    /// Creates a value from config path.
    pub fn from_config_path(config_path: impl AsRef<Path>) -> Result<Self> {
        let cfg = config_toml::KernelConfig::load(config_path)?;
        let mut k = Self::with_state_path(cfg.resolved_state_path());
        k.apply_config(&cfg);
        if k.state_path.exists() {
            k.load()?;
        }
        Ok(k)
    }

    /// Performs reset for this type.
    pub fn reset(&mut self) -> Result<()> {
        let path = self.state_path.clone();
        let autosave = self.autosave;
        let auto_ckpt = self.auto_checkpoint_on_patch;
        let dump = self.dump_trajectory;
        let trajectory_max_bytes = self.trajectory_max_bytes;
        let redact = self.redact_user_content;
        let audit_max_bytes = self.audit_max_bytes;
        let hook = self.event_hook.take();
        *self = Self::with_state_path(path);
        self.autosave = autosave;
        self.auto_checkpoint_on_patch = auto_ckpt;
        self.dump_trajectory = dump;
        self.trajectory_max_bytes = trajectory_max_bytes;
        self.redact_user_content = redact;
        self.audit_max_bytes = audit_max_bytes;
        self.event_hook = hook;
        if self.state_path.exists() {
            std::fs::remove_file(&self.state_path)
                .map_err(|e| crate::error::OmegaError::Persist(e.to_string()))?;
        }
        Ok(())
    }
}

impl Default for Kernel<MultiModalObserver, ConstrainedDecisionMaker, SandboxedExecutor> {
    fn default() -> Self {
        Self::new()
    }
}

impl<O, D, E> Kernel<O, D, E>
where
    O: Observer,
    D: crate::l0::decision::DecisionMaker,
    E: Executor,
{
    /// Creates or updates a value with adapters.
    pub fn with_adapters(observer: O, executor: E, decision: D) -> Self {
        Self::with_adapters_and_path(observer, executor, decision, DEFAULT_STATE_PATH)
    }

    /// Creates or updates a value with adapters and path.
    pub fn with_adapters_and_path(
        observer: O,
        executor: E,
        decision: D,
        path: impl Into<PathBuf>,
    ) -> Self {
        let l0 = L0WorldLayer {
            observer,
            predictor: ModelBasedPredictor,
            decision,
            executor,
            memory: MemoryFacade::new(),
            learner: Learner::default(),
        };
        Self {
            inner: OmegaOrchestrator {
                l0,
                l1: L1CognitiveLayer::new(),
                l2: L2MetaLayer::new(),
                biases: BTreeMap::new(),
                constraints: safety::default_constraints(),
                total_steps: 0,
            },
            state_path: path.into(),
            autosave: true,
            auto_checkpoint_on_patch: true,
            dump_trajectory: true,
            trajectory_max_bytes: DEFAULT_MAX_TRAJECTORY_BYTES,
            redact_user_content: false,
            audit_max_bytes: DEFAULT_MAX_AUDIT_BYTES,
            event_hook: None,
            external_loop_state: None,
            custom_state_store: None,
        }
    }

    /// Performs apply config for this type.
    pub fn apply_config(&mut self, cfg: &KernelConfig) {
        if let Some(ref p) = cfg.state_path {
            self.state_path = PathBuf::from(p);
        }
        self.autosave = cfg.autosave;
        self.auto_checkpoint_on_patch = cfg.auto_checkpoint_on_patch;
        self.dump_trajectory = cfg.dump_trajectory;
        self.redact_user_content = cfg.privacy.redact_user_content;
        self.inner.l0.decision.set_bandit_config(cfg.bandit.clone());
        self.inner.l1.reflector.error_threshold = cfg.error_threshold;
        self.inner.l1.reflector.min_steps_between_patches = cfg.min_steps_between_patches;
        self.inner.l1.self_modify_enabled = cfg.self_modify_enabled;
        self.inner.l1.shadow_mode = cfg.l1_shadow_mode;
        cfg.l2.apply_to(&mut self.inner.l2);
        self.inner
            .l0
            .decision
            .set_l2_policy(self.inner.l2.pending_policy.effective());
        self.inner
            .constraints
            .insert("max_risk".into(), cfg.max_risk);
    }

    /// Register an in-process event hook (fires after audit append).
    pub fn set_event_hook(&mut self, hook: impl FnMut(&AuditEvent) + Send + 'static) {
        self.event_hook = Some(Box::new(hook));
    }

    /// Remove the in-process event hook.
    pub fn clear_event_hook(&mut self) {
        self.event_hook = None;
    }

    /// Set the maximum trajectory JSONL file size in bytes for future records.
    ///
    /// The default is [`DEFAULT_MAX_TRAJECTORY_BYTES`]. A zero limit rejects all
    /// records; use `u64::MAX` for an effectively unlimited file. Existing
    /// history is never truncated or rotated, and remains available for replay.
    pub fn set_trajectory_max_bytes(&mut self, max_bytes: u64) {
        self.trajectory_max_bytes = max_bytes;
    }

    /// Get the maximum trajectory JSONL file size in bytes for future records.
    pub fn trajectory_max_bytes(&self) -> u64 {
        self.trajectory_max_bytes
    }

    /// Set the maximum audit JSONL file size in bytes for future events.
    ///
    /// The default is [`DEFAULT_MAX_AUDIT_BYTES`]. A zero limit rejects all
    /// records; use `u64::MAX` for an effectively unlimited file. Existing
    /// audit history is never truncated or rotated.
    pub fn set_audit_max_bytes(&mut self, max_bytes: u64) {
        self.audit_max_bytes = max_bytes;
    }

    /// Enable or disable L2 interventions while keeping metric evaluation
    /// available. Primarily useful for controlled baseline comparisons.
    pub fn set_l2_enabled(&mut self, enabled: bool) {
        self.inner.l2.enabled = enabled;
        if !enabled {
            self.inner.l2.in_fixed_point = false;
            self.inner.l2.dwell_steps = 0;
            self.inner.l2.controller.gate_state = crate::l2::control::L2GateState::Dormant;
            self.inner.l2.controller.retire_requested = false;
            self.inner.l2.controller.trust.alpha = 0.0;
            self.inner.l2.pending_policy = crate::types::L2Policy::default();
            self.inner.l2.applied_policy = crate::types::L2Policy::default();
            self.inner
                .l0
                .decision
                .set_l2_policy(crate::types::L2Policy::default());
        }
    }

    /// Whether L1 may apply self-modifying patches.
    pub fn l1_self_modify_enabled(&self) -> bool {
        self.inner.l1.self_modify_enabled
    }

    /// Enable or disable L1 self-modification without exposing the mutable
    /// orchestrator or bypassing the Kernel lifecycle.
    pub fn set_l1_self_modify_enabled(&mut self, enabled: bool) {
        self.inner.l1.self_modify_enabled = enabled;
    }

    /// Feed back the short-term consequence of the latest L2 modulation.
    pub fn observe_l2_consequence(&mut self, reward_delta: f64, error_delta: f64, risk_delta: f64) {
        self.inner
            .l2
            .observe_consequence(reward_delta, error_delta, risk_delta);
        self.inner.l2.last_reward = (reward_delta + 0.5).clamp(0.0, 1.0);
        if reward_delta < -0.15 {
            self.inner.l2.controller.trust.alpha = 0.0;
            self.inner.l2.controller.trust.cooldown_remaining =
                self.inner.l2.controller.trust.cooldown_steps.max(2);
        }
        if self.inner.l2.applied_policy.committed
            || reward_delta < -0.15
            || self.inner.l2.controller.retire_requested
        {
            self.inner.l2.pending_policy = crate::types::L2Policy::default();
            self.inner
                .l0
                .decision
                .set_l2_policy(crate::types::L2Policy::default());
            self.inner.l2.controller.finish_cycle();
        }
        if let Some(effect) = self.inner.l2.take_rollback_effect() {
            self.inner.l0.memory.cognitive_effect = effect;
            self.inner.l0.decision.request_safety_override();
        }
    }

    /// Settle the previously applied policy once. The task calls this after
    /// external reward and L1 rollback are known, before the next L0 decision.
    /// A policy produced by the current L2 step remains pending for next step.
    pub fn observe_l2_feedback(
        &mut self,
        reward: f64,
        error: f64,
        rollback: bool,
        consequence: f64,
        kl_policy: [f64; 2],
    ) {
        self.inner.l2.pending_l1_rollback |= rollback;
        self.inner.l2.last_reward = reward.clamp(0.0, 1.0);
        self.inner.l2.controller.observe(
            crate::l2::control::ControlFeedback {
                error,
                reward,
                rollback,
                consequence,
                kl_policy,
            },
            self.inner.l2.applied_policy,
        );
        if rollback || reward < 0.35 {
            self.inner.l2.pending_policy = crate::types::L2Policy::default();
            self.inner
                .l0
                .decision
                .set_l2_policy(crate::types::L2Policy::default());
            self.inner.l2.controller.retire_requested = true;
        }
        // A recovery request can be raised by either resident feedback or a
        // harmful external consequence. Do not require a committed policy:
        // KEEP_L0/dormant recovery must also be able to finish its cycle.
        if self.inner.l2.controller.feedback_settled && self.inner.l2.controller.retire_requested {
            self.inner.l2.pending_policy = crate::types::L2Policy::default();
            self.inner
                .l0
                .decision
                .set_l2_policy(crate::types::L2Policy::default());
            self.inner.l2.controller.finish_cycle();
        }
    }

    /// Apply L1 RuleEffect rollback independently of L2's own safety rollback.
    /// Returns whether an actual previous effect was restored.
    pub fn observe_l1_consequence(&mut self, error_delta: f64) -> bool {
        if !self.inner.l1.observe_consequence(error_delta) {
            return false;
        }
        if let Some(effect) = self.inner.l1.take_rollback_effect() {
            self.inner.l0.memory.cognitive_effect = effect;
            self.inner.l2.pending_l1_rollback = true;
            return true;
        }
        false
    }

    fn emit_event(&mut self, event: &AuditEvent) {
        if let Some(hook) = self.event_hook.as_mut() {
            hook(event);
        }
    }

    /// Append an audit event, then fire the hook only on a successful append.
    ///
    /// Persistence contract (fail-closed): a failure to durably record the event
    /// is returned to the caller so that a step cannot report success while the
    /// audit trail silently drops the transition. The in-process hook fires only
    /// after the append has actually succeeded.
    fn append_event(&mut self, event: AuditEvent) -> Result<()> {
        self.audit().append_with_privacy_and_max_bytes(
            event.clone(),
            self.redact_user_content,
            self.audit_max_bytes,
        )?;
        self.emit_event(&event);
        Ok(())
    }

    /// Operator nudge: set a strategy weight (0.1–10). Returns false if unknown.
    pub fn set_strategy_weight(&mut self, name: &str, weight: f64) -> bool {
        self.inner.l0.memory.strategy.set_weight(name, weight)
    }

    fn audit(&self) -> AuditLog {
        AuditLog::beside_state(&self.state_path)
    }

    fn checkpoints(&self) -> CheckpointStore {
        CheckpointStore::beside_state(&self.state_path)
    }

    fn trajectory_path(&self) -> PathBuf {
        let mut p = self.state_path.clone();
        p.set_file_name("trajectory.jsonl");
        p
    }

    /// Performs replay trajectory for this type.
    pub fn replay_trajectory(&self, tail_n: usize) -> Result<TrajectoryReplaySummary> {
        replay_trajectory_file(&self.trajectory_path(), tail_n)
    }

    fn append_trajectory(&self, goal: &str, result: &StepResult) -> Result<()> {
        if !self.dump_trajectory {
            return Ok(());
        }
        let path = self.trajectory_path();
        let persisted_goal = if self.redact_user_content {
            "[REDACTED]"
        } else {
            goal
        };
        let rec = serde_json::json!({
            "ts": crate::now_utc_string(),
            "step": self.inner.total_steps,
            "goal": persisted_goal,
            "action": result.trajectory.actions.first().map(|a| a.name.clone()),
            "prediction_errors": result.trajectory.prediction_errors,
            "patched": result.l1.patched,
            "patch_reason": result.l1.reason,
            "effect_damping": result.l1.effect_damping,
            "l2_in_fp": result.l2.in_fixed_point,
            "l2_align": result.l2.alignment_score,
            "l2_candidate_alignment": result.l2.candidate_alignment_score,
            "l2_dwell_steps": result.l2.dwell_steps,
            "l2_candidate_score": result.l2.candidate_score,
            "l2_modulation_proposed": result.l2.modulation_proposed,
            "l2_modulation_committed": result.l2.modulation_committed,
            "l2_modulation_gain": result.l2.modulation_gain,
            "l2_score_breakdown": result.l2.score_breakdown,
            "l2_decision": result.l2.decision,
            "l2_gate_state": result.l2.gate_state,
            "l2_alpha": result.l2.alpha,
            "l2_expert_weights": result.l2.expert_weights,
            "l2_beta": result.l2.beta,
            "l2_lyapunov_potential": result.l2.lyapunov_potential,
            "l2_lyapunov_veto": result.l2.lyapunov_veto,
            "l2_meta_cache_hit": result.l2.meta_cache_hit,
            "l2_rejection_reason": result.l2.rejection_reason,
            "l2_applied_policy": result.l2.applied_policy.effective(),
            "l2_pending_policy": self.inner.l2.pending_policy.effective(),
            "l2_selected_expert": result.l2.selected_expert,
            "l2_dayan_residual": result.l2.dayan_residual,
            "avg_err": self.inner.l0.memory.cas.avg_prediction_error,
            "self_modify_enabled": self.inner.l1.self_modify_enabled,
        });
        append_trajectory_record(&path, &rec, self.trajectory_max_bytes)
    }

    /// Run a step with a generated ID. Call [`Self::step_with_id`] with a
    /// caller-stable ID when a request may be retried after an error or timeout.
    pub fn step(&mut self, goal: &str) -> Result<StepResult> {
        self.step_with_id(fresh_step_id(), goal)
    }

    /// Run one step under a caller-supplied stable ID.
    ///
    /// The ID and goal are written to a durable sidecar journal before any
    /// executor call. Reusing the same ID and goal never replays a committed or
    /// possibly-dispatched action. A duplicate committed ID returns
    /// [`OmegaError::StepAlreadyCommitted`]; an incomplete or uncertain attempt
    /// returns a distinct error so callers can reconcile external effects.
    /// On Unix and Windows, concurrent calls using the same ID and state path
    /// are serialized across processes; a competing caller is blocked before
    /// executor dispatch.
    pub fn step_with_id(&mut self, step_id: Uuid, goal: &str) -> Result<StepResult> {
        self.step_with_id_inner(step_id, goal, || Ok(()))
    }

    fn step_with_id_inner(
        &mut self,
        step_id: Uuid,
        goal: &str,
        mut before_dispatch: impl FnMut() -> Result<()>,
    ) -> Result<StepResult> {
        let span = tracing::info_span!(
            "kernel.step",
            step_id = %step_id,
            kernel_step = self.inner.total_steps.saturating_add(1),
            user_content_redacted = self.redact_user_content
        );
        let _entered = span.enter();
        // Hold the per-ID lock through the final journal transition. A retry
        // must not make a read/append decision concurrently with another caller.
        #[cfg(any(unix, windows))]
        let _step_lock = {
            let lock_path = step_journal_lock_path(&self.state_path, step_id);
            if let Some(parent) = lock_path.parent() {
                crate::private_fs::create_dir_all(parent).map_err(|error| {
                    OmegaError::Persist(format!(
                        "step journal directory {}: {error}",
                        parent.display()
                    ))
                })?;
            }
            crate::safety::StorageLock::acquire(lock_path)?
        };
        #[cfg(not(any(unix, windows)))]
        let _step_lock = ();
        let previous = read_step_journal(&self.state_path, step_id).map_err(|error| {
            OmegaError::StepExecutionOutcomeUnknown {
                step_id,
                reason: format!("the step journal cannot be read: {error}"),
            }
        })?;
        let journal_goal = if self.redact_user_content {
            "[REDACTED]".to_owned()
        } else {
            goal.to_owned()
        };
        let journal_goal_digest = self.redact_user_content.then(|| step_goal_digest(goal));
        let record_for_status = |attempt, status| StepJournalRecord {
            step_id,
            goal: journal_goal.clone(),
            goal_digest: journal_goal_digest.clone(),
            attempt,
            status,
        };
        let attempt = if let Some(record) = previous.as_ref() {
            if !step_journal_goal_matches_record(record, goal) {
                return Err(OmegaError::StepIdConflict { step_id });
            }
            match record.status {
                StepJournalStatus::Committed => {
                    return Err(OmegaError::StepAlreadyCommitted { step_id });
                }
                StepJournalStatus::Executed => {
                    return Err(OmegaError::StepCommitIncomplete {
                        step_id,
                        stage:
                            "executor completed, but the prior attempt has no durable commit marker"
                                .into(),
                    });
                }
                StepJournalStatus::Dispatching => {
                    return Err(OmegaError::StepExecutionOutcomeUnknown {
                        step_id,
                        reason: "a durable executor-dispatch marker exists without a successful return marker"
                            .into(),
                    });
                }
                StepJournalStatus::Started | StepJournalStatus::NotExecuted => {
                    record.attempt.saturating_add(1)
                }
            }
        } else {
            1
        };

        let rollback_snapshot = self.snapshot();
        let checkpoint_snapshot = self
            .auto_checkpoint_on_patch
            .then(|| rollback_snapshot.clone());
        let state_path = self.state_path.clone();
        let started = record_for_status(attempt, StepJournalStatus::Started);
        if let Err(error) = append_step_journal(&state_path, &started, previous.is_none()) {
            return Err(OmegaError::StepNotExecuted {
                step_id,
                reason: error.to_string(),
            });
        }

        let mut executor_dispatched = false;
        let mut executor_returned_ok = false;
        let run_result = self.inner.run_once_with_executor_hooks(
            goal,
            || {
                before_dispatch()?;
                let record = record_for_status(attempt, StepJournalStatus::Dispatching);
                append_step_journal(&state_path, &record, false)?;
                executor_dispatched = true;
                Ok(())
            },
            || {
                // Set this before writing the marker: even a journal-sync error
                // happens after the executor has returned success.
                executor_returned_ok = true;
                let record = record_for_status(attempt, StepJournalStatus::Executed);
                append_step_journal(&state_path, &record, false)
            },
        );

        let result = match run_result {
            Ok(result) => result,
            Err(error) if executor_returned_ok => {
                return Err(OmegaError::StepCommitIncomplete {
                    step_id,
                    stage: format!(
                        "executor returned successfully but later step processing failed: {error}"
                    ),
                });
            }
            Err(error) if executor_dispatched => {
                return Err(OmegaError::StepExecutionOutcomeUnknown {
                    step_id,
                    reason: format!("executor was invoked but did not confirm success: {error}"),
                });
            }
            Err(error) => {
                self.apply_snapshot(rollback_snapshot);
                let not_executed = record_for_status(attempt, StepJournalStatus::NotExecuted);
                let reason = match append_step_journal(&state_path, &not_executed, false) {
                    Ok(()) => error.to_string(),
                    Err(journal_error) => format!(
                        "{error}; could not persist the safe-to-retry marker: {journal_error}"
                    ),
                };
                return Err(OmegaError::StepNotExecuted { step_id, reason });
            }
        };

        if !executor_returned_ok {
            return Err(OmegaError::StepExecutionOutcomeUnknown {
                step_id,
                reason: "the step pipeline completed without an executor success marker".into(),
            });
        }
        if let Err(error) = self.commit_step_records(goal, &result, checkpoint_snapshot) {
            return Err(OmegaError::StepCommitIncomplete {
                step_id,
                stage: error.to_string(),
            });
        }
        let committed = record_for_status(attempt, StepJournalStatus::Committed);
        if let Err(error) = append_step_journal(&state_path, &committed, false) {
            return Err(OmegaError::StepCommitIncomplete {
                step_id,
                stage: format!("final journal commit marker: {error}"),
            });
        }
        Ok(result)
    }

    fn commit_step_records(
        &mut self,
        goal: &str,
        result: &StepResult,
        pre_snap: Option<KernelSnapshot>,
    ) -> Result<()> {
        let action = result
            .trajectory
            .actions
            .first()
            .map(|a| a.name.clone())
            .unwrap_or_else(|| "-".into());
        let avg_err = self.inner.l0.memory.cas.avg_prediction_error;
        let damping = self.inner.l0.memory.cognitive_effect.error_damping;
        self.append_event(AuditEvent::Step {
            step: self.inner.total_steps,
            goal: goal.into(),
            action,
            avg_err,
            damping,
        })?;

        // Emit L2 fixed-point regime changes for observability.
        if result.l2.entered_fixed_point {
            self.append_event(AuditEvent::FixedPointEntered {
                step: self.inner.total_steps,
                alignment_score: result.l2.alignment_score,
            })?;
        }
        if result.l2.exited_fixed_point {
            self.append_event(AuditEvent::FixedPointExited {
                step: self.inner.total_steps,
                alignment_score: result.l2.alignment_score,
                dwell_steps: self.inner.l2.dwell_steps,
            })?;
        }
        if result.l2.modulation_proposed {
            self.append_event(AuditEvent::L2ModulationProposed {
                step: self.inner.total_steps,
                score: result.l2.candidate_score,
            })?;
        }
        if result.l2.modulation_committed {
            self.append_event(AuditEvent::L2ModulationCommitted {
                step: self.inner.total_steps,
                score: result.l2.candidate_score,
                gain: result.l2.modulation_gain,
            })?;
        }

        self.append_trajectory(goal, result)?;
        if result.l1.patched {
            if let Some(d) = result.l1.effect_damping {
                // Best-effort pre-patch checkpoint. A failure to save the optional
                // rollback snapshot must NOT suppress the primary PatchAccepted
                // event: the patch was really accepted and that fact is what the
                // audit trail must record. Checkpoint failure is propagated only
                // if its own audit event also fails.
                if let Some(snap) = pre_snap {
                    if let Ok(meta) = self.checkpoints().save_with_privacy(
                        "pre-patch",
                        self.inner.total_steps.saturating_sub(1),
                        snap.cas_avg_prediction_error,
                        snap.cognitive_effect.error_damping,
                        &snap,
                        self.redact_user_content,
                    ) {
                        self.append_event(AuditEvent::Checkpoint {
                            checkpoint_id: meta.id,
                            step: meta.step,
                            label: meta.label,
                        })?;
                    }
                }
                self.append_event(AuditEvent::PatchAccepted {
                    step: self.inner.total_steps,
                    patch_id: result.l1.patch_id.unwrap_or_else(Uuid::nil),
                    damping: d,
                    description: "cognitive_rules".into(),
                })?;
            }
        } else if result.l1.safety_degraded {
            self.append_event(AuditEvent::PatchRejected {
                step: self.inner.total_steps,
                reason: result
                    .l1
                    .reason
                    .clone()
                    .unwrap_or_else(|| "patch rejected".into()),
            })?;
        }
        if self.autosave {
            self.save()?;
        }
        Ok(())
    }

    /// Runs run and returns its result.
    pub fn run(&mut self, goal: &str, steps: u32) -> Result<RunReport> {
        let mut patches = 0u64;
        let mut actions = Vec::new();
        let mut early = 0.0;
        for i in 0..steps {
            let r = self.step(goal)?;
            if i == 0 {
                early = self.inner.l0.memory.cas.avg_prediction_error;
            }
            if r.l1.patched {
                patches += 1;
            }
            if let Some(a) = r.trajectory.actions.first() {
                actions.push(a.name.clone());
            }
        }
        let final_err = self.inner.l0.memory.cas.avg_prediction_error;
        Ok(RunReport {
            steps: steps as u64,
            patches_accepted: patches,
            early_avg_err: early,
            final_avg_err: final_err,
            final_damping: self.inner.l0.memory.cognitive_effect.error_damping,
            error_decreased: final_err < early,
            last_actions: actions,
        })
    }

    /// Performs status for this type.
    pub fn status(&self) -> KernelStatus {
        let cases = self.inner.l0.memory.case.retrieve("", 10_000).len();
        let strategies = self.inner.l0.memory.strategy.retrieve("", 10_000).len();
        let checkpoint_count = self.checkpoints().list().map(|v| v.len()).unwrap_or(0);
        let effect = &self.inner.l0.memory.cognitive_effect;
        let max_risk = self
            .inner
            .constraints
            .get("max_risk")
            .copied()
            .unwrap_or(0.65);
        KernelStatus {
            schema_version: CURRENT_SCHEMA_VERSION,
            total_steps: self.inner.total_steps,
            avg_prediction_error: self.inner.l0.memory.cas.avg_prediction_error,
            adaptation_score: self.inner.l0.memory.cas.adaptation_score,
            error_damping: effect.error_damping,
            explore_bonus: effect.explore_bonus,
            risk_tolerance: effect.risk_tolerance,
            active_modules: self.inner.l1.store.active.len(),
            strategy_count: strategies,
            case_count: cases,
            state_path: self.state_path.display().to_string(),
            checkpoint_count,
            in_fixed_point: self.inner.l2.in_fixed_point,
            dwell_steps: self.inner.l2.dwell_steps,
            last_alignment_score: self.inner.l2.last_alignment_score,
            max_risk,
            self_modify_enabled: self.inner.l1.self_modify_enabled,
            l2_enabled: self.inner.l2.enabled,
            l2_commit_cooldown: self.inner.l2.commit_cooldown_remaining,
            last_l2_consequence_score: self.inner.l2.last_consequence_score,
            l2_defensive_mode: self.inner.l2.defensive_mode,
            l2_negative_consequence_streak: self.inner.l2.negative_consequence_streak,
            last_l2_decision: self.inner.l0.decision.l2_decision(),
            l2_gate_state: self.inner.l2.controller.gate_state,
            l2_alpha: self.inner.l2.controller.trust.alpha,
            l2_expert_weights: self.inner.l2.controller.expert_weights(),
            l2_beta: self.inner.l2.controller.beta(),
            l2_lyapunov_potential: self.inner.l2.controller.residual.powi(2),
            l2_lyapunov_veto: self.inner.l2.controller.certificate.lyapunov_veto,
            l2_meta_cache_hit: self.inner.l2.controller.meta_cache_hit,
            l2_dayan_residual: self.inner.l2.controller.residual,
            l2_applied_policy: self.inner.l2.applied_policy.effective(),
            l2_pending_policy: self.inner.l2.pending_policy.effective(),
            l2_meta_cache_entries: self.inner.l2.controller.cache.entries.len(),
            l2_last_rejection_reason: self.inner.l2.last_rejection_reason.clone(),
        }
    }

    /// Returns a read-only in-memory metrics snapshot for external exporters.
    ///
    /// Unlike [`Self::status`], this method does not query case memory through
    /// its sampling API and does not inspect checkpoint files. It therefore
    /// does not advance the case-memory sampling sequence or perform I/O.
    pub fn metrics_snapshot(&self) -> KernelMetricsSnapshot {
        let memory = &self.inner.l0.memory;
        let effect = &memory.cognitive_effect;
        KernelMetricsSnapshot {
            steps_total: self.inner.total_steps,
            cases_in_memory: memory.case.len(),
            case_memory_capacity: memory.case.capacity(),
            strategies_in_memory: memory.strategy.stats(0).strategy_count,
            active_modules: self.inner.l1.store.active.len(),
            retained_patch_history: self.inner.l1.store.history.len(),
            average_prediction_error: memory.cas.avg_prediction_error,
            adaptation_score: memory.cas.adaptation_score,
            error_damping: effect.error_damping,
            explore_bonus: effect.explore_bonus,
            risk_tolerance: effect.risk_tolerance,
            max_risk: self
                .inner
                .constraints
                .get("max_risk")
                .copied()
                .unwrap_or(0.65),
            self_modify_enabled: self.inner.l1.self_modify_enabled,
            l2_enabled: self.inner.l2.enabled,
            l2_in_fixed_point: self.inner.l2.in_fixed_point,
            l2_defensive_mode: self.inner.l2.defensive_mode,
            l2_gate_state: self.inner.l2.controller.gate_state,
            l2_dwell_steps: self.inner.l2.dwell_steps,
            l2_alignment_score: self.inner.l2.last_alignment_score,
            l2_alpha: self.inner.l2.controller.trust.alpha,
            l2_beta: self.inner.l2.controller.beta(),
            l2_lyapunov_potential: self.inner.l2.controller.residual.powi(2),
            l2_dayan_residual: self.inner.l2.controller.residual,
            l2_lyapunov_veto: self.inner.l2.controller.certificate.lyapunov_veto,
            l2_meta_cache_hit: self.inner.l2.controller.meta_cache_hit,
            l2_meta_cache_entries: self.inner.l2.controller.cache.entries.len(),
            l2_commit_cooldown_remaining: self.inner.l2.commit_cooldown_remaining,
            l2_negative_consequence_streak: self.inner.l2.negative_consequence_streak,
            l2_last_consequence_score: self.inner.l2.last_consequence_score,
        }
    }

    /// Performs snapshot for this type.
    pub fn snapshot(&self) -> KernelSnapshot {
        let mut snapshot = self.snapshot_base();
        snapshot.bandit_ucb = self.inner.l0.decision.bandit_snapshot();
        snapshot
    }

    fn snapshot_base(&self) -> KernelSnapshot {
        let (cases, cap) = self.inner.l0.memory.case.snapshot();
        let (active, history) = self.inner.l1.store.snapshot();
        KernelSnapshot {
            version: CURRENT_SCHEMA_VERSION,
            total_steps: self.inner.total_steps,
            biases: self.inner.biases.clone(),
            constraints: self.inner.constraints.clone(),
            cas_total_steps: self.inner.l0.memory.cas.total_steps,
            cas_avg_prediction_error: self.inner.l0.memory.cas.avg_prediction_error,
            cas_adaptation_score: self.inner.l0.memory.cas.adaptation_score,
            cognitive_effect: self.inner.l0.memory.cognitive_effect.clone(),
            cases,
            case_capacity: cap,
            strategies: self.inner.l0.memory.strategy.snapshot(),
            active_modules: active,
            patch_history: history,
            l2_enabled: self.inner.l2.enabled,
            l2_in_fixed_point: self.inner.l2.in_fixed_point,
            l2_dwell_steps: self.inner.l2.dwell_steps,
            l2_last_alignment_score: self.inner.l2.last_alignment_score,
            l2_commit_threshold: self.inner.l2.commit_threshold,
            l2_commit_cooldown_steps: self.inner.l2.commit_cooldown_steps,
            l2_commit_cooldown_remaining: self.inner.l2.commit_cooldown_remaining,
            l2_last_consequence_score: self.inner.l2.last_consequence_score,
            l2_defensive_mode: self.inner.l2.defensive_mode,
            l2_negative_consequence_streak: self.inner.l2.negative_consequence_streak,
            l2_stable_consequence_steps: self.inner.l2.stable_consequence_steps,
            l2_reward_change_score: self.inner.l2.reward_change_score,
            l2_error_change_score: self.inner.l2.error_change_score,
            l2_awaiting_consequence: self.inner.l2.awaiting_consequence,
            l2_negative_reward_streak: self.inner.l2.negative_reward_streak,
            l2_negative_reward_required: self.inner.l2.negative_reward_required,
            l2_detector_history: self.inner.l2.detector.history.clone(),
            l2_detector_window: self.inner.l2.detector.window,
            l2_detector_pred_threshold: self.inner.l2.detector.pred_threshold,
            l2_detector_self_ref_threshold: self.inner.l2.detector.self_ref_threshold,
            l2_detector_cooldown_steps: self.inner.l2.detector.cooldown_steps,
            l2_detector_cooldown_remaining: self.inner.l2.detector.cooldown_remaining,
            self_modify_enabled: self.inner.l1.self_modify_enabled,
            steps_since_last_patch: self.inner.l1.steps_since_last_patch,
            l2_rollback_effect: self.inner.l2.rollback_effect.clone(),
            last_l2_decision: self.inner.l0.decision.l2_decision(),
            bandit_ucb: None,
            bandit_config: crate::types::BanditConfig::default(),
            l1_previous_effect: self.inner.l1.previous_effect.clone(),
            l1_pending_rollback: self.inner.l1.pending_rollback,
            l2_controller: self.inner.l2.controller.clone(),
            l2_pending_policy: self.inner.l2.pending_policy.effective(),
            l2_applied_policy: self.inner.l2.applied_policy.effective(),
            l2_pending_l1_rollback: self.inner.l2.pending_l1_rollback,
            l2_last_reward: self.inner.l2.last_reward,
            case_sample_counter: self.inner.l0.memory.case.sample_counter(),
            external_loop: self.external_loop_state.clone(),
            adaptive_state: None,
        }
    }

    /// Performs apply snapshot for this type.
    pub fn apply_snapshot(&mut self, mut snap: KernelSnapshot) {
        let bandit_ucb = snap.bandit_ucb.take();
        self.apply_snapshot_base(snap);
        if let Some(bandit) = bandit_ucb {
            self.inner.l0.decision.restore_bandit_snapshot(bandit);
        }
    }

    fn apply_snapshot_base(&mut self, snap: KernelSnapshot) {
        self.inner.total_steps = snap.total_steps;
        self.inner.biases = snap.biases;
        self.inner.constraints = snap.constraints;
        self.inner.l0.memory.cas.total_steps = snap.cas_total_steps;
        self.inner.l0.memory.cas.avg_prediction_error = snap.cas_avg_prediction_error;
        self.inner.l0.memory.cas.adaptation_score = snap.cas_adaptation_score;
        self.inner.l0.memory.cognitive_effect = snap.cognitive_effect;
        self.inner.l0.memory.case = crate::memory::case::CaseMemory::restore_with_sample_counter(
            snap.cases,
            snap.case_capacity,
            snap.case_sample_counter,
        );
        self.inner.l0.memory.strategy =
            crate::memory::strategy::StrategyMemory::restore(snap.strategies);
        self.inner.l1.store =
            crate::l1::store::VersionedStore::restore(snap.active_modules, snap.patch_history);
        self.inner.l2.enabled = snap.l2_enabled;
        self.inner.l2.in_fixed_point = snap.l2_in_fixed_point;
        self.inner.l2.dwell_steps = snap.l2_dwell_steps;
        self.inner.l2.last_alignment_score = snap.l2_last_alignment_score;
        self.inner.l2.commit_threshold = snap.l2_commit_threshold;
        self.inner.l2.commit_cooldown_steps = snap.l2_commit_cooldown_steps;
        self.inner.l2.commit_cooldown_remaining = snap.l2_commit_cooldown_remaining;
        self.inner.l2.last_consequence_score = snap.l2_last_consequence_score;
        self.inner.l2.defensive_mode = snap.l2_defensive_mode;
        self.inner.l2.negative_consequence_streak = snap.l2_negative_consequence_streak;
        self.inner.l2.stable_consequence_steps = snap.l2_stable_consequence_steps;
        self.inner.l2.reward_change_score = snap.l2_reward_change_score;
        self.inner.l2.error_change_score = snap.l2_error_change_score;
        self.inner.l2.awaiting_consequence = snap.l2_awaiting_consequence;
        self.inner.l2.negative_reward_streak = snap.l2_negative_reward_streak;
        self.inner.l2.negative_reward_required = snap.l2_negative_reward_required;
        self.inner.l2.detector.history = snap.l2_detector_history;
        self.inner.l2.detector.window = snap.l2_detector_window.max(1);
        self.inner.l2.detector.pred_threshold = snap.l2_detector_pred_threshold;
        self.inner.l2.detector.self_ref_threshold = snap.l2_detector_self_ref_threshold;
        self.inner.l2.detector.cooldown_steps = snap.l2_detector_cooldown_steps;
        self.inner.l2.detector.cooldown_remaining = snap.l2_detector_cooldown_remaining;
        self.inner.l1.self_modify_enabled = snap.self_modify_enabled;
        self.inner.l1.steps_since_last_patch = snap.steps_since_last_patch;
        self.inner.l2.rollback_effect = snap.l2_rollback_effect;
        self.inner.l1.previous_effect = snap.l1_previous_effect;
        self.inner.l1.pending_rollback = snap.l1_pending_rollback;
        self.inner.l2.controller = snap.l2_controller;
        self.inner.l2.controller.gate_state = if self.inner.l2.enabled {
            self.inner.l2.controller.gate_state
        } else {
            crate::l2::control::L2GateState::Dormant
        };
        if !self.inner.l2.enabled {
            self.inner.l2.controller.trust.alpha = 0.0;
        }
        self.inner.l2.pending_policy = if self.inner.l2.enabled {
            snap.l2_pending_policy.effective()
        } else {
            crate::types::L2Policy::default()
        };
        self.inner.l2.applied_policy = if self.inner.l2.enabled {
            snap.l2_applied_policy.effective()
        } else {
            crate::types::L2Policy::default()
        };
        // Restore starts a fresh action cycle. The previous applied policy is
        // retained for audit/replay, but must not be paired with the restored
        // controller's partially settled feedback state.
        self.inner.l2.controller.feedback_settled = false;
        self.inner.l2.controller.retire_requested = false;
        self.inner.l2.controller.surprise_started = false;
        self.inner.l2.pending_l1_rollback = snap.l2_pending_l1_rollback;
        self.inner.l2.last_reward = snap.l2_last_reward;
        self.inner
            .l0
            .decision
            .set_l2_policy(crate::types::L2Policy::default());
        self.inner.l0.decision.set_bandit_config(snap.bandit_config);
        // A snapshot's pending policy still needs its explicit execution handoff
        // in `run_once`; restoring it directly here would bypass that audit step.
        if let Some(decision) = snap.last_l2_decision {
            self.inner.l0.decision.restore_l2_decision(decision);
        }
        self.external_loop_state = snap.external_loop;
    }

    /// Performs snapshot JSON for this type.
    pub fn snapshot_json(&self) -> Result<String> {
        self.persistence_snapshot().to_json()
    }

    /// Performs apply snapshot JSON for this type.
    pub fn apply_snapshot_json(&mut self, json: &str) -> Result<()> {
        let snapshot = KernelSnapshot::from_json(json)?;
        self.apply_snapshot(snapshot);
        Ok(())
    }

    /// Sets state store.
    pub fn set_state_store(&mut self, store: Box<dyn StateStore>) {
        self.custom_state_store = Some(store);
    }

    /// Returns whether this value has custom state store.
    pub fn has_custom_state_store(&self) -> bool {
        self.custom_state_store.is_some()
    }
    /// Saves the current value.
    pub fn save(&self) -> Result<()> {
        let span = tracing::debug_span!(
            "kernel.persistence.save",
            kernel_step = self.inner.total_steps,
            custom_store = self.custom_state_store.is_some()
        );
        let _entered = span.enter();
        let snapshot = self.persistence_snapshot();
        if let Some(ref store) = self.custom_state_store {
            store.save_snapshot(&snapshot)
        } else {
            FileStateStore::new(&self.state_path).save_snapshot(&snapshot)
        }
    }

    fn persistence_snapshot(&self) -> KernelSnapshot {
        let mut snapshot = self.snapshot();
        if self.redact_user_content {
            snapshot.redact_user_content();
        }
        snapshot
    }

    /// Loads the stored value.
    pub fn load(&mut self) -> Result<()> {
        let span = tracing::debug_span!("kernel.persistence.load");
        let _entered = span.enter();
        let snap = KernelSnapshot::load_from(&self.state_path)?;
        self.apply_snapshot(snap);
        Ok(())
    }

    /// Performs checkpoint for this type.
    pub fn checkpoint(&mut self, label: &str) -> Result<CheckpointMeta> {
        let snap = self.snapshot();
        let meta = self.checkpoints().save_with_privacy(
            label,
            self.inner.total_steps,
            self.inner.l0.memory.cas.avg_prediction_error,
            self.inner.l0.memory.cognitive_effect.error_damping,
            &snap,
            self.redact_user_content,
        )?;
        self.append_event(AuditEvent::Checkpoint {
            checkpoint_id: meta.id,
            step: meta.step,
            label: meta.label.clone(),
        })?;
        Ok(meta)
    }

    /// Performs list checkpoints for this type.
    pub fn list_checkpoints(&self) -> Result<Vec<CheckpointMeta>> {
        self.checkpoints().list()
    }

    /// Performs rollback for this type.
    pub fn rollback(&mut self, checkpoint_id: Uuid) -> Result<()> {
        let snap = self.checkpoints().load_snapshot(checkpoint_id)?;
        let step_before = self.inner.total_steps;
        self.apply_snapshot(snap);
        self.append_event(AuditEvent::Rollback {
            checkpoint_id,
            step_before,
        })?;
        Ok(())
    }

    /// Performs audit task for this type.
    pub fn audit_task(&mut self, task: &str, reward: f64, steps: u32) -> Result<()> {
        self.append_event(AuditEvent::TaskEpisode {
            task: task.into(),
            reward,
            steps,
        })?;
        Ok(())
    }

    /// Performs audit tail for this type.
    pub fn audit_tail(&self, n: usize) -> Result<Vec<crate::audit::AuditRecord>> {
        self.audit().tail(n)
    }

    /// Performs audit summary for this type.
    pub fn audit_summary(&self) -> Result<crate::audit::AuditSummary> {
        self.audit().summarize()
    }

    /// Performs inner for this type.
    pub fn inner(&self) -> &OmegaOrchestrator<O, ModelBasedPredictor, D, E> {
        &self.inner
    }

    // Keep mutation crate-private so callers cannot bypass Kernel's audit,
    // step journal, and autosave lifecycle through the orchestrator.
    pub(crate) fn inner_mut(&mut self) -> &mut OmegaOrchestrator<O, ModelBasedPredictor, D, E> {
        &mut self.inner
    }

    /// Performs state path for this type.
    pub fn state_path(&self) -> &Path {
        &self.state_path
    }

    /// Sets state path.
    pub fn set_state_path(&mut self, path: impl Into<PathBuf>) {
        self.state_path = path.into();
    }

    /// Performs autosave for this type.
    pub fn autosave(&self) -> bool {
        self.autosave
    }

    /// Sets autosave.
    pub fn set_autosave(&mut self, enabled: bool) {
        self.autosave = enabled;
    }

    /// Performs auto checkpoint on patch for this type.
    pub fn auto_checkpoint_on_patch(&self) -> bool {
        self.auto_checkpoint_on_patch
    }

    /// Sets auto checkpoint on patch.
    pub fn set_auto_checkpoint_on_patch(&mut self, enabled: bool) {
        self.auto_checkpoint_on_patch = enabled;
    }

    /// Performs dump trajectory for this type.
    pub fn dump_trajectory(&self) -> bool {
        self.dump_trajectory
    }

    /// Sets dump trajectory.
    pub fn set_dump_trajectory(&mut self, enabled: bool) {
        self.dump_trajectory = enabled;
    }

    /// Performs redact user content for this type.
    pub fn redact_user_content(&self) -> bool {
        self.redact_user_content
    }

    /// Sets redact user content.
    pub fn set_redact_user_content(&mut self, enabled: bool) {
        self.redact_user_content = enabled;
    }

    /// Performs external loop state for this type.
    pub fn external_loop_state(&self) -> Option<&ExternalLoopState> {
        self.external_loop_state.as_ref()
    }

    /// Sets external loop state.
    pub fn set_external_loop_state(&mut self, state: Option<ExternalLoopState>) {
        self.external_loop_state = state;
    }

    /// Performs audit maximum bytes for this type.
    pub fn audit_max_bytes(&self) -> u64 {
        self.audit_max_bytes
    }
}

impl<O, D, E> std::fmt::Debug for Kernel<O, D, E>
where
    O: Observer,
    D: crate::l0::decision::DecisionMaker,
    E: Executor,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Kernel")
            .field("state_path", &self.state_path)
            .field("autosave", &self.autosave)
            .field("auto_checkpoint_on_patch", &self.auto_checkpoint_on_patch)
            .field("dump_trajectory", &self.dump_trajectory)
            .field("redact_user_content", &self.redact_user_content)
            .field("trajectory_max_bytes", &self.trajectory_max_bytes)
            .field("audit_max_bytes", &self.audit_max_bytes)
            .field("has_event_hook", &self.event_hook.is_some())
            .field("has_custom_state_store", &self.custom_state_store.is_some())
            .field(
                "has_external_loop_state",
                &self.external_loop_state.is_some(),
            )
            .finish()
    }
}

#[cfg(test)]
#[path = "../api_tests.rs"]
mod tests;
