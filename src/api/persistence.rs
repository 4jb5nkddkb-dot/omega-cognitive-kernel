//! Status/metrics inspection, snapshot serialization, state-store persistence, checkpoints, and audit queries.

#[allow(unused_imports)]
use crate::prelude::*;

use super::metrics::KernelMetricsSnapshot;
use super::{Kernel, KernelStatus};
use crate::audit::AuditEvent;
use crate::checkpoint::CheckpointMeta;
use crate::error::Result;
use crate::l0::executor::Executor;
use crate::l0::observer::Observer;
use crate::persist::{FileStateStore, KernelSnapshot, StateStore, CURRENT_SCHEMA_VERSION};
use uuid::Uuid;

impl<O, D, E> Kernel<O, D, E>
where
    O: Observer,
    D: crate::l0::decision::DecisionMaker,
    E: Executor,
{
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

    pub(super) fn persistence_snapshot(&self) -> KernelSnapshot {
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
}
