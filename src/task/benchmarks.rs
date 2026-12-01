//! Paired L2 benchmarks, 2x2 L1/L2 factorial evaluation, and gain-matrix runner.

use super::bandit::run_bandit_task_seeded_scenario;
use super::stats::{
    aggregate, assess_l2_gain_matrix, bootstrap_difference, factorial_effects, paired_difference,
};
use super::types::{
    BanditReport, FactorialArm, FactorialBenchmarkReport, FactorialRun, L2BenchmarkReport,
    L2ExperimentSettings, L2GainMatrixReport, L2PairedRun, L2_GAIN_DISCOVERY_SEED,
    L2_GAIN_SCENARIOS, L2_GAIN_VALIDATION_SEED,
};
use crate::api::Kernel;
use crate::error::Result;
use std::env::temp_dir;

fn cleanup_benchmark_files(state_path: &std::path::Path) {
    if let Some(parent) = state_path.parent() {
        let _ = std::fs::remove_dir_all(parent);
    }
}

/// Compare identical seeded bandit runs with L2 interventions disabled/enabled.
/// The benchmark is deterministic and reports deltas rather than treating a
/// single successful run as evidence of improvement.
pub fn run_l2_benchmark(
    runs: u32,
    episodes: u32,
    steps_per_episode: u32,
    seed: u64,
) -> Result<L2BenchmarkReport> {
    run_l2_benchmark_scenario("nonstationary", runs, episodes, steps_per_episode, seed)
}

/// Run the paired L2 benchmark under a named deterministic environment.
pub fn run_l2_benchmark_scenario(
    scenario: &str,
    runs: u32,
    episodes: u32,
    steps_per_episode: u32,
    seed: u64,
) -> Result<L2BenchmarkReport> {
    let negative_reward_required = if scenario == "stable" { 5 } else { 3 };
    let (commit_threshold, commit_cooldown) = if scenario == "degraded" {
        (0.50, 3)
    } else {
        // Confidence of the one-step residual model, not anomaly severity.
        (0.35, 3)
    };
    run_l2_benchmark_scenario_with_gate(
        scenario,
        runs,
        episodes,
        steps_per_episode,
        seed,
        commit_threshold,
        commit_cooldown,
        negative_reward_required,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
/// Runs run L2 benchmark scenario with gate and returns its result.
pub fn run_l2_benchmark_scenario_with_gate(
    scenario: &str,
    runs: u32,
    episodes: u32,
    steps_per_episode: u32,
    seed: u64,
    commit_threshold: f64,
    commit_cooldown_steps: u64,
    negative_reward_required: u32,
    experiment: Option<L2ExperimentSettings>,
) -> Result<L2BenchmarkReport> {
    let scenario = match scenario {
        "stable" | "nonstationary" | "degraded" | "fixedpoint" | "regime_shift"
        | "cyclic_shift" => scenario,
        other => {
            return Err(crate::error::OmegaError::Config(format!(
                "unknown benchmark scenario: {other}"
            )))
        }
    };
    let runs = runs.max(1);
    let mut paired_runs = Vec::with_capacity(runs as usize);

    for i in 0..runs {
        let run_seed = seed.wrapping_add(i as u64);
        let base_dir = temp_dir().join(format!(
            "omega-l2-benchmark-{}-{}-base",
            std::process::id(),
            crate::new_uuid()
        ));
        let treatment_dir = temp_dir().join(format!(
            "omega-l2-benchmark-{}-{}-l2",
            std::process::id(),
            crate::new_uuid()
        ));
        std::fs::create_dir_all(&base_dir)
            .map_err(|error| crate::error::OmegaError::Persist(error.to_string()))?;
        std::fs::create_dir_all(&treatment_dir)
            .map_err(|error| crate::error::OmegaError::Persist(error.to_string()))?;
        let base_path = base_dir.join("state.json");
        let treatment_path = treatment_dir.join("state.json");

        let mut base = Kernel::with_bandit_ucb(&base_path);
        let mut l2 = Kernel::with_bandit_ucb(&treatment_path);
        for branch in [&mut base, &mut l2] {
            branch.set_autosave(false);
            branch.set_auto_checkpoint_on_patch(false);
            branch.set_dump_trajectory(false);
            branch.inner_mut().l1.self_modify_enabled = true;
            branch
                .inner_mut()
                .l1
                .store
                .active
                .insert("cognitive_rules".into(), "self-model bias damp rule".into());
            branch.inner_mut().l2.detector.window = 2;
            branch.inner_mut().l2.detector.pred_threshold = 0.30;
            branch.inner_mut().l2.detector.self_ref_threshold = 0.30;
            branch.inner_mut().l2.detector.cooldown_steps = 0;
            branch.inner_mut().l2.commit_threshold = commit_threshold.clamp(0.0, 1.0);
            branch.inner_mut().l2.commit_cooldown_steps = commit_cooldown_steps;
            branch.inner_mut().l2.negative_reward_required = negative_reward_required.max(1);
            branch.inner_mut().l2.configure_spectral_control(
                experiment
                    .as_ref()
                    .is_some_and(|settings| settings.spectral_control),
            );
            branch.inner_mut().l2.spectral_gate.configure_ablation(
                experiment
                    .as_ref()
                    .is_some_and(|settings| settings.purity_prior),
                experiment
                    .as_ref()
                    .is_some_and(|settings| settings.reverse_brake),
                experiment
                    .as_ref()
                    .is_some_and(|settings| settings.history_discount),
            );
            if matches!(scenario, "regime_shift" | "cyclic_shift") {
                let mut state = branch.inner_mut().l0.decision.snapshot();
                state.discount_factor = 0.85;
                branch.inner_mut().l0.decision.restore(state);
            }
        }
        // Only the intervention permission differs. Every other policy,
        // feedback, persistence, and environment parameter is paired.
        base.set_l2_enabled(false);
        l2.set_l2_enabled(true);

        // Both arms start from the same coherent policy context. This makes
        // fixed-point entry observable while preserving a fair intervention
        // comparison: only L2 is disabled in the baseline.
        base.inner_mut()
            .l1
            .store
            .active
            .insert("cognitive_rules".into(), "self-model bias damp rule".into());
        base.set_l2_enabled(false);
        base.inner_mut().l1.self_modify_enabled = true;
        if matches!(scenario, "regime_shift" | "cyclic_shift") {
            let mut state = base.inner_mut().l0.decision.snapshot();
            state.discount_factor = 0.85;
            base.inner_mut().l0.decision.restore(state);
        }
        let base_report = run_bandit_task_seeded_scenario(
            &mut base,
            episodes,
            steps_per_episode,
            run_seed,
            scenario,
            None,
        )?;
        cleanup_benchmark_files(&base_path);
        let treatment_report = run_bandit_task_seeded_scenario(
            &mut l2,
            episodes,
            steps_per_episode,
            run_seed,
            scenario,
            experiment.clone(),
        )?;
        cleanup_benchmark_files(&treatment_path);
        paired_runs.push(L2PairedRun {
            seed: run_seed,
            delta_mean_reward: treatment_report.mean_reward - base_report.mean_reward,
            delta_best_arm_rate: treatment_report.best_arm_rate - base_report.best_arm_rate,
            delta_error_delta: (treatment_report.final_avg_error
                - treatment_report.initial_avg_error)
                - (base_report.final_avg_error - base_report.initial_avg_error),
            treatment_influenced_l0: treatment_report.committed_policies_applied > 0
                || treatment_report.l2_nudges > 0,
            baseline: base_report,
            treatment: treatment_report,
        });
    }

    let baseline: Vec<_> = paired_runs.iter().map(|run| run.baseline.clone()).collect();
    let treatment: Vec<_> = paired_runs
        .iter()
        .map(|run| run.treatment.clone())
        .collect();
    let baseline = aggregate(&baseline);
    let treatment = aggregate(&treatment);
    let reward_differences: Vec<_> = paired_runs
        .iter()
        .map(|run| run.delta_mean_reward)
        .collect();
    let best_arm_differences: Vec<_> = paired_runs
        .iter()
        .map(|run| run.delta_best_arm_rate)
        .collect();
    let paired_reward_difference = paired_difference(&reward_differences);
    let paired_best_arm_difference = paired_difference(&best_arm_differences);
    let l0_influenced_runs = paired_runs
        .iter()
        .filter(|run| run.treatment_influenced_l0)
        .count() as u32;
    Ok(L2BenchmarkReport {
        scenario: scenario.into(),
        episodes,
        steps_per_episode,
        runs,
        seed,
        delta_mean_reward: treatment.mean_reward - baseline.mean_reward,
        delta_best_arm_rate: treatment.best_arm_rate - baseline.best_arm_rate,
        delta_error_decrease_rate: treatment.error_decrease_rate - baseline.error_decrease_rate,
        paired_reward_difference,
        paired_best_arm_difference,
        paired_reward_bootstrap: bootstrap_difference(&reward_differences, seed ^ 0x4c32),
        paired_best_arm_bootstrap: bootstrap_difference(&best_arm_differences, seed ^ 0x4241),
        l0_influenced_runs,
        baseline_l2_disabled: baseline,
        treatment_l2_enabled: treatment,
        paired_runs,
    })
}

/// Run a 2x2 factorial comparison of independent L1/L2 intervention gates.
/// Arm order is L0, L1-only, L2-only, and L1+L2. Each position in a seeded
/// environment consumes one random number, providing common random numbers
/// across arms without changing the existing task environment.
#[allow(clippy::too_many_arguments)]
pub fn run_l1_l2_factorial_benchmark(
    scenario: &str,
    runs: u32,
    episodes: u32,
    steps_per_episode: u32,
    seed: u64,
    commit_threshold: f64,
    commit_cooldown_steps: u64,
    negative_reward_required: u32,
) -> Result<FactorialBenchmarkReport> {
    if !matches!(
        scenario,
        "stable" | "nonstationary" | "degraded" | "fixedpoint" | "regime_shift" | "cyclic_shift"
    ) {
        return Err(crate::error::OmegaError::Config(format!(
            "unknown benchmark scenario: {scenario}"
        )));
    }
    let runs = runs.max(1);
    let mut paired_runs = Vec::with_capacity(runs as usize);
    for index in 0..runs {
        let run_seed = seed.wrapping_add(index as u64);
        let mut arm_reports = Vec::with_capacity(FactorialArm::ALL.len());
        for arm in FactorialArm::ALL {
            let directory = temp_dir().join(format!(
                "omega-l1-l2-factorial-{}-{}-{}",
                std::process::id(),
                crate::new_uuid(),
                arm.label()
            ));
            std::fs::create_dir_all(&directory)
                .map_err(|error| crate::error::OmegaError::Persist(error.to_string()))?;
            let path = directory.join("state.json");
            let mut kernel = Kernel::with_bandit_ucb(&path);
            kernel.set_autosave(false);
            kernel.set_auto_checkpoint_on_patch(false);
            kernel.set_dump_trajectory(false);
            kernel.inner_mut().l1.self_modify_enabled = arm.l1_enabled();
            kernel.inner_mut().l1.shadow_mode = false;
            kernel
                .inner_mut()
                .l1
                .store
                .active
                .insert("cognitive_rules".into(), "self-model bias damp rule".into());
            kernel.inner_mut().l2.detector.window = 2;
            kernel.inner_mut().l2.detector.pred_threshold = 0.30;
            kernel.inner_mut().l2.detector.self_ref_threshold = 0.30;
            kernel.inner_mut().l2.detector.cooldown_steps = 0;
            kernel.inner_mut().l2.commit_threshold = commit_threshold.clamp(0.0, 1.0);
            kernel.inner_mut().l2.commit_cooldown_steps = commit_cooldown_steps;
            kernel.inner_mut().l2.negative_reward_required = negative_reward_required.max(1);
            kernel.inner_mut().l2.configure_spectral_control(false);
            if matches!(scenario, "regime_shift" | "cyclic_shift") {
                let mut state = kernel.inner_mut().l0.decision.snapshot();
                state.discount_factor = 0.85;
                kernel.inner_mut().l0.decision.restore(state);
            }
            kernel.set_l2_enabled(arm.l2_enabled());
            let report = run_bandit_task_seeded_scenario(
                &mut kernel,
                episodes,
                steps_per_episode,
                run_seed,
                scenario,
                None,
            );
            cleanup_benchmark_files(&path);
            arm_reports.push(report?);
        }
        let arms: [BanditReport; 4] = arm_reports.try_into().map_err(|_| {
            crate::error::OmegaError::Memory("factorial benchmark requires four arms".into())
        })?;
        let l1_reward_delta = arms[1].mean_reward - arms[0].mean_reward;
        let l2_reward_delta = arms[2].mean_reward - arms[0].mean_reward;
        let joint_reward_delta = arms[3].mean_reward - arms[0].mean_reward;
        let interaction_reward_delta =
            arms[3].mean_reward - arms[2].mean_reward - arms[1].mean_reward + arms[0].mean_reward;
        paired_runs.push(FactorialRun {
            seed: run_seed,
            arms,
            l1_reward_delta,
            l2_reward_delta,
            joint_reward_delta,
            interaction_reward_delta,
        });
    }
    let aggregates = FactorialArm::ALL.map(|arm| {
        let reports: Vec<_> = paired_runs
            .iter()
            .map(|run| run.arms[arm.index()].clone())
            .collect();
        aggregate(&reports)
    });
    let [l1_effect, l2_effect, joint_effect, interaction_effect] =
        factorial_effects(&paired_runs, seed);
    Ok(FactorialBenchmarkReport {
        scenario: scenario.into(),
        episodes,
        steps_per_episode,
        runs,
        seed,
        arm_order: FactorialArm::ALL,
        aggregates,
        l1_effect,
        l2_effect,
        joint_effect,
        interaction_effect,
        paired_runs,
    })
}

/// Execute the preregistered discovery/validation L2-only gain matrix. The
/// factorial reports retain L1 and interaction diagnostics, but only L2-L0
/// participates in the gain verdict. No controller setting is tuned here.
pub fn run_l2_gain_matrix(
    runs: u32,
    episodes: u32,
    steps_per_episode: u32,
) -> Result<L2GainMatrixReport> {
    if runs < 2 || episodes == 0 || steps_per_episode == 0 {
        return Err(crate::error::OmegaError::Config(
            "gain matrix requires at least two paired seeds and nonzero horizon".into(),
        ));
    }
    let mut reports = Vec::with_capacity(L2_GAIN_SCENARIOS.len() * 2);
    for seed in [L2_GAIN_DISCOVERY_SEED, L2_GAIN_VALIDATION_SEED] {
        for scenario in L2_GAIN_SCENARIOS {
            let negative_reward_required = if scenario == "stable" { 5 } else { 3 };
            reports.push(run_l1_l2_factorial_benchmark(
                scenario,
                runs,
                episodes,
                steps_per_episode,
                seed,
                0.35,
                3,
                negative_reward_required,
            )?);
        }
    }
    let assessment = assess_l2_gain_matrix(&reports)?;
    let kernel_runs = runs as u64 * L2_GAIN_SCENARIOS.len() as u64 * 2 * 4;
    Ok(L2GainMatrixReport {
        schema_version: 1,
        design: "paired_l1_l2_factorial_discovery_validation_v1".into(),
        runs_per_scenario: runs,
        episodes,
        steps_per_episode,
        scenarios: L2_GAIN_SCENARIOS,
        discovery_seed: L2_GAIN_DISCOVERY_SEED,
        validation_seed: L2_GAIN_VALIDATION_SEED,
        kernel_runs,
        decision_steps: kernel_runs * episodes as u64 * steps_per_episode as u64,
        reports,
        assessment,
    })
}
