//! Public product API (S2 + S3 hardening + adapter injection + config).

#[allow(unused_imports)]
use crate::prelude::*;

use crate::audit::{AuditEvent, AuditLog, DEFAULT_MAX_AUDIT_BYTES};
use crate::checkpoint::CheckpointStore;
use crate::config::KernelConfig;
#[cfg(feature = "toml")]
use crate::config_toml;
use crate::error::Result;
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
use crate::orchestrator::OmegaOrchestrator;
use crate::persist::{resolve_state_path, ExternalLoopState, StateStore, DEFAULT_STATE_PATH};
use crate::safety;
use alloc::collections::BTreeMap;

use std::path::{Path, PathBuf};

/// Default concrete kernel type (simulation observer + sandboxed executor).
pub type DefaultKernel = Kernel<MultiModalObserver, ConstrainedDecisionMaker, SandboxedExecutor>;

/// Kernel using standard UCB decision maker for bandit tasks.
pub type BanditKernel = Kernel<MultiModalObserver, BanditUcbDecisionMaker, SandboxedExecutor>;

/// In-process event callback (after audit append).
pub type EventHook = Box<dyn FnMut(&AuditEvent) + Send>;

mod closed_loop;
mod journal;
mod metrics;
mod persistence;
mod step;
mod trajectory;
mod types;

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

use types::default_allowed_actions;
pub use types::{KernelStatus, RunReport};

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
#[allow(unused_imports)]
use crate::error::OmegaError;
#[cfg(test)]
#[allow(unused_imports)]
use journal::{read_step_journal, step_goal_digest, StepJournalStatus};
#[cfg(test)]
#[allow(unused_imports)]
use trajectory::append_trajectory_record;

#[cfg(test)]
#[path = "../api_tests.rs"]
mod tests;
