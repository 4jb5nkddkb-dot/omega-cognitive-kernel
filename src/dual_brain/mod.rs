//! `no_std + alloc` Dual-Brain Computer Use routing protocol (`v3.3.0` Phase 1).
//!
//! Coordinates a low-latency local small model (`FastActor`, System 1) with a
//! high-reasoning planner (`SlowPlanner`, System 2) behind the deterministic
//! `Shan -> NotShan -> ShanAgain` state machine (`AttributionTracker`), a
//! four-tier desktop risk matrix (`ActionRiskTier`), post-action state verification,
//! and a fail-closed kill switch.

mod macros;
mod types;

pub use macros::{
    AlayaMacroSnapshot, AlayaMacroStore, AnchoredMacro, ALAYA_MACRO_SNAPSHOT_SCHEMA_VERSION,
};
pub use types::{
    detect_action_corruption, ActionRiskTier, ActionVerification, ActorTier, ComputerAction,
    FastActor, FastProposal, RouteDecision, ScreenAnchor, SlowPlan, SlowPlanner, ACTION_RISK_INPUT,
};

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use crate::introspect::{EntropyReport, EntropyWatchdog};
use crate::l0::{
    AttributionSnapshot, AttributionTracker, AttributionTrackerConfig, HealthRegime, WitnessReceipt,
};

const ENTROPY_WINDOW_CAP: usize = 8;
const ENTROPY_MIN_SAMPLES: usize = 4;

/// Configuration for [`DualBrainRouter`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DualBrainConfig {
    /// Minimum [`FastProposal::confidence`] required to execute on the fast path.
    pub fast_confidence_threshold: f64,
    /// Whether mutating actions that produce no state change are treated as a drift wall hit.
    pub require_state_change_for_mutating: bool,
    /// Underlying `Shan -> NotShan -> ShanAgain` attribution tracker configuration.
    pub attribution: AttributionTrackerConfig,
}

impl Default for DualBrainConfig {
    fn default() -> Self {
        Self {
            fast_confidence_threshold: 0.75,
            require_state_change_for_mutating: true,
            attribution: AttributionTrackerConfig::default(),
        }
    }
}

/// Operational counters exported by [`DualBrainRouter`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DualBrainStats {
    /// Current cognitive regime (`Shan`, `NotShan`, or `ShanAgain`).
    pub regime: HealthRegime,
    /// Whether the fail-closed kill switch is currently engaged.
    pub halted: bool,
    /// Total actions dispatched directly on the fast path.
    pub fast_steps: u64,
    /// Total escalations handed off to the slow planner.
    pub slow_escalations: u64,
    /// Total destructive actions blocked for missing HITL approval token.
    pub approvals_blocked: u64,
    /// Total completed `NotShan -> ShanAgain` witness cycles.
    pub witness_cycles: u32,
}

/// Deterministic dual-brain arbitrator gating [`FastActor`] and [`SlowPlanner`].
#[derive(Debug, Clone)]
pub struct DualBrainRouter {
    config: DualBrainConfig,
    tracker: AttributionTracker,
    entropy_watchdog: EntropyWatchdog,
    recent_fast_actions: Vec<String>,
    halted_reason: Option<String>,
    fast_steps: u64,
    slow_escalations: u64,
    approvals_blocked: u64,
    witness_history: Vec<WitnessReceipt>,
}

impl Default for DualBrainRouter {
    fn default() -> Self {
        Self::new(DualBrainConfig::default())
    }
}

impl DualBrainRouter {
    /// Creates a new router starting in [`HealthRegime::Shan`].
    pub fn new(config: DualBrainConfig) -> Self {
        let tracker = AttributionTracker::new(config.attribution.clone());
        Self {
            config,
            tracker,
            entropy_watchdog: EntropyWatchdog::default(),
            recent_fast_actions: Vec::new(),
            halted_reason: None,
            fast_steps: 0,
            slow_escalations: 0,
            approvals_blocked: 0,
            witness_history: Vec::new(),
        }
    }

    /// Engages the fail-closed kill switch, immediately halting all future routing.
    pub fn engage_kill_switch(&mut self, reason: impl Into<String>) {
        self.halted_reason = Some(reason.into());
    }

    /// Clears the kill switch after explicit operator intervention.
    pub fn clear_kill_switch(&mut self) {
        self.halted_reason = None;
    }

    /// Returns `true` if the kill switch is currently engaged.
    pub fn is_halted(&self) -> bool {
        self.halted_reason.is_some()
    }

    /// Returns the active [`HealthRegime`].
    pub fn regime(&self) -> HealthRegime {
        self.tracker.regime()
    }

    /// Returns the append-only [`WitnessReceipt`] history collected across `ShanAgain` cycles.
    pub fn witness_history(&self) -> &[WitnessReceipt] {
        &self.witness_history
    }

    /// Inspects the Shannon entropy of the sliding window of recent fast actions.
    ///
    /// Returns `None` until at least `4` fast actions have been observed.
    pub fn action_entropy_report(&self) -> Option<EntropyReport> {
        if self.recent_fast_actions.len() < ENTROPY_MIN_SAMPLES {
            return None;
        }
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for key in &self.recent_fast_actions {
            *counts.entry(key.as_str()).or_insert(0) += 1;
        }
        let probs: Vec<f64> = counts.values().map(|&c| c as f64).collect();
        Some(self.entropy_watchdog.inspect(&probs))
    }

    fn record_fast_action_key(&mut self, action: &ComputerAction) {
        let key = format!("{}:{}", action.name, action.target);
        if self.recent_fast_actions.len() >= ENTROPY_WINDOW_CAP {
            self.recent_fast_actions.remove(0);
        }
        self.recent_fast_actions.push(key);
    }

    /// Returns current operational counters.
    pub fn stats(&self) -> DualBrainStats {
        DualBrainStats {
            regime: self.tracker.regime(),
            halted: self.is_halted(),
            fast_steps: self.fast_steps,
            slow_escalations: self.slow_escalations,
            approvals_blocked: self.approvals_blocked,
            witness_cycles: self.tracker.witness_cycles(),
        }
    }

    /// Evaluates a [`FastProposal`] against kill switch, risk tier, regime, and confidence bounds.
    pub fn route_fast_proposal(
        &mut self,
        anchor: &ScreenAnchor,
        proposal: FastProposal,
    ) -> RouteDecision {
        if let Some(ref reason) = self.halted_reason {
            return RouteDecision::Halted {
                reason: reason.clone(),
            };
        }

        if let Some(marker) = detect_action_corruption(&proposal.action) {
            self.slow_escalations = self.slow_escalations.saturating_add(1);
            self.tracker.record_wall_hit("corrupted_action_payload");
            self.tracker.observe_metrics(1.0, 1.0, false);
            return RouteDecision::EscalateSlow {
                reason: format!(
                    "fast action payload contains channel-corruption or placeholder marker '{marker}'"
                ),
                regime: self.tracker.regime(),
                anchor: anchor.clone(),
            };
        }

        if self.tracker.regime() == HealthRegime::NotShan {
            self.slow_escalations = self.slow_escalations.saturating_add(1);
            return RouteDecision::EscalateSlow {
                reason: "router in not_shan regime; escalating to slow planner".to_string(),
                regime: HealthRegime::NotShan,
                anchor: anchor.clone(),
            };
        }

        if proposal.action.risk_tier == ActionRiskTier::Destructive
            && proposal
                .action
                .approval_token
                .as_deref()
                .unwrap_or("")
                .trim()
                .is_empty()
        {
            self.approvals_blocked = self.approvals_blocked.saturating_add(1);
            self.tracker
                .record_wall_hit("destructive_requires_approval");
            return RouteDecision::RequireApproval {
                reason: "destructive desktop action requires explicit HITL approval token"
                    .to_string(),
                action: proposal.action,
            };
        }

        if !proposal.confidence.is_finite() {
            self.slow_escalations = self.slow_escalations.saturating_add(1);
            self.tracker.record_wall_hit("non_finite_fast_confidence");
            self.tracker.observe_metrics(1.0, 1.0, false);
            return RouteDecision::EscalateSlow {
                reason: "fast actor emitted non-finite confidence".to_string(),
                regime: self.tracker.regime(),
                anchor: anchor.clone(),
            };
        }

        if proposal.confidence < self.config.fast_confidence_threshold {
            self.slow_escalations = self.slow_escalations.saturating_add(1);
            return RouteDecision::EscalateSlow {
                reason: "fast actor confidence below threshold".to_string(),
                regime: self.tracker.regime(),
                anchor: anchor.clone(),
            };
        }

        self.record_fast_action_key(&proposal.action);
        if let Some(report) = self.action_entropy_report() {
            if report.dead_loop_detected {
                self.slow_escalations = self.slow_escalations.saturating_add(1);
                self.tracker
                    .record_wall_hit("fast_action_entropy_dead_loop");
                return RouteDecision::EscalateSlow {
                    reason: format!(
                        "fast-action entropy dead-loop detected (H={:.3} bits); escalating to slow planner",
                        report.shannon_entropy
                    ),
                    regime: self.tracker.regime(),
                    anchor: anchor.clone(),
                };
            }
        }

        self.fast_steps = self.fast_steps.saturating_add(1);
        RouteDecision::ExecuteFast {
            action: proposal.action,
            regime: self.tracker.regime(),
        }
    }

    /// Evaluates a [`SlowPlan`] (System 2 recovery) while preserving the same fail-closed
    /// kill switch and destructive HITL approval wall.
    pub fn apply_slow_plan(&mut self, plan: SlowPlan) -> RouteDecision {
        if let Some(ref reason) = self.halted_reason {
            return RouteDecision::Halted {
                reason: reason.clone(),
            };
        }

        if let Some(marker) = detect_action_corruption(&plan.action) {
            self.approvals_blocked = self.approvals_blocked.saturating_add(1);
            self.tracker
                .record_wall_hit("corrupted_slow_action_payload");
            return RouteDecision::RequireApproval {
                reason: format!(
                    "slow-planned action contains channel-corruption or placeholder marker '{marker}'"
                ),
                action: plan.action,
            };
        }

        if plan.action.risk_tier == ActionRiskTier::Destructive
            && plan
                .action
                .approval_token
                .as_deref()
                .unwrap_or("")
                .trim()
                .is_empty()
        {
            self.approvals_blocked = self.approvals_blocked.saturating_add(1);
            self.tracker
                .record_wall_hit("destructive_requires_approval");
            return RouteDecision::RequireApproval {
                reason:
                    "destructive slow-planned action still requires explicit HITL approval token"
                        .to_string(),
                action: plan.action,
            };
        }

        self.tracker
            .mark_calibrated(plan.calibration_note, plan.verified);
        self.recent_fast_actions.clear();
        RouteDecision::ExecuteSlow {
            action: plan.action,
            regime: self.tracker.regime(),
        }
    }

    /// Records post-action verification telemetry and advances `Shan -> NotShan -> ShanAgain`.
    pub fn record_verification(
        &mut self,
        action: &ComputerAction,
        ver: &ActionVerification,
    ) -> AttributionSnapshot {
        self.tracker.set_anchor_hash(ver.after_hash.clone());

        let confident_sensor = ver.sensor_confidence.is_finite()
            && ver.sensor_confidence >= self.tracker.config().min_sensor_confidence;
        let drift_detected = confident_sensor
            && (!ver.matched_expected
                || (self.config.require_state_change_for_mutating
                    && action.risk_tier.is_mutating()
                    && !ver.state_changed));

        let effective_error = if drift_detected {
            self.tracker.record_wall_hit("post_action_state_mismatch");
            let threshold_floor = self.tracker.config().healthy_error_threshold + 0.25;
            if ver.error.is_finite() {
                ver.error.max(threshold_floor)
            } else {
                ver.error
            }
        } else {
            ver.error
        };

        let snap = self
            .tracker
            .observe_metrics(effective_error, ver.sensor_confidence, true);
        if let Some(ref receipt) = snap.witness_receipt {
            self.witness_history.push(receipt.clone());
        }
        snap
    }
}

#[cfg(test)]
mod tests;
