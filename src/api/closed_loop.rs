//! External closed-loop control session, directive types, and matrix benchmark.

use super::{DefaultKernel, Kernel};
use crate::audit::{AuditEvent, AuditLog};
use crate::config::{
    KernelConfig, L1RuntimeGate, LayerSwitches, LoopMode, LoopPreset, PatchDirection, PolicySchema,
};
use crate::error::OmegaError;
use crate::l0::decision::ConstrainedDecisionMaker;
use crate::l0::executor::{Executor, SandboxedExecutor};
use crate::l0::observer::{MultiModalObserver, Observer};
use crate::l2::L2Result;
use crate::orchestrator::CooldownTracker;
use crate::persist::{ExternalLoopState, FileStateStore, StateStore};
use alloc::collections::BTreeMap;
use serde::{Deserialize, Serialize};

mod journal;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// Outcome reported for an externally executed step.
pub enum ExternalOutcome {
    /// The external action was accepted and improved the measured outcome.
    AcceptedAndImproved,
    /// The external action degraded the measured outcome.
    Degraded,
    /// The external action timed out or was skipped.
    TimeoutOrSkipped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
/// External measurements supplied for one closed-loop step.
pub struct StepTelemetry {
    /// Identifier assigned to this external step.
    pub step_id: u64,
    /// Prediction error observed for this step.
    pub prediction_error: f64,
    /// Risk measured while executing this step.
    pub observed_risk: f64,
    /// Recent signal samples used by the controller when evaluating feedback.
    pub signal_window: Vec<f64>,
    /// Outcome of the preceding external step, when known.
    pub last_outcome: Option<ExternalOutcome>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
/// Single named policy-parameter update.
pub struct ParamPatch {
    /// Name used to identify this parameter or action.
    pub name: String,
    /// Parameter value before the proposed update.
    pub old_value: f64,
    /// Parameter value after the proposed update.
    pub new_value: f64,
    /// Difference between `new_value` and `old_value`.
    pub delta: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
/// Serialized payload describing a proposed rule update.
pub struct RulePatchPayload {
    /// Identifier assigned to this proposed rule patch.
    pub patch_id: String,
    /// Whether to evaluate the patch in shadow mode without applying it.
    pub shadow_only: bool,
    /// Name of the rule targeted by the patch.
    pub target_rule: String,
    /// Proposed change to the target rule's weight.
    pub delta_weight: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    /// Parameter changes bundled with this rule patch.
    pub param_updates: Vec<ParamPatch>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
/// L2 policy and stability data supplied to the control plane.
pub struct L2PriorPayload {
    /// Whether the L2 controller detected a regime change.
    pub regime_detected: bool,
    /// Whether historical evidence is being discounted.
    pub history_discount_enabled: bool,
    /// Per-action prior biases used by the KL-regularized policy.
    pub kl_prior_bias: Vec<f64>,
    #[serde(default)]
    /// Whether L2 is currently in a fixed-point regime.
    pub in_fixed_point: bool,
    #[serde(default)]
    /// Current Lyapunov stability potential.
    pub lyapunov_potential: f64,
    #[serde(default)]
    /// Whether the Lyapunov monitor vetoed the proposed update.
    pub lyapunov_veto: bool,
    #[serde(default)]
    /// L2 learning-rate parameter.
    pub alpha: f64,
    #[serde(default)]
    /// L2 regularization parameter.
    pub beta: f64,
    #[serde(default)]
    /// Identifier of the expert selected by the L2 controller.
    pub selected_expert: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
/// Control decisions returned to an external closed-loop host.
pub struct ControlDirective {
    /// Identifier of the step to which this directive applies.
    pub step_id: u64,
    /// L1 gate decision governing whether a proposed update may proceed.
    pub l1_gate: L1RuntimeGate,
    /// Whether the host should keep its current policy unchanged.
    pub keep_steady: bool,
    /// Optional L1 rule update proposed for the host.
    pub rule_patch: Option<RulePatchPayload>,
    /// Optional L2 prior and stability data for the host.
    pub l2_prior: Option<L2PriorPayload>,
    /// Checkpoint identifier requested for rollback, when present.
    pub rollback_to_checkpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// UUID of the checkpoint associated with this directive, when present.
    pub checkpoint_uuid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// UUID of the checkpoint to restore during rollback, when present.
    pub rollback_checkpoint_uuid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Current values of named active parameters, when supplied.
    pub active_params: Option<BTreeMap<String, f64>>,
}

/// Interface for a kernel that accepts internal steps or external telemetry.
pub trait ClosedLoopKernel {
    /// Error returned when a step cannot be processed.
    type Error;

    /// Returns the layer switches currently used by the kernel.
    fn switches(&self) -> LayerSwitches;

    /// Runs one step using the kernel's internal world adapters.
    fn step_internal(&mut self) -> std::result::Result<ControlDirective, Self::Error>;

    /// Processes one externally measured step and returns the resulting control directive.
    fn step_external(
        &mut self,
        telemetry: StepTelemetry,
    ) -> std::result::Result<ControlDirective, Self::Error>;
}
/// Resolves the effective value from the supplied inputs.
pub fn resolve_l1_gate(
    switches: LayerSwitches,
    blocked_by_l2: bool,
    shadow_mode: bool,
) -> L1RuntimeGate {
    if !switches.l1 {
        L1RuntimeGate::Disabled
    } else if blocked_by_l2 {
        L1RuntimeGate::BlockedByL2
    } else if shadow_mode {
        L1RuntimeGate::ShadowOnly
    } else {
        L1RuntimeGate::Active
    }
}

fn build_l2_prior(
    l2_result: &L2Result,
    regime_detected: bool,
    history_discount_enabled: bool,
) -> L2PriorPayload {
    L2PriorPayload {
        regime_detected,
        history_discount_enabled,
        kl_prior_bias: l2_result.l2_policy.expert_probabilities.to_vec(),
        in_fixed_point: l2_result.in_fixed_point,
        lyapunov_potential: l2_result.lyapunov_potential,
        lyapunov_veto: l2_result.lyapunov_veto,
        alpha: l2_result.alpha,
        beta: l2_result.beta,
        selected_expert: l2_result.selected_expert.clone(),
    }
}
/// Compute a bounded `[0.25, 1.0]` step-size damping factor from L2 stability
/// metrics (`lyapunov_potential` and `alpha`). Higher potential dampens
/// multi-parameter L1 steps to prevent overshoot; returns `1.0` when L2 is off.
pub fn l2_step_damping(l2_prior: Option<&L2PriorPayload>) -> f64 {
    match l2_prior {
        Some(prior) => {
            let pot = if prior.lyapunov_potential.is_finite() && prior.lyapunov_potential > 0.0 {
                prior.lyapunov_potential
            } else {
                0.0
            };
            let alpha = if prior.alpha.is_finite() && prior.alpha > 0.0 {
                prior.alpha
            } else {
                0.0
            };
            (1.0 / (1.0 + pot + 0.5 * alpha)).clamp(0.25, 1.0)
        }
        None => 1.0,
    }
}
/// Stateful coordinator for running the kernel with internal or external telemetry.
///
/// The session retains layer switches, cooldown state, and external-step bookkeeping between
/// calls. Create it from a kernel and a [`KernelConfig`], then invoke one of the
/// [`ClosedLoopKernel`] step methods.
///
/// # Examples
///
/// ```
/// use omega_cognitive_kernel::{
///     api::{ClosedLoopKernel, ClosedLoopSession},
///     persist::MemoryStateStore,
///     Kernel, KernelConfig,
/// };
///
/// fn main() -> omega_cognitive_kernel::Result<()> {
///     let config = KernelConfig::default();
///     let kernel = Kernel::open_with_store(Box::new(MemoryStateStore::new()))?;
///     let mut session = ClosedLoopSession::from_kernel(kernel, &config);
///     assert!(session.switches().l0);
///
///     let directive = session.step_internal().expect("internal step succeeds");
///     assert!(directive.step_id > 0);
///     assert!(directive.keep_steady);
///     Ok(())
/// }
/// ```
pub struct ClosedLoopSession<
    O = MultiModalObserver,
    D = ConstrainedDecisionMaker,
    E = SandboxedExecutor,
> where
    O: Observer,
    D: crate::l0::decision::DecisionMaker,
    E: Executor,
{
    /// Kernel instance managed by this session.
    pub kernel: Kernel<O, D, E>,
    switches: LayerSwitches,
    cooldown: CooldownTracker,
    shadow_mode: bool,
    error_threshold: f64,
    max_risk: f64,
    default_goal: String,
    last_external_step_id: Option<u64>,
    last_checkpoint_id: Option<String>,
    last_checkpoint_uuid: Option<String>,
    policy_schema: Option<PolicySchema>,
    current_params: Option<BTreeMap<String, f64>>,
    last_checkpoint_params: Option<BTreeMap<String, f64>>,
    config: KernelConfig,
    external_replays: BTreeMap<u64, journal::ExternalReplay>,
    external_journal_pending: bool,
}

#[derive(Debug, Clone, Serialize)]
struct ExternalRequestContext<'a> {
    config: &'a KernelConfig,
    switches: LayerSwitches,
    checkpointing: bool,
}

fn external_context_digest<O, D, E>(
    session: &ClosedLoopSession<O, D, E>,
) -> Result<String, OmegaError>
where
    O: Observer,
    D: crate::l0::decision::DecisionMaker,
    E: Executor,
{
    let context = ExternalRequestContext {
        config: &session.config,
        switches: session.switches,
        checkpointing: session.kernel.autosave && session.kernel.auto_checkpoint_on_patch,
    };
    journal::digest("context", 0, &context)
        .map_err(|error| OmegaError::Config(format!("external settings: {error}")))
}

impl<O, D, E> ClosedLoopSession<O, D, E>
where
    O: Observer,
    D: crate::l0::decision::DecisionMaker,
    E: Executor,
{
    /// Creates a session from a kernel and configuration, restoring saved loop state when present.
    pub fn from_kernel(kernel: Kernel<O, D, E>, config: &KernelConfig) -> Self {
        let (
            cooldown,
            last_external_step_id,
            last_checkpoint_id,
            last_checkpoint_uuid,
            mut current_params,
            last_checkpoint_params,
        ) = if let Some(ref ext) = kernel.external_loop_state {
            (
                ext.cooldown.clone(),
                ext.last_external_step_id,
                ext.last_checkpoint_id.clone(),
                ext.last_checkpoint_uuid.clone(),
                ext.current_params.clone(),
                ext.last_checkpoint_params.clone(),
            )
        } else {
            (
                CooldownTracker::new(config.min_steps_between_patches),
                None,
                None,
                None,
                None,
                None,
            )
        };
        if current_params.is_none() {
            if let Some(ref schema) = config.policy_schema {
                current_params = Some(schema.initial_values());
            }
        }
        Self {
            kernel,
            switches: config.effective_switches(),
            cooldown,
            shadow_mode: config.l1_shadow_mode,
            error_threshold: config.error_threshold,
            max_risk: config.max_risk,
            default_goal: config
                .default_goal
                .clone()
                .unwrap_or_else(|| String::from("closed_loop_step")),
            last_external_step_id,
            last_checkpoint_id,
            last_checkpoint_uuid,
            policy_schema: config.policy_schema.clone(),
            current_params,
            last_checkpoint_params,
            config: config.clone(),
            external_replays: BTreeMap::new(),
            external_journal_pending: false,
        }
    }

    /// Returns the cooldown tracker used to limit consecutive policy updates.
    pub fn cooldown(&self) -> &CooldownTracker {
        &self.cooldown
    }

    fn prepare_external_step(
        &mut self,
        telemetry: &StepTelemetry,
    ) -> Result<Option<ControlDirective>, OmegaError> {
        if !(self.error_threshold.is_finite()
            && self.max_risk.is_finite()
            && (0.0..=1.0).contains(&self.error_threshold)
            && self.max_risk >= 0.0)
        {
            return Err(OmegaError::Config(String::from(
                "external error_threshold must be in [0, 1] and max_risk must be finite and non-negative",
            )));
        }
        if let Some(ref schema) = self.policy_schema {
            schema
                .validate()
                .map_err(|error| OmegaError::Config(String::from(error)))?;
        }
        if !telemetry.prediction_error.is_finite()
            || !telemetry.observed_risk.is_finite()
            || telemetry
                .signal_window
                .iter()
                .any(|sample| !sample.is_finite())
        {
            return Err(OmegaError::Config(format!(
                "external step {} contains non-finite telemetry; no learning or control update was performed",
                telemetry.step_id
            )));
        }
        let request_digest = journal::digest("telemetry", telemetry.step_id, telemetry)
            .map_err(|error| OmegaError::Config(format!("external telemetry: {error}")))?;
        let context_digest = external_context_digest(self)?;
        if let Some(replay) = self.external_replays.get(&telemetry.step_id) {
            return journal::validate_replay(replay, &request_digest, &context_digest)
                .map(|()| Some(replay.directive.clone()));
        }

        let state_path = self.kernel.state_path.clone();
        if self.kernel.autosave {
            let (replay, ready) = journal::recover(
                &state_path,
                telemetry.step_id,
                &request_digest,
                &context_digest,
            )?;
            if let Some(replay) = replay {
                if !self.external_audit_matches(
                    telemetry.step_id,
                    telemetry.prediction_error,
                    telemetry.observed_risk,
                    &replay.directive,
                )? {
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "external step {} has a durable response but no matching audit event",
                        telemetry.step_id
                    )));
                }
                if ready {
                    journal::finish_recovery(&state_path, telemetry.step_id, &replay)?;
                }
                self.external_replays
                    .insert(telemetry.step_id, replay.clone());
                return Ok(Some(replay.directive));
            }
            if self.external_journal_pending {
                return Err(OmegaError::ExternalStepCommitIncomplete {
                    step_id: telemetry.step_id,
                    stage: String::from(
                        "a previous attempt was prepared but not committed; retry its original step ID",
                    ),
                });
            }
            if let Some(snapshot) = FileStateStore::new(&state_path).load_snapshot()? {
                self.kernel.apply_snapshot(snapshot);
                self.restore_external_loop();
            }
            let previous = self.kernel.persistence_snapshot();
            let mut prepared = journal::ExternalCommitRecord::prepared(
                telemetry.step_id,
                request_digest.clone(),
                context_digest.clone(),
                &previous,
            )?;
            prepared.set_previous_snapshot_exists(state_path.exists());
            journal::append(&state_path, &prepared)?;
            self.external_journal_pending = true;
        }
        if self
            .last_external_step_id
            .is_some_and(|previous| telemetry.step_id <= previous)
        {
            return Err(OmegaError::ExecutionBlocked(format!(
                "external step ID {} has no durable replay record; reconcile the original request",
                telemetry.step_id
            )));
        }
        Ok(None)
    }

    fn restore_external_loop(&mut self) {
        if let Some(ref ext) = self.kernel.external_loop_state {
            self.last_external_step_id = ext.last_external_step_id;
            self.last_checkpoint_id = ext.last_checkpoint_id.clone();
            self.last_checkpoint_uuid = ext.last_checkpoint_uuid.clone();
            self.cooldown = ext.cooldown.clone();
            self.current_params = ext.current_params.clone();
            self.last_checkpoint_params = ext.last_checkpoint_params.clone();
        }
    }

    fn external_audit_matches(
        &self,
        step_id: u64,
        prediction_error: f64,
        observed_risk: f64,
        directive: &ControlDirective,
    ) -> Result<bool, OmegaError> {
        Ok(AuditLog::beside_state(&self.kernel.state_path)
            .read_all()?
            .iter()
            .any(|entry| {
                matches!(
                    &entry.event,
                    AuditEvent::ExternalStep {
                        step_id: event_step,
                        prediction_error: event_error,
                        observed_risk: event_risk,
                        l1_gate,
                        keep_steady,
                        patch_id,
                    } if *event_step == step_id
                        && event_error.to_bits() == prediction_error.to_bits()
                        && event_risk.to_bits() == observed_risk.to_bits()
                        && l1_gate == &format!("{:?}", directive.l1_gate)
                        && *keep_steady == directive.keep_steady
                        && patch_id == &directive.rule_patch.as_ref().map(|patch| patch.patch_id.clone())
                )
            }))
    }

    fn persist_external_step(
        &mut self,
        request_digest: String,
        context_digest: String,
        directive: ControlDirective,
    ) -> Result<(), OmegaError> {
        let step_id = directive.step_id;
        let replay = journal::ExternalReplay {
            request_digest: request_digest.clone(),
            context_digest: context_digest.clone(),
            directive: directive.clone(),
        };
        let state_path = self.kernel.state_path.clone();
        let snapshot = self.kernel.persistence_snapshot();
        journal::append(
            &state_path,
            &journal::ExternalCommitRecord::responded(
                step_id,
                request_digest,
                context_digest,
                replay.clone(),
                &snapshot,
            )?,
        )?;
        if let Err(error) = self.kernel.save() {
            return Err(OmegaError::ExternalStepCommitIncomplete {
                step_id,
                stage: format!("snapshot save: {error}"),
            });
        }
        journal::append(
            &state_path,
            &journal::ExternalCommitRecord::marker(
                step_id,
                &replay,
                journal::ExternalCommitStatus::SnapshotCommitted,
            ),
        )?;
        journal::append(
            &state_path,
            &journal::ExternalCommitRecord::marker(
                step_id,
                &replay,
                journal::ExternalCommitStatus::Committed,
            ),
        )
        .map_err(|error| OmegaError::ExternalStepCommitIncomplete {
            step_id,
            stage: format!("final commit marker: {error}"),
        })?;
        self.external_journal_pending = false;
        self.external_replays.insert(step_id, replay);
        while self.external_replays.len() > 1024 {
            if let Some(first) = self.external_replays.keys().next().copied() {
                self.external_replays.remove(&first);
            }
        }
        Ok(())
    }
}

impl<O, D, E> ClosedLoopKernel for ClosedLoopSession<O, D, E>
where
    O: Observer,
    D: crate::l0::decision::DecisionMaker,
    E: Executor,
{
    type Error = OmegaError;

    fn switches(&self) -> LayerSwitches {
        self.switches
    }

    fn step_internal(&mut self) -> std::result::Result<ControlDirective, Self::Error> {
        let mode = self
            .switches
            .validate()
            .map_err(|e| OmegaError::Config(String::from(e)))?;
        if mode != LoopMode::InternalWorld {
            return Err(OmegaError::Config(String::from(
                "step_internal requires L0 to be enabled in LayerSwitches",
            )));
        }

        let res = self.kernel.inner.run_once(&self.default_goal)?;
        let l1_gate = resolve_l1_gate(self.switches, res.l1_blocked_by_l2, self.shadow_mode);
        let l2_prior = if self.switches.l2 {
            Some(build_l2_prior(
                &res.l2,
                res.l1_blocked_by_l2,
                self.kernel.inner.l2.enabled,
            ))
        } else {
            None
        };

        Ok(ControlDirective {
            step_id: self.kernel.inner.total_steps,
            l1_gate,
            keep_steady: l1_gate != L1RuntimeGate::Active,
            rule_patch: None,
            l2_prior,
            rollback_to_checkpoint: None,
            checkpoint_uuid: None,
            rollback_checkpoint_uuid: None,
            active_params: self.current_params.clone(),
        })
    }

    fn step_external(
        &mut self,
        telemetry: StepTelemetry,
    ) -> std::result::Result<ControlDirective, Self::Error> {
        let mode = self
            .switches
            .validate()
            .map_err(|e| OmegaError::Config(String::from(e)))?;
        if mode != LoopMode::ExternalTelemetry {
            return Err(OmegaError::Config(String::from(
                "step_external requires L0 to be disabled in LayerSwitches",
            )));
        }

        // Custom StateStore implementations persist snapshots only; they do not
        // provide durable audit/checkpoint storage. Fail before mutating the loop.
        if self.kernel.has_custom_state_store() {
            return Err(OmegaError::Config(String::from(
                "external telemetry requires file-backed audit and checkpoint storage; custom StateStore is unsupported",
            )));
        }

        let _state_guard =
            crate::safety::StorageLock::acquire(self.kernel.state_path.with_extension("lock"))?;
        let request_digest = journal::digest("telemetry", telemetry.step_id, &telemetry)
            .map_err(|error| OmegaError::Config(format!("external telemetry: {error}")))?;
        let context_digest = external_context_digest(self)?;
        if let Some(directive) = self.prepare_external_step(&telemetry)? {
            return Ok(directive);
        }
        self.last_external_step_id = Some(telemetry.step_id);
        self.cooldown.tick();

        let mut rollback_to_checkpoint = None;
        let mut rollback_checkpoint_uuid = None;
        match telemetry.last_outcome {
            Some(ExternalOutcome::AcceptedAndImproved) => {
                self.cooldown.record_improved();
                if self.switches.l2 {
                    let reward = (1.0 - telemetry.prediction_error).clamp(0.0, 1.0);
                    self.kernel.observe_l2_feedback(
                        reward,
                        telemetry.prediction_error,
                        false,
                        0.2,
                        [0.5, 0.5],
                    );
                }
            }
            Some(ExternalOutcome::Degraded) => {
                self.cooldown.record_rollback();
                rollback_to_checkpoint = self.last_checkpoint_id.clone();
                if let Some(ref prev_params) = self.last_checkpoint_params {
                    self.current_params = Some(prev_params.clone());
                }
                rollback_checkpoint_uuid = self.last_checkpoint_uuid.clone();
                if self.switches.l2 {
                    self.kernel.observe_l2_feedback(
                        0.0,
                        telemetry.prediction_error,
                        true,
                        -0.35,
                        [0.5, 0.5],
                    );
                }
            }
            Some(ExternalOutcome::TimeoutOrSkipped) | None => {}
        }

        let (blocked_by_l2, l2_prior) = if self.switches.l2 {
            let l2_res = self.kernel.inner.step_l2_from_telemetry(
                telemetry.step_id,
                telemetry.prediction_error,
                &self.default_goal,
            )?;
            let spectral_regime = l2_res
                .spectral_output
                .is_some_and(|output| output.regime_detected);
            let blocked = l2_res.in_fixed_point
                || l2_res.lyapunov_veto
                || spectral_regime
                || telemetry.prediction_error < self.error_threshold;
            let prior = build_l2_prior(&l2_res, blocked, blocked);
            (blocked, Some(prior))
        } else {
            (false, None)
        };
        let l1_gate = resolve_l1_gate(self.switches, blocked_by_l2, self.shadow_mode);

        let can_emit_patch = matches!(l1_gate, L1RuntimeGate::Active | L1RuntimeGate::ShadowOnly)
            && self.cooldown.can_patch(
                telemetry.prediction_error,
                self.error_threshold,
                telemetry.observed_risk,
                self.max_risk,
            );
        let mut created_checkpoint_uuid = None;
        let rule_patch = if can_emit_patch {
            if l1_gate == L1RuntimeGate::Active {
                self.cooldown.mark_patched();
                self.last_checkpoint_id = Some(format!("ckpt-{}", telemetry.step_id));
                if self.kernel.autosave && self.kernel.auto_checkpoint_on_patch {
                    let meta = self
                        .kernel
                        .checkpoint(&format!("external-step-{}", telemetry.step_id))?;
                    let id_str = meta.id.to_string();
                    created_checkpoint_uuid = Some(id_str.clone());
                    self.last_checkpoint_uuid = Some(id_str);
                }
            }
            let param_updates = if let Some(ref schema) = self.policy_schema {
                if schema.validate().is_ok() {
                    let excess = ((telemetry.prediction_error - self.error_threshold)
                        / (1.0 - self.error_threshold).max(1e-6))
                    .clamp(0.1, 1.0);
                    let damping = l2_step_damping(l2_prior.as_ref());
                    let base_params = self
                        .current_params
                        .clone()
                        .unwrap_or_else(|| schema.initial_values());
                    let mut next_params = base_params.clone();
                    let mut updates = Vec::with_capacity(schema.params.len());
                    for spec in &schema.params {
                        let old_val = base_params.get(&spec.name).copied().unwrap_or(spec.initial);
                        let sign = match spec.direction {
                            PatchDirection::IncreaseOnError => 1.0,
                            PatchDirection::DecreaseOnError => -1.0,
                        };
                        let new_val = (old_val + sign * spec.max_step * excess * damping)
                            .clamp(spec.min, spec.max);
                        next_params.insert(spec.name.clone(), new_val);
                        updates.push(ParamPatch {
                            name: spec.name.clone(),
                            old_value: old_val,
                            new_value: new_val,
                            delta: new_val - old_val,
                        });
                    }
                    if l1_gate == L1RuntimeGate::Active {
                        self.last_checkpoint_params = Some(base_params);
                        self.current_params = Some(next_params);
                    }
                    updates
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
            Some(RulePatchPayload {
                patch_id: format!("patch-{}", telemetry.step_id),
                shadow_only: l1_gate == L1RuntimeGate::ShadowOnly,
                target_rule: String::from("external_policy_weight"),
                delta_weight: -telemetry.prediction_error * 0.1,
                param_updates,
            })
        } else {
            None
        };
        let audit = AuditLog::beside_state(&self.kernel.state_path);
        if let Some(ref ckpt_id) = rollback_to_checkpoint {
            audit.append_with_privacy_and_max_bytes(
                AuditEvent::ExternalRollback {
                    step_id: telemetry.step_id,
                    checkpoint_id: ckpt_id.clone(),
                    consecutive_rollbacks: self.cooldown.consecutive_rollbacks(),
                    next_cooldown: self.cooldown.current_cooldown(),
                },
                self.kernel.redact_user_content,
                self.kernel.audit_max_bytes,
            )?;
        }
        audit.append_with_privacy_and_max_bytes(
            AuditEvent::ExternalStep {
                step_id: telemetry.step_id,
                prediction_error: telemetry.prediction_error,
                observed_risk: telemetry.observed_risk,
                l1_gate: format!("{l1_gate:?}"),
                keep_steady: rule_patch.is_none(),
                patch_id: rule_patch.as_ref().map(|p| p.patch_id.clone()),
            },
            self.kernel.redact_user_content,
            self.kernel.audit_max_bytes,
        )?;
        self.kernel.external_loop_state = Some(ExternalLoopState {
            last_external_step_id: self.last_external_step_id,
            cooldown: self.cooldown.clone(),
            last_checkpoint_id: self.last_checkpoint_id.clone(),
            last_checkpoint_uuid: self.last_checkpoint_uuid.clone(),
            current_params: self.current_params.clone(),
            last_checkpoint_params: self.last_checkpoint_params.clone(),
        });
        let directive = ControlDirective {
            step_id: telemetry.step_id,
            l1_gate,
            keep_steady: rule_patch.is_none(),
            rule_patch,
            l2_prior,
            rollback_to_checkpoint,
            checkpoint_uuid: created_checkpoint_uuid,
            rollback_checkpoint_uuid,
            active_params: self.current_params.clone(),
        };
        if self.kernel.autosave {
            self.persist_external_step(request_digest, context_digest, directive.clone())?;
        } else {
            self.external_replays.insert(
                telemetry.step_id,
                journal::ExternalReplay {
                    request_digest,
                    context_digest,
                    directive: directive.clone(),
                },
            );
        }

        Ok(directive)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
/// Identifies a supported loop benchmark scenario.
pub enum LoopBenchmarkScenario {
    /// Variant representing steady.
    Steady,
    /// Variant representing shift.
    Shift,
    /// Variant representing noisy.
    Noisy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
/// Data structure representing loop preset benchmark row.
pub struct LoopPresetBenchmarkRow {
    /// Preset for this value.
    pub preset: String,
    /// Mode for this value.
    pub mode: String,
    /// Number of steps completed by the run.
    pub steps: u32,
    /// Mean error for this value.
    pub mean_error: f64,
    /// Patches emitted for this value.
    pub patches_emitted: u32,
    /// Rollbacks for this value.
    pub rollbacks: u32,
    /// Number of steady.
    pub steady_steps: u32,
    /// Average step us.
    pub avg_step_us: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
/// Report of loop matrix benchmark.
pub struct LoopMatrixBenchmarkReport {
    /// Scenario for this value.
    pub scenario: LoopBenchmarkScenario,
    /// Steps per preset for this value.
    pub steps_per_preset: u32,
    /// Collection of rows.
    pub rows: Vec<LoopPresetBenchmarkRow>,
}

fn scenario_telemetry(scenario: LoopBenchmarkScenario, step: u32, total: u32) -> StepTelemetry {
    let idx = step as f64;
    let third = (total / 3).max(1);
    let (err, risk, outcome) = match scenario {
        LoopBenchmarkScenario::Steady => (0.06 + 0.02 * (idx * 0.5).sin().abs(), 0.10, None),
        LoopBenchmarkScenario::Shift => {
            if step <= third {
                (0.08, 0.10, None)
            } else if step <= third.saturating_mul(2) {
                let out = match step.cmp(&(third + 2)) {
                    std::cmp::Ordering::Less => None,
                    std::cmp::Ordering::Equal => Some(ExternalOutcome::Degraded),
                    std::cmp::Ordering::Greater => Some(ExternalOutcome::AcceptedAndImproved),
                };
                (0.62, 0.22, out)
            } else {
                (0.12, 0.12, Some(ExternalOutcome::AcceptedAndImproved))
            }
        }
        LoopBenchmarkScenario::Noisy => {
            let err = if step.is_multiple_of(2) { 0.68 } else { 0.24 };
            let risk = if step.is_multiple_of(5) { 0.80 } else { 0.25 };
            let out = if step > 1 && step.is_multiple_of(3) {
                Some(ExternalOutcome::Degraded)
            } else {
                None
            };
            (err, risk, out)
        }
    };
    StepTelemetry {
        step_id: u64::from(step),
        prediction_error: err,
        observed_risk: risk,
        signal_window: vec![err],
        last_outcome: outcome,
    }
}

/// Runs run closed loop matrix benchmark and returns its result.
pub fn run_closed_loop_matrix_benchmark(
    scenario: LoopBenchmarkScenario,
    steps: u32,
) -> LoopMatrixBenchmarkReport {
    let steps_clamped = steps.max(1);
    let presets = [
        ("deterministic", LoopPreset::Deterministic),
        ("hot_patcher", LoopPreset::HotPatcher),
        ("meta_guard", LoopPreset::MetaGuard),
        ("fast_adapt", LoopPreset::FastAdapt),
        ("steady_prior", LoopPreset::SteadyPrior),
        ("control_plane", LoopPreset::ControlPlane),
        ("full_kernel", LoopPreset::FullKernel),
    ];

    let base_dir = std::env::temp_dir().join(format!(
        "omega-bench-loops-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::create_dir_all(&base_dir);

    let mut rows = Vec::with_capacity(presets.len());
    for (name, preset) in presets {
        let cfg = KernelConfig::default().with_loop_preset(preset);
        let mode = cfg
            .effective_switches()
            .validate()
            .unwrap_or(LoopMode::InternalWorld);
        let state_path = base_dir.join(format!("{name}.json"));
        let mut kernel = DefaultKernel::with_state_path(state_path);
        kernel.autosave = false;
        kernel.dump_trajectory = false;
        let mut session = ClosedLoopSession::from_kernel(kernel, &cfg);

        let start = std::time::Instant::now();
        let mut err_sum = 0.0;
        let mut patches_emitted = 0u32;
        let mut rollbacks = 0u32;
        let mut steady_steps = 0u32;

        for step in 1..=steps_clamped {
            let directive = match mode {
                LoopMode::InternalWorld => {
                    let res = session.step_internal();
                    err_sum += session.kernel.inner.l0.memory.cas.avg_prediction_error;
                    res.ok()
                }
                LoopMode::ExternalTelemetry => {
                    let tel = scenario_telemetry(scenario, step, steps_clamped);
                    err_sum += tel.prediction_error;
                    session.step_external(tel).ok()
                }
            };
            if let Some(d) = directive {
                if d.rule_patch.is_some() {
                    patches_emitted += 1;
                }
                if d.rollback_to_checkpoint.is_some() {
                    rollbacks += 1;
                }
                if d.keep_steady {
                    steady_steps += 1;
                }
            }
        }

        let elapsed_us = start.elapsed().as_secs_f64() * 1_000_000.0;
        rows.push(LoopPresetBenchmarkRow {
            preset: String::from(name),
            mode: match mode {
                LoopMode::InternalWorld => String::from("internal"),
                LoopMode::ExternalTelemetry => String::from("external"),
            },
            steps: steps_clamped,
            mean_error: err_sum / f64::from(steps_clamped),
            patches_emitted,
            rollbacks,
            steady_steps,
            avg_step_us: elapsed_us / f64::from(steps_clamped),
        });
    }

    let _ = std::fs::remove_dir_all(&base_dir);
    LoopMatrixBenchmarkReport {
        scenario,
        steps_per_preset: steps_clamped,
        rows,
    }
}
