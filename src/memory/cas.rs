#[allow(unused_imports)]
use crate::prelude::*;

use crate::types::Trajectory;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
/// Data structure representing CAS state.
pub struct CasState {
    /// Total number of kernel steps completed.
    pub total_steps: u64,
    /// Average prediction error recorded by the kernel.
    pub avg_prediction_error: f64,
    /// Current score summarizing the kernel's adaptation.
    pub adaptation_score: f64,
}

impl CasState {
    /// Performs update for this type.
    pub fn update(&mut self, traj: &Trajectory) {
        let mean_err = if traj.prediction_errors.is_empty() {
            0.0
        } else {
            traj.prediction_errors.iter().sum::<f64>() / traj.prediction_errors.len() as f64
        };

        // Ignore invalid telemetry before touching long-lived learning state.
        if !mean_err.is_finite() {
            return;
        }

        self.total_steps = self.total_steps.saturating_add(1);

        let alpha = 0.1;
        self.avg_prediction_error = (1.0 - alpha) * self.avg_prediction_error + alpha * mean_err;
        self.adaptation_score = (1.0 - self.avg_prediction_error).clamp(0.0, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Trajectory;
    use alloc::collections::BTreeMap;

    fn traj_with_errors(errors: Vec<f64>) -> Trajectory {
        Trajectory {
            observations: vec![],
            predictions: vec![],
            actions: vec![],
            outcomes: vec![],
            prediction_errors: errors,
            meta: BTreeMap::new(),
        }
    }

    #[test]
    fn updates_step_count() {
        let mut cas = CasState::default();
        cas.update(&traj_with_errors(vec![0.2]));
        assert_eq!(cas.total_steps, 1);
        cas.update(&traj_with_errors(vec![0.1]));
        assert_eq!(cas.total_steps, 2);
    }

    #[test]
    fn adaptation_score_rises_with_low_error() {
        let mut cas = CasState::default();
        for _ in 0..20 {
            cas.update(&traj_with_errors(vec![0.05]));
        }
        assert!(cas.adaptation_score > 0.8);
        assert!(cas.avg_prediction_error < 0.2);
    }

    #[test]
    fn ignores_non_finite_prediction_errors_without_poisoning_state() {
        let invalid_values = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
        let mut cas = CasState::default();
        cas.update(&traj_with_errors(vec![0.25]));
        let before = cas.clone();

        for value in invalid_values {
            cas.update(&traj_with_errors(vec![value]));
            assert_eq!(cas.total_steps, before.total_steps);
            assert_eq!(cas.avg_prediction_error, before.avg_prediction_error);
            assert_eq!(cas.adaptation_score, before.adaptation_score);
        }

        // A valid sample still follows the pre-existing EMA behavior afterward.
        cas.update(&traj_with_errors(vec![0.5]));
        assert_eq!(cas.total_steps, before.total_steps + 1);
        assert!(
            (cas.avg_prediction_error - (0.9 * before.avg_prediction_error + 0.1 * 0.5)).abs()
                < 1e-12
        );
        assert!(cas.avg_prediction_error.is_finite());
        assert!(cas.adaptation_score.is_finite());
    }

    #[test]
    fn ignores_overflowed_mean_without_mutating_state() {
        let mut cas = CasState::default();
        cas.update(&traj_with_errors(vec![0.2]));
        let before = cas.clone();

        cas.update(&traj_with_errors(vec![f64::MAX, f64::MAX]));

        assert_eq!(cas.total_steps, before.total_steps);
        assert_eq!(cas.avg_prediction_error, before.avg_prediction_error);
        assert_eq!(cas.adaptation_score, before.adaptation_score);
    }

    #[test]
    fn total_steps_saturates_at_u64_max() {
        let mut cas = CasState {
            total_steps: u64::MAX,
            ..CasState::default()
        };

        cas.update(&traj_with_errors(vec![0.25]));

        assert_eq!(cas.total_steps, u64::MAX);
        assert!(cas.avg_prediction_error.is_finite());
        assert!(cas.adaptation_score.is_finite());
    }
}
