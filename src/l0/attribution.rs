//! Deterministic `no_std + alloc` error attribution and consecutive good/bad streak tracker.
//!
//! Classifies L0 trajectories into `Sensor`, `Model`, `Input`, or `None` attribution and
//! maintains a hysteresis-backed `Shan` / `NotShan` health regime so transient single-step
//! noise does not immediately trigger regime oscillation.

use crate::types::Trajectory;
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

/// Consecutive-round health regime with hysteresis (`Shan` = healthy, `NotShan` = degraded).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthRegime {
    /// Healthy operating regime.
    Shan,
    /// Degraded operating regime entered after `enter_not_shan_streak` consecutive unhealthy rounds.
    NotShan,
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
}

/// Pure `no_std` error attribution classifier and `Shan` / `NotShan` streak state machine.
#[derive(Debug, Clone)]
pub struct AttributionTracker {
    config: AttributionTrackerConfig,
    regime: HealthRegime,
    good_streak: u32,
    bad_streak: u32,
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
            good_streak: 0,
            bad_streak: 0,
        }
    }

    /// Returns the active [`HealthRegime`].
    pub fn regime(&self) -> HealthRegime {
        self.regime
    }

    /// Returns the current consecutive healthy step streak.
    pub fn good_streak(&self) -> u32 {
        self.good_streak
    }

    /// Returns the current consecutive unhealthy step streak.
    pub fn bad_streak(&self) -> u32 {
        self.bad_streak
    }

    /// Returns the tracker configuration.
    pub fn config(&self) -> &AttributionTrackerConfig {
        &self.config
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
        if attribution == ErrorAttribution::None {
            self.good_streak = self.good_streak.saturating_add(1);
            self.bad_streak = 0;
            let needed = self.config.recover_shan_streak.max(1);
            if self.regime == HealthRegime::NotShan && self.good_streak >= needed {
                self.regime = HealthRegime::Shan;
            }
        } else {
            self.bad_streak = self.bad_streak.saturating_add(1);
            self.good_streak = 0;
            let needed = self.config.enter_not_shan_streak.max(1);
            if self.regime == HealthRegime::Shan && self.bad_streak >= needed {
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
}
