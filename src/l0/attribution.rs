//! Deterministic `no_std + alloc` error attribution and consecutive good/bad streak tracker.
//!
//! Classifies L0 trajectories into `Sensor`, `Model`, `Input`, or `None` attribution and
//! maintains a hysteresis-backed `Shan` / `NotShan` health regime so transient single-step
//! noise does not immediately trigger regime oscillation.

use crate::types::Trajectory;
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

/// Attributed root cause of an L0 trajectory's prediction error or gate escalation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorAttribution {
    /// Trajectory is within healthy error and confidence bounds.
    None,
    /// Observations are missing or below `min_sensor_confidence`.
    Sensor,
    /// Observations are confident, but prediction error / residual exceeds `healthy_error_threshold`.
    Model,
    /// Non-finite telemetry, missing/unchecked actions, or pre-execute escalation.
    Input,
}

/// Three-stage cognitive health regime with hysteresis (`Shan` -> `NotShan` -> `ShanAgain`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthRegime {
    /// Initial steady operating regime (prior-driven, before a verified wall encounter).
    Shan,
    /// Degraded/wall-encounter regime entered after `enter_not_shan_streak` consecutive unhealthy rounds.
    NotShan,
    /// Post-calibration steady regime entered after a substantive `NotShan` encounter is verified.
    ShanAgain,
}

impl HealthRegime {
    /// Returns `true` when operating in a steady regime (`Shan` or `ShanAgain`).
    pub const fn is_steady(self) -> bool {
        matches!(self, Self::Shan | Self::ShanAgain)
    }
}

/// Immutable witness receipt emitted whenever a substantive `NotShan` -> `ShanAgain` cycle closes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WitnessReceipt {
    /// 1-based count of completed `NotShan` -> `ShanAgain` witness cycles.
    pub cycle_id: u32,
    /// Optional external world/config anchor fingerprint proving the anchor itself stayed invariant.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub anchor_hash: String,
    /// Recorded guard or boundary hits observed during the `NotShan` episode.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wall_hits: Vec<String>,
    /// Distinct non-`None` error attributions observed during the `NotShan` episode.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attributions: Vec<ErrorAttribution>,
    /// Short note describing the verified calibration or alignment step.
    pub calibration_note: String,
    /// Regime entered upon issuing this receipt (always [`HealthRegime::ShanAgain`]).
    pub phase: HealthRegime,
}

/// Configuration for [`AttributionTracker`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttributionTrackerConfig {
    /// Minimum observation confidence required to treat sensor inputs as trustworthy.
    pub min_sensor_confidence: f64,
    /// Maximum prediction error considered healthy (`ErrorAttribution::None`).
    pub healthy_error_threshold: f64,
    /// Consecutive unhealthy steps required to transition from `Shan` to `NotShan`.
    pub enter_not_shan_streak: u32,
    /// Consecutive healthy steps required to recover from `NotShan` back to `Shan`.
    pub recover_shan_streak: u32,
}

impl Default for AttributionTrackerConfig {
    fn default() -> Self {
        Self {
            min_sensor_confidence: 0.50,
            healthy_error_threshold: 0.35,
            enter_not_shan_streak: 2,
            recover_shan_streak: 3,
        }
    }
}

/// Snapshot emitted for each trajectory evaluated by [`AttributionTracker`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttributionSnapshot {
    /// Attributed root cause for this step.
    pub attribution: ErrorAttribution,
    /// Current hysteresis-backed health regime after observing this step.
    pub regime: HealthRegime,
    /// Consecutive healthy steps observed up to and including this step.
    pub good_streak: u32,
    /// Consecutive unhealthy steps observed up to and including this step.
    pub bad_streak: u32,
    /// Maximum prediction error observed on this step (0.0 if empty).
    pub max_error: f64,
    /// Minimum observation confidence observed on this step (0.0 if empty).
    pub min_confidence: f64,
    /// Total completed `NotShan` -> `ShanAgain` witness cycles so far.
    #[serde(default)]
    pub witness_cycles: u32,
    /// Present only on the exact step that promotes `NotShan` -> `ShanAgain`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub witness_receipt: Option<WitnessReceipt>,
}

/// Pure `no_std` error attribution classifier and `Shan` / `NotShan` / `ShanAgain` state machine.
#[derive(Debug, Clone)]
pub struct AttributionTracker {
    config: AttributionTrackerConfig,
    regime: HealthRegime,
    prior_steady: HealthRegime,
    good_streak: u32,
    bad_streak: u32,
    witness_cycles: u32,
    anchor_hash: String,
    episode_wall_hits: Vec<String>,
    episode_attributions: Vec<ErrorAttribution>,
    calibration_note: Option<String>,
    calibration_verified: bool,
    last_witness: Option<WitnessReceipt>,
}

impl Default for AttributionTracker {
    fn default() -> Self {
        Self::new(AttributionTrackerConfig::default())
    }
}

impl AttributionTracker {
    /// Creates a new tracker starting in [`HealthRegime::Shan`].
    pub fn new(config: AttributionTrackerConfig) -> Self {
        Self {
            config,
            regime: HealthRegime::Shan,
            prior_steady: HealthRegime::Shan,
            good_streak: 0,
            bad_streak: 0,
            witness_cycles: 0,
            anchor_hash: String::new(),
            episode_wall_hits: Vec::new(),
            episode_attributions: Vec::new(),
            calibration_note: None,
            calibration_verified: false,
            last_witness: None,
        }
    }

    /// Returns the active [`HealthRegime`].
    pub fn regime(&self) -> HealthRegime {
        self.regime
    }

    /// Returns `true` when in a steady regime (`Shan` or `ShanAgain`).
    pub fn is_steady(&self) -> bool {
        self.regime.is_steady()
    }

    /// Returns the current consecutive healthy step streak.
    pub fn good_streak(&self) -> u32 {
        self.good_streak
    }

    /// Returns the current consecutive unhealthy step streak.
    pub fn bad_streak(&self) -> u32 {
        self.bad_streak
    }

    /// Returns the total completed `NotShan` -> `ShanAgain` witness cycles.
    pub fn witness_cycles(&self) -> u32 {
        self.witness_cycles
    }

    /// Returns the most recently issued [`WitnessReceipt`], if any.
    pub fn last_witness(&self) -> Option<&WitnessReceipt> {
        self.last_witness.as_ref()
    }

    /// Sets the current world/config anchor fingerprint attached to emitted [`WitnessReceipt`]s.
    pub fn set_anchor_hash(&mut self, anchor_hash: impl Into<String>) {
        self.anchor_hash = anchor_hash.into();
    }

    /// Records a concrete guard/boundary wall hit for the active episode.
    pub fn record_wall_hit(&mut self, wall: impl Into<String>) {
        self.episode_wall_hits.push(wall.into());
    }

    /// Marks the active `NotShan` episode as calibrated (and whether outcome verification passed).
    pub fn mark_calibrated(&mut self, note: impl Into<String>, verified: bool) {
        if self.regime == HealthRegime::NotShan {
            self.calibration_note = Some(note.into());
            self.calibration_verified = verified;
        }
    }

    /// Returns the tracker configuration.
    pub fn config(&self) -> &AttributionTrackerConfig {
        &self.config
    }

    fn clear_episode(&mut self) {
        self.episode_wall_hits.clear();
        self.episode_attributions.clear();
        self.calibration_note = None;
        self.calibration_verified = false;
    }

    /// Classifies `traj` and advances the `Shan` / `NotShan` streak state machine.
    pub fn observe_trajectory(&mut self, traj: &Trajectory) -> AttributionSnapshot {
        let mut has_non_finite = false;
        let mut max_error = 0.0_f64;
        for &e in &traj.prediction_errors {
            if !e.is_finite() {
                has_non_finite = true;
            } else if e > max_error {
                max_error = e;
            }
        }

        let mut min_confidence = if traj.observations.is_empty() {
            0.0
        } else {
            1.0
        };
        for obs in &traj.observations {
            if !obs.confidence.is_finite() {
                has_non_finite = true;
            } else if obs.confidence < min_confidence {
                min_confidence = obs.confidence;
            }
        }

        let pre_escalated = traj
            .meta
            .get("gate_decision")
            .and_then(serde_json::Value::as_str)
            == Some("escalate")
            && traj
                .meta
                .get("gate_stage")
                .and_then(serde_json::Value::as_str)
                == Some("pre_execute");
        let unchecked_action = traj.actions.iter().any(|a| !a.constraints_checked);

        let attribution = if has_non_finite || pre_escalated || unchecked_action {
            ErrorAttribution::Input
        } else if traj.observations.is_empty() || min_confidence < self.config.min_sensor_confidence
        {
            ErrorAttribution::Sensor
        } else if max_error > self.config.healthy_error_threshold {
            ErrorAttribution::Model
        } else {
            ErrorAttribution::None
        };

        self.record_attribution(attribution, max_error, min_confidence)
    }

    /// Classifies scalar external telemetry `(error, sensor_confidence, input_valid)` and
    /// advances the `Shan` / `NotShan` hysteresis state machine directly without needing a
    /// full L0 [`Trajectory`].
    pub fn observe_metrics(
        &mut self,
        error: f64,
        sensor_confidence: f64,
        input_valid: bool,
    ) -> AttributionSnapshot {
        let has_non_finite = !error.is_finite() || !sensor_confidence.is_finite();
        let max_error = if error.is_finite() && error > 0.0 {
            error
        } else {
            0.0
        };
        let min_confidence = if sensor_confidence.is_finite() {
            sensor_confidence.clamp(0.0, 1.0)
        } else {
            0.0
        };

        let attribution = if has_non_finite || !input_valid {
            ErrorAttribution::Input
        } else if min_confidence < self.config.min_sensor_confidence {
            ErrorAttribution::Sensor
        } else if max_error > self.config.healthy_error_threshold {
            ErrorAttribution::Model
        } else {
            ErrorAttribution::None
        };

        self.record_attribution(attribution, max_error, min_confidence)
    }

    fn record_attribution(
        &mut self,
        attribution: ErrorAttribution,
        max_error: f64,
        min_confidence: f64,
    ) -> AttributionSnapshot {
        let mut witness_receipt = None;

        if attribution == ErrorAttribution::None {
            self.good_streak = self.good_streak.saturating_add(1);
            self.bad_streak = 0;
            let needed = self.config.recover_shan_streak.max(1);
            if self.regime == HealthRegime::NotShan && self.good_streak >= needed {
                let substantive = self
                    .episode_attributions
                    .iter()
                    .any(|a| matches!(a, ErrorAttribution::Model | ErrorAttribution::Input))
                    || !self.episode_wall_hits.is_empty();

                if substantive && self.calibration_verified {
                    self.witness_cycles = self.witness_cycles.saturating_add(1);
                    self.regime = HealthRegime::ShanAgain;
                    self.prior_steady = HealthRegime::ShanAgain;
                    let receipt = WitnessReceipt {
                        cycle_id: self.witness_cycles,
                        anchor_hash: self.anchor_hash.clone(),
                        wall_hits: self.episode_wall_hits.clone(),
                        attributions: self.episode_attributions.clone(),
                        calibration_note: self
                            .calibration_note
                            .clone()
                            .unwrap_or_else(|| String::from("bounded_calibration_verified")),
                        phase: HealthRegime::ShanAgain,
                    };
                    self.last_witness = Some(receipt.clone());
                    witness_receipt = Some(receipt);
                } else {
                    // Sensor-only noise or unverified recovery returns to prior steady state.
                    self.regime = self.prior_steady;
                }
                self.clear_episode();
            } else if self.regime.is_steady() {
                self.clear_episode();
            }
        } else {
            self.bad_streak = self.bad_streak.saturating_add(1);
            self.good_streak = 0;
            if self.regime.is_steady() {
                self.prior_steady = self.regime;
            }
            if !self.episode_attributions.contains(&attribution) {
                self.episode_attributions.push(attribution);
            }
            let needed = self.config.enter_not_shan_streak.max(1);
            if self.regime.is_steady() && self.bad_streak >= needed {
                self.regime = HealthRegime::NotShan;
            }
        }

        AttributionSnapshot {
            attribution,
            regime: self.regime,
            good_streak: self.good_streak,
            bad_streak: self.bad_streak,
            max_error,
            min_confidence,
            witness_cycles: self.witness_cycles,
            witness_receipt,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Action, Modality, Observation, UtcTimestamp};
    use alloc::collections::BTreeMap;

    fn make_traj(confidence: f64, error: f64, constraints_checked: bool) -> Trajectory {
        Trajectory {
            observations: vec![Observation {
                timestamp: UtcTimestamp::from_rfc3339("2026-01-01T00:00:00Z").expect("ts"),
                modality: Modality::Structured,
                content: serde_json::json!({"v": 1.0}),
                confidence,
                source: "sensor".into(),
            }],
            predictions: vec![],
            actions: vec![Action {
                name: "exploit".into(),
                params: BTreeMap::new(),
                constraints_checked,
            }],
            outcomes: vec![],
            prediction_errors: vec![error],
            meta: BTreeMap::new(),
        }
    }

    #[test]
    fn attribution_classifies_sensor_model_input_and_healthy_steps() {
        let mut tracker = AttributionTracker::default();

        let healthy = tracker.observe_trajectory(&make_traj(0.9, 0.15, true));
        assert_eq!(healthy.attribution, ErrorAttribution::None);
        assert_eq!(healthy.regime, HealthRegime::Shan);

        let sensor = tracker.observe_trajectory(&make_traj(0.2, 0.80, true));
        assert_eq!(sensor.attribution, ErrorAttribution::Sensor);

        let model = tracker.observe_trajectory(&make_traj(0.95, 0.70, true));
        assert_eq!(model.attribution, ErrorAttribution::Model);

        let input_unchecked = tracker.observe_trajectory(&make_traj(0.95, 0.10, false));
        assert_eq!(input_unchecked.attribution, ErrorAttribution::Input);

        let input_nan = tracker.observe_trajectory(&make_traj(0.95, f64::NAN, true));
        assert_eq!(input_nan.attribution, ErrorAttribution::Input);
    }

    #[test]
    fn health_regime_hysteresis_transitions_between_shan_and_not_shan() {
        let mut tracker = AttributionTracker::new(AttributionTrackerConfig {
            enter_not_shan_streak: 2,
            recover_shan_streak: 3,
            ..AttributionTrackerConfig::default()
        });

        // 1 bad step does not flip immediately
        let s1 = tracker.observe_trajectory(&make_traj(0.9, 0.60, true));
        assert_eq!(s1.regime, HealthRegime::Shan);
        assert_eq!(s1.bad_streak, 1);

        // 2nd consecutive bad step enters NotShan
        let s2 = tracker.observe_trajectory(&make_traj(0.9, 0.65, true));
        assert_eq!(s2.regime, HealthRegime::NotShan);
        assert_eq!(s2.bad_streak, 2);

        // 2 good steps not yet enough to recover
        assert_eq!(
            tracker
                .observe_trajectory(&make_traj(0.9, 0.10, true))
                .regime,
            HealthRegime::NotShan
        );
        assert_eq!(
            tracker
                .observe_trajectory(&make_traj(0.9, 0.10, true))
                .regime,
            HealthRegime::NotShan
        );

        // 3rd consecutive good step recovers to Shan
        let s5 = tracker.observe_trajectory(&make_traj(0.9, 0.10, true));
        assert_eq!(s5.regime, HealthRegime::Shan);
        assert_eq!(s5.good_streak, 3);
    }

    #[test]
    fn sensor_noise_does_not_promote_to_shan_again() {
        let mut tracker = AttributionTracker::new(AttributionTrackerConfig {
            enter_not_shan_streak: 2,
            recover_shan_streak: 2,
            ..AttributionTrackerConfig::default()
        });

        tracker.observe_metrics(0.80, 0.20, true);
        let s2 = tracker.observe_metrics(0.80, 0.20, true);
        assert_eq!(s2.regime, HealthRegime::NotShan);

        // Even if mark_calibrated is called, sensor-only noise must not forge ShanAgain.
        tracker.mark_calibrated("sensor_noise_only", true);
        tracker.observe_metrics(0.10, 0.95, true);
        let s4 = tracker.observe_metrics(0.10, 0.95, true);
        assert_eq!(s4.regime, HealthRegime::Shan);
        assert_eq!(s4.witness_cycles, 0);
        assert!(s4.witness_receipt.is_none());
    }

    #[test]
    fn substantive_wall_with_verified_calibration_promotes_to_shan_again() {
        let mut tracker = AttributionTracker::new(AttributionTrackerConfig {
            enter_not_shan_streak: 2,
            recover_shan_streak: 2,
            ..AttributionTrackerConfig::default()
        });
        tracker.set_anchor_hash("anchor_sha256_demo");

        tracker.record_wall_hit("max_concurrency_clamped");
        tracker.observe_metrics(0.75, 0.95, true);
        let s2 = tracker.observe_metrics(0.75, 0.95, true);
        assert_eq!(s2.regime, HealthRegime::NotShan);

        tracker.mark_calibrated("clamped_to_6_and_verified", true);
        let s3 = tracker.observe_metrics(0.10, 0.95, true);
        assert_eq!(s3.regime, HealthRegime::NotShan);

        let s4 = tracker.observe_metrics(0.10, 0.95, true);
        assert_eq!(s4.regime, HealthRegime::ShanAgain);
        assert!(tracker.is_steady());
        assert_eq!(s4.witness_cycles, 1);
        let receipt = s4.witness_receipt.expect("witness receipt");
        assert_eq!(receipt.cycle_id, 1);
        assert_eq!(receipt.anchor_hash, "anchor_sha256_demo");
        assert_eq!(receipt.wall_hits, vec!["max_concurrency_clamped"]);
        assert_eq!(receipt.phase, HealthRegime::ShanAgain);
    }

    #[test]
    fn shan_again_preserves_steady_status_after_transient_sensor_noise() {
        let mut tracker = AttributionTracker::new(AttributionTrackerConfig {
            enter_not_shan_streak: 2,
            recover_shan_streak: 2,
            ..AttributionTrackerConfig::default()
        });

        // Complete one verified cycle -> ShanAgain
        tracker.observe_metrics(0.80, 0.95, true);
        tracker.observe_metrics(0.80, 0.95, true);
        tracker.mark_calibrated("verified_fix", true);
        tracker.observe_metrics(0.10, 0.95, true);
        let promoted = tracker.observe_metrics(0.10, 0.95, true);
        assert_eq!(promoted.regime, HealthRegime::ShanAgain);

        // Subsequent sensor noise -> NotShan -> recovers back to ShanAgain without inflating cycle_id
        tracker.observe_metrics(0.90, 0.10, true);
        tracker.observe_metrics(0.90, 0.10, true);
        assert_eq!(tracker.regime(), HealthRegime::NotShan);
        tracker.observe_metrics(0.10, 0.95, true);
        let recovered = tracker.observe_metrics(0.10, 0.95, true);
        assert_eq!(recovered.regime, HealthRegime::ShanAgain);
        assert_eq!(recovered.witness_cycles, 1);
        assert!(recovered.witness_receipt.is_none());
    }
}
