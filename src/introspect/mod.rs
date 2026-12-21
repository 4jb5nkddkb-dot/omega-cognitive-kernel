//! Shannon-entropy dead-loop and attractor watchdog.
//!
//! Actively wired into [`crate::dual_brain::DualBrainRouter`] (`v5.0` Phase 2) to
//! detect repetitive low-entropy fast-action loops and escalate cleanly to
//! `SlowPlanner` without ever authorizing direct state mutation.

#[allow(unused_imports)]
use crate::prelude::*;

use serde::{Deserialize, Serialize};

/// Diagnostic report produced by [`EntropyWatchdog::inspect`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntropyReport {
    /// Shannon entropy (base-2, in bits) of the normalized action distribution.
    pub shannon_entropy: f64,
    /// `true` when entropy falls at or below [`EntropyWatchdog::dead_loop_threshold`].
    pub dead_loop_detected: bool,
    /// `true` when entropy falls at or below [`EntropyWatchdog::strong_attractor_threshold`].
    pub strong_attractor_detected: bool,
    /// Always `false`; introspection observes and escalates but never authorizes writes.
    pub write_authorized: bool,
}

/// Pure `no_std` Shannon-entropy watchdog for detecting collapsed action distributions.
#[derive(Debug, Clone)]
pub struct EntropyWatchdog {
    /// Entropy ceiling (in bits) at or below which a dead loop is flagged.
    pub dead_loop_threshold: f64,
    /// Entropy ceiling (in bits) at or below which a strong attractor is flagged.
    pub strong_attractor_threshold: f64,
}

impl Default for EntropyWatchdog {
    fn default() -> Self {
        Self {
            dead_loop_threshold: 0.15,
            strong_attractor_threshold: 0.35,
        }
    }
}

impl EntropyWatchdog {
    /// Computes the Shannon entropy of a non-negative weight/probability slice.
    pub fn inspect(&self, probs: &[f64]) -> EntropyReport {
        let sum: f64 = probs
            .iter()
            .copied()
            .filter(|p| p.is_finite() && *p > 0.0)
            .sum();
        let mut entropy = 0.0;
        if sum > 0.0 {
            for &p in probs {
                if p.is_finite() && p > 0.0 {
                    let norm = p / sum;
                    entropy -= norm * libm::log2(norm);
                }
            }
        }
        EntropyReport {
            shannon_entropy: entropy,
            dead_loop_detected: entropy <= self.dead_loop_threshold,
            strong_attractor_detected: entropy <= self.strong_attractor_threshold,
            write_authorized: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watchdog_detects_collapsed_distribution_and_never_authorizes_writes() {
        let wd = EntropyWatchdog::default();
        let collapsed = wd.inspect(&[0.99, 0.01]);
        assert!(collapsed.dead_loop_detected);
        assert!(!collapsed.write_authorized);

        let uniform = wd.inspect(&[0.5, 0.5]);
        assert!(!uniform.dead_loop_detected);
        assert!((uniform.shannon_entropy - 1.0).abs() < 1e-9);
    }
}
