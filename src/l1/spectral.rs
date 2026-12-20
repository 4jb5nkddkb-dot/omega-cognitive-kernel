#[allow(unused_imports)]
use crate::prelude::*;

use core::f64::consts::PI;

/// Threshold for high frequency ratio above which L1 spectral reflection
/// considers the signal to have significant high-frequency content.
/// Values below this threshold indicate the signal is predominantly low-frequency.
pub const SPECTRAL_HIGH_FREQ_RATIO_THRESHOLD: f64 = 0.35;

#[derive(Debug, Clone, Copy, PartialEq)]
/// Data structure representing spectral bin.
pub struct SpectralBin {
    /// Re for this value.
    pub re: f64,
    /// Im for this value.
    pub im: f64,
}

#[derive(Debug, Clone, PartialEq)]
/// Data structure representing spectral patch.
pub struct SpectralPatch {
    /// Dc baseline for this value.
    pub dc_baseline: f64,
    /// High freq ratio for this value.
    pub high_freq_ratio: f64,
    /// Total ac.
    pub total_ac: f64,
    /// AC energy divided by the squared anchor. A zero anchor uses a unit
    /// denominator, making the configured threshold absolute at the origin.
    pub normalized_energy: f64,
    /// AC energy with the original `anchor² + 1e-6` diagnostic denominator.
    /// Unlike `normalized_energy`, this value is not exactly scale-invariant.
    pub snr: f64,
    /// Collection of filtered spectrum.
    pub filtered_spectrum: Vec<SpectralBin>,
}

#[derive(Debug, Clone)]
/// Data structure representing L1 spectral reflector.
pub struct L1SpectralReflector {
    /// Window size for this value.
    pub window_size: usize,
    /// Energy threshold for this value.
    pub energy_threshold: f64,
    /// Relative AC energy threshold used by the anchored, scale-normalized API.
    pub snr_threshold: f64,
    /// Low freq cutoff for this value.
    pub low_freq_cutoff: usize,
}

impl Default for L1SpectralReflector {
    fn default() -> Self {
        Self {
            window_size: 16,
            energy_threshold: 1e-3,
            snr_threshold: 0.01,
            low_freq_cutoff: 2,
        }
    }
}

impl L1SpectralReflector {
    /// Creates a new value of this type.
    pub fn new(window_size: usize, energy_threshold: f64, low_freq_cutoff: usize) -> Self {
        Self {
            window_size: window_size.max(2),
            energy_threshold: energy_threshold.max(0.0),
            snr_threshold: 0.01,
            low_freq_cutoff: low_freq_cutoff.max(1),
        }
    }

    /// Legacy absolute-energy gate. New control loops should provide the
    /// established DC anchor and use `reflect_and_patch_anchored` instead.
    pub fn reflect_and_patch(&self, l0_rewards: &[f64]) -> Option<SpectralPatch> {
        self.reflect(l0_rewards, None)
    }

    /// Return a low-pass patch when AC energy is significant relative to the
    /// established anchor. Both total AC and the SNR threshold scale quadratically
    /// with the input, so changing reward units does not change the decision.
    pub fn reflect_and_patch_anchored(
        &self,
        l0_rewards: &[f64],
        dc_anchor: f64,
    ) -> Option<SpectralPatch> {
        self.reflect(l0_rewards, Some(dc_anchor))
    }

    fn reflect(&self, l0_rewards: &[f64], dc_anchor: Option<f64>) -> Option<SpectralPatch> {
        let n = self.window_size;
        if n < 2
            || l0_rewards.len() < n
            || !l0_rewards.iter().all(|value| value.is_finite())
            || dc_anchor.is_some_and(|anchor| !anchor.is_finite())
        {
            return None;
        }
        let win = &l0_rewards[l0_rewards.len() - n..];
        let nf = n as f64;
        let dc_baseline = win.iter().sum::<f64>() / nf;

        let mut spectrum = Vec::with_capacity(n);
        for k in 0..n {
            let mut re = 0.0;
            let mut im = 0.0;
            for (idx, &x) in win.iter().enumerate() {
                let angle = 2.0 * PI * (k as f64) * (idx as f64) / nf;
                re += x * libm::cos(angle);
                im -= x * libm::sin(angle);
            }
            spectrum.push(SpectralBin { re, im });
        }

        let half = n / 2;
        let mut total_ac = 0.0;
        let mut high_ac = 0.0;
        for (k, bin) in spectrum.iter().enumerate().skip(1).take(half) {
            let weight = if k * 2 == n { 1.0 } else { 2.0 };
            let mag2 = (bin.re * bin.re + bin.im * bin.im) * weight / (nf * nf);
            total_ac += mag2;
            if k > self.low_freq_cutoff {
                high_ac += mag2;
            }
        }

        let anchor = dc_anchor.unwrap_or(dc_baseline);
        let anchor_power = anchor * anchor;
        let normalized_energy = total_ac / anchor_power.max(1.0);
        let snr = total_ac / (anchor_power + 1e-6);
        let accepted = match dc_anchor {
            Some(_) => normalized_energy > self.snr_threshold.max(0.0),
            None => total_ac > self.energy_threshold.max(0.0),
        };
        if !accepted || !normalized_energy.is_finite() {
            return None;
        }

        let high_freq_ratio = (high_ac / total_ac).clamp(0.0, 1.0);
        let cutoff = self.low_freq_cutoff.min(half);
        let mut filtered_spectrum = Vec::with_capacity(n);
        for (k, bin) in spectrum.iter().enumerate() {
            let keep = k == 0 || k <= cutoff || (n - k) <= cutoff;
            if keep {
                filtered_spectrum.push(*bin);
            } else {
                filtered_spectrum.push(SpectralBin { re: 0.0, im: 0.0 });
            }
        }

        Some(SpectralPatch {
            dc_baseline,
            high_freq_ratio,
            total_ac,
            normalized_energy,
            snr,
            filtered_spectrum,
        })
    }

    /// Performs inverse restore for this type.
    pub fn inverse_restore(filtered_spectrum: &[SpectralBin]) -> Vec<f64> {
        let n = filtered_spectrum.len();
        if n == 0 {
            return Vec::new();
        }
        let nf = n as f64;
        let mut out = Vec::with_capacity(n);
        for idx in 0..n {
            let mut sum = 0.0;
            for (k, bin) in filtered_spectrum.iter().enumerate() {
                let angle = 2.0 * PI * (k as f64) * (idx as f64) / nf;
                sum += bin.re * libm::cos(angle) - bin.im * libm::sin(angle);
            }
            out.push(sum / nf);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_signal_stays_silent_and_step_signal_restores() {
        let reflector = L1SpectralReflector::new(8, 1e-4, 1);
        let flat = [0.5; 8];
        assert!(reflector.reflect_and_patch(&flat).is_none());

        let step = [0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
        let patch = reflector.reflect_and_patch(&step).expect("step wakes L1");
        assert!(patch.high_freq_ratio < SPECTRAL_HIGH_FREQ_RATIO_THRESHOLD);
        let restored = L1SpectralReflector::inverse_restore(&patch.filtered_spectrum);
        assert_eq!(restored.len(), 8);
        assert!(restored[7] > restored[0]);
    }

    #[test]
    fn anchored_energy_gate_is_scale_invariant() {
        let reflector = L1SpectralReflector::new(8, 1e-4, 1);
        let step = [1.0, 1.0, 1.0, 1.0, 1.5, 1.5, 1.5, 1.5];
        let scaled: Vec<f64> = step.iter().map(|value| value * 100.0).collect();
        let original = reflector
            .reflect_and_patch_anchored(&step, 1.0)
            .expect("normalized step");
        let large = reflector
            .reflect_and_patch_anchored(&scaled, 100.0)
            .expect("scaled normalized step");
        assert!((original.normalized_energy - large.normalized_energy).abs() < 1e-12);
        assert_eq!(original.high_freq_ratio, large.high_freq_ratio);
    }

    #[test]
    fn invalid_signal_fails_closed() {
        let reflector = L1SpectralReflector::default();
        assert!(reflector
            .reflect_and_patch_anchored(&[f64::NAN; 16], 0.5)
            .is_none());
    }
}
