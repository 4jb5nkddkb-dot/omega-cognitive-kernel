//! Closed-loop multi-parameter comparison benchmark across adaptation regimes.

use serde::Serialize;

/// Per-arm metrics from the closed-loop multi-parameter comparison benchmark.
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
#[non_exhaustive]
pub struct ClosedLoopComparisonRow {
    /// Arm name (`baseline_no_adapt`, `l1_unbounded`, `l1_l2_guarded`).
    pub arm: String,
    /// Total executed steps.
    pub steps: u32,
    /// Overall mean environment error across all steps.
    pub mean_error: f64,
    /// Mean environment error during the regime-drift phase.
    pub drift_mean_error: f64,
    /// 95th percentile tail error across all steps.
    pub p95_error: f64,
    /// Steps after drift onset until error drops below 0.30 (`None` if unrecovered).
    pub drift_recovery_steps: Option<u32>,
    /// Fraction of steady-state steps where parameters remained untouched.
    pub steady_preservation_rate: f64,
    /// Number of parameter direction reversals or noisy oscillations.
    pub param_oscillations: u32,
    /// Total patches emitted by the session.
    pub patches_emitted: u32,
    /// Total rollbacks triggered by the session.
    pub rollbacks: u32,
}

/// Report comparing no-adaptation, L1-only, and L1+L2 guarded closed loops.
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
#[non_exhaustive]
pub struct ClosedLoopComparisonReport {
    /// Total steps executed per arm.
    pub steps_per_arm: u32,
    /// Per-arm comparison rows.
    pub rows: Vec<ClosedLoopComparisonRow>,
}

/// Runs a true closed-loop multi-parameter comparison where directives feed back
/// into the simulated service environment across steady, drift, and noisy phases.
pub fn run_closed_loop_comparison_benchmark(steps: u32) -> ClosedLoopComparisonReport {
    use crate::api::{
        ClosedLoopKernel, ClosedLoopSession, DefaultKernel, ExternalOutcome, StepTelemetry,
    };
    use crate::config::{KernelConfig, LoopPreset, ParameterSpec, PatchDirection, PolicySchema};

    let total_steps = steps.max(30);
    let steady_end = total_steps / 5;
    let drift_end = (total_steps * 3) / 5;

    let schema = PolicySchema {
        params: vec![
            ParameterSpec {
                name: String::from("concurrency_scale"),
                min: 0.1,
                max: 1.0,
                initial: 0.8,
                max_step: 0.15,
                direction: PatchDirection::DecreaseOnError,
            },
            ParameterSpec {
                name: String::from("backoff_scale"),
                min: 0.1,
                max: 1.0,
                initial: 0.2,
                max_step: 0.15,
                direction: PatchDirection::IncreaseOnError,
            },
        ],
    };

    let arms = [
        ("baseline_no_adapt", None),
        ("l1_unbounded", Some(LoopPreset::HotPatcher)),
        ("l1_l2_guarded", Some(LoopPreset::ControlPlane)),
    ];

    let base_dir = std::env::temp_dir().join(format!(
        "omega-closed-loop-cmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::create_dir_all(&base_dir);

    let mut rows = Vec::with_capacity(arms.len());
    for (arm_name, maybe_preset) in arms {
        let mut concurrency = 0.8_f64;
        let mut backoff = 0.2_f64;
        let mut prev_conc_delta = 0.0_f64;
        let mut prev_err = 0.06_f64;
        let mut last_outcome: Option<ExternalOutcome> = None;

        let mut session = maybe_preset.map(|preset| {
            let mut cfg = KernelConfig::default()
                .with_loop_preset(preset)
                .with_policy_schema(schema.clone());
            cfg.error_threshold = 0.15;
            let mut kernel =
                DefaultKernel::with_state_path(base_dir.join(format!("{arm_name}.json")));
            kernel.set_autosave(false);
            kernel.set_dump_trajectory(false);
            kernel.set_auto_checkpoint_on_patch(true);
            ClosedLoopSession::from_kernel(kernel, &cfg)
        });

        let mut errors = Vec::with_capacity(total_steps as usize);
        let mut drift_err_sum = 0.0_f64;
        let mut drift_count = 0u32;
        let mut drift_recovery_steps: Option<u32> = None;
        let mut steady_untouched = 0u32;
        let mut param_oscillations = 0u32;
        let mut patches_emitted = 0u32;
        let mut rollbacks = 0u32;

        for step in 1..=total_steps {
            let (target_c, target_b) = if step <= steady_end {
                (0.80_f64, 0.20_f64)
            } else {
                (0.30_f64, 0.75_f64)
            };

            let dist = ((concurrency - target_c).powi(2) + (backoff - target_b).powi(2)).sqrt();
            let ripple = 0.01 * ((step as f64) * 0.7).sin().abs();
            let is_spike = step > drift_end && step.is_multiple_of(5);
            let spike_err = if is_spike { 0.45 } else { 0.0 };
            let risk = if is_spike { 0.82 } else { 0.15 };
            let err = (0.06 + 0.55 * dist + ripple + spike_err).clamp(0.0, 1.0);

            errors.push(err);
            if step > steady_end && step <= drift_end {
                drift_err_sum += err;
                drift_count += 1;
                if drift_recovery_steps.is_none() && err < 0.30 {
                    drift_recovery_steps = Some(step - steady_end);
                }
            }

            if let Some(sess) = session.as_mut() {
                let tel = StepTelemetry {
                    step_id: u64::from(step),
                    prediction_error: err,
                    observed_risk: risk,
                    signal_window: vec![err],
                    last_outcome,
                };
                if let Ok(dir) = sess.step_external(tel) {
                    let prev_c = concurrency;
                    let prev_b = backoff;
                    if let Some(params) = dir.active_params.as_ref() {
                        if let Some(c) = params.get("concurrency_scale") {
                            concurrency = *c;
                        }
                        if let Some(b) = params.get("backoff_scale") {
                            backoff = *b;
                        }
                    }
                    let moved =
                        (concurrency - prev_c).abs() > 1e-6 || (backoff - prev_b).abs() > 1e-6;
                    if step <= steady_end && !moved {
                        steady_untouched += 1;
                    }
                    let conc_delta = concurrency - prev_c;
                    if conc_delta.abs() > 1e-6 {
                        if prev_conc_delta.abs() > 1e-6
                            && conc_delta.signum() != prev_conc_delta.signum()
                        {
                            param_oscillations += 1;
                        }
                        prev_conc_delta = conc_delta;
                    }
                    if dir.rule_patch.is_some() {
                        patches_emitted += 1;
                    }
                    if dir.rollback_to_checkpoint.is_some() {
                        rollbacks += 1;
                    }
                    last_outcome = if moved && (is_spike || err > prev_err + 0.05) {
                        Some(ExternalOutcome::Degraded)
                    } else if moved && err < prev_err {
                        Some(ExternalOutcome::AcceptedAndImproved)
                    } else {
                        None
                    };
                }
            } else if step <= steady_end {
                steady_untouched += 1;
            }
            prev_err = err;
        }

        let mean_error = errors.iter().sum::<f64>() / (errors.len().max(1) as f64);
        let mut sorted = errors.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let p95_idx = ((sorted.len() as f64) * 0.95).floor() as usize;
        let p95_error = sorted
            .get(p95_idx.min(sorted.len().saturating_sub(1)))
            .copied()
            .unwrap_or(0.0);

        rows.push(ClosedLoopComparisonRow {
            arm: String::from(arm_name),
            steps: total_steps,
            mean_error,
            drift_mean_error: drift_err_sum / f64::from(drift_count.max(1)),
            p95_error,
            drift_recovery_steps,
            steady_preservation_rate: f64::from(steady_untouched) / f64::from(steady_end.max(1)),
            param_oscillations,
            patches_emitted,
            rollbacks,
        });
    }

    let _ = std::fs::remove_dir_all(&base_dir);
    ClosedLoopComparisonReport {
        steps_per_arm: total_steps,
        rows,
    }
}
