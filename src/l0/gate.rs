//! Two-stage L0 error and uncertainty gate (`Apply` / `Hold` / `Escalate`).
//!
//! Keeps `no_std + alloc` compatibility so embedded and WASI targets can enforce
//! stop-loss discipline before action execution and before memory/strategy updates.

use crate::types::Prediction;
use serde::{Deserialize, Serialize};

/// Decision returned by the L0 pre-execution or post-execution gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum L0GateDecision {
    /// Proceed with execution (pre-execute) or memory calibration (post-execute).
    Apply,
    /// Skip execution or skip `Learner::update` without mutating memory/weights.
    Hold,
    /// Hard boundary breach or non-finite telemetry; skip execution/learning and flag escalation.
    Escalate,
}

impl L0GateDecision {
    /// Returns the canonical snake_case string label for trajectory metadata.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Apply => "apply",
            Self::Hold => "hold",
            Self::Escalate => "escalate",
        }
    }
}

/// Optional two-stage stop-loss thresholds for [`crate::l0::L0WorldLayer`].
///
/// All thresholds default to `None` so existing callers remain backward compatible.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct L0GateConfig {
    /// Maximum prediction uncertainty permitted before executing actions (`Hold` if exceeded).
    pub max_apply_uncertainty: Option<f64>,
    /// Optional higher prediction uncertainty ceiling triggering `Escalate` before execution.
    pub escalate_uncertainty: Option<f64>,
    /// Maximum prediction error permitted before calling `Learner::update` (`Hold` if exceeded).
    pub max_apply_error: Option<f64>,
    /// Optional higher prediction error ceiling triggering `Escalate` before learning.
    pub escalate_error: Option<f64>,
    /// Whether to still apply idle strategy decay (`Learner::decay_only`) on `Hold`/`Escalate`.
    pub decay_on_hold: bool,
}

impl L0GateConfig {
    /// Evaluates predictions before action execution (`before_executor` / `executor.execute`).
    ///
    /// Fails closed to [`L0GateDecision::Escalate`] if any prediction uncertainty is non-finite.
    pub fn evaluate_pre_execute(&self, preds: &[Prediction]) -> L0GateDecision {
        let mut max_unc = 0.0_f64;
        for p in preds {
            if !p.uncertainty.is_finite() {
                return L0GateDecision::Escalate;
            }
            if p.uncertainty > max_unc {
                max_unc = p.uncertainty;
            }
        }
        if let Some(limit) = self.escalate_uncertainty {
            if !limit.is_finite() || max_unc > limit {
                return L0GateDecision::Escalate;
            }
        }
        if let Some(limit) = self.max_apply_uncertainty {
            if !limit.is_finite() || max_unc > limit {
                return L0GateDecision::Hold;
            }
        }
        L0GateDecision::Apply
    }

    /// Evaluates computed prediction errors before calling `Learner::update`.
    ///
    /// Fails closed to [`L0GateDecision::Escalate`] if any prediction error is non-finite.
    pub fn evaluate_post_execute(&self, errors: &[f64]) -> L0GateDecision {
        let mut max_err = 0.0_f64;
        for &e in errors {
            if !e.is_finite() {
                return L0GateDecision::Escalate;
            }
            if e > max_err {
                max_err = e;
            }
        }
        if let Some(limit) = self.escalate_error {
            if !limit.is_finite() || max_err > limit {
                return L0GateDecision::Escalate;
            }
        }
        if let Some(limit) = self.max_apply_error {
            if !limit.is_finite() || max_err > limit {
                return L0GateDecision::Hold;
            }
        }
        L0GateDecision::Apply
    }
}
