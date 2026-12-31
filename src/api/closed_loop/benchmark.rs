use super::*;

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
