//! Aggregation, correlation, paired-difference, bootstrap, and gain-matrix statistics.

use super::bandit::Rng;
use super::types::{
    BanditReport, CorrelationDiagnostic, FactorialArm, FactorialBenchmarkReport, FactorialEffect,
    FactorialRun, L2BenchmarkAggregate, L2DiagnosticSample, L2ExpertMetrics, L2GainAssessment,
    L2GainScenarioAssessment, L2GainSeedSet, L2SignalDiagnostics, PairedMeanDifference,
    L2_GAIN_DISCOVERY_SEED, L2_GAIN_SCENARIOS, L2_GAIN_VALIDATION_SEED,
};
use crate::error::Result;
use alloc::collections::BTreeMap;

pub(super) fn assess_gain_scenario(report: &FactorialBenchmarkReport) -> L2GainScenarioAssessment {
    let executed_interventions = report
        .paired_runs
        .iter()
        .map(|run| run.arms[FactorialArm::L2.index()].committed_policies_applied)
        .sum();
    L2GainScenarioAssessment {
        reward_ci95_lower_positive: report
            .l2_effect
            .reward
            .ci95_low
            .is_some_and(|low| low > 0.0),
        stable_loss_within_tolerance: report
            .l2_effect
            .reward
            .ci95_low
            .is_some_and(|low| low >= -0.01),
        executed_interventions,
    }
}

pub(super) fn gain_conclusion(assessment: &L2GainAssessment) -> String {
    if assessment.reproducible_gain {
        "L2-only reward gain reproduced within this fixture and seed matrix".into()
    } else if !assessment.mechanism_precondition_met {
        "No executed L2 intervention; reward differences cannot demonstrate an L2 gain".into()
    } else if assessment.discovery_primary_passed && !assessment.validation_reproduced {
        "Discovery gain did not reproduce on the independent validation seeds".into()
    } else {
        "The preregistered reward criterion did not demonstrate a reproducible L2 gain".into()
    }
}

pub(super) fn assess_l2_gain_matrix(
    reports: &[FactorialBenchmarkReport],
) -> Result<L2GainAssessment> {
    if reports.len() != L2_GAIN_SCENARIOS.len() * 2 {
        return Err(crate::error::OmegaError::Memory(format!(
            "gain assessment requires {} reports, got {}",
            L2_GAIN_SCENARIOS.len() * 2,
            reports.len()
        )));
    }
    for seed_set in [L2GainSeedSet::Discovery, L2GainSeedSet::Validation] {
        for scenario in L2_GAIN_SCENARIOS {
            let expected_seed = match seed_set {
                L2GainSeedSet::Discovery => L2_GAIN_DISCOVERY_SEED,
                L2GainSeedSet::Validation => L2_GAIN_VALIDATION_SEED,
            };
            let matching: Vec<_> = reports
                .iter()
                .filter(|report| report.scenario == scenario && report.seed == expected_seed)
                .collect();
            if matching.len() != 1 {
                return Err(crate::error::OmegaError::Memory(format!(
                    "gain assessment requires one {seed_set:?} report for {scenario}"
                )));
            }
            let report = matching[0];
            if report.runs < 2 || report.paired_runs.len() != report.runs as usize {
                return Err(crate::error::OmegaError::Memory(
                    "gain report has incomplete paired seeds".into(),
                ));
            }
            for (index, pair) in report.paired_runs.iter().enumerate() {
                if pair.seed != expected_seed.wrapping_add(index as u64) {
                    return Err(crate::error::OmegaError::Memory(
                        "gain report has missing, duplicate, or reordered seeds".into(),
                    ));
                }
            }
        }
    }
    let find = |seed_set: L2GainSeedSet, scenario: &str| {
        let expected_seed = match seed_set {
            L2GainSeedSet::Discovery => L2_GAIN_DISCOVERY_SEED,
            L2GainSeedSet::Validation => L2_GAIN_VALIDATION_SEED,
        };
        reports
            .iter()
            .find(|report| report.scenario == scenario && report.seed == expected_seed)
            .ok_or_else(|| {
                crate::error::OmegaError::Memory(format!(
                    "missing {seed_set:?} gain report for {scenario}"
                ))
            })
    };
    let discovery = find(L2GainSeedSet::Discovery, "regime_shift")?;
    let validation = find(L2GainSeedSet::Validation, "regime_shift")?;
    let discovery_stable = find(L2GainSeedSet::Discovery, "stable")?;
    let validation_stable = find(L2GainSeedSet::Validation, "stable")?;
    let discovery = assess_gain_scenario(discovery);
    let validation = assess_gain_scenario(validation);
    let discovery_stable = assess_gain_scenario(discovery_stable);
    let validation_stable = assess_gain_scenario(validation_stable);
    let mechanism_precondition_met =
        discovery.executed_interventions > 0 && validation.executed_interventions > 0;
    let mut assessment = L2GainAssessment {
        primary_scenario: "regime_shift".into(),
        safety_scenario: "stable".into(),
        stable_loss_tolerance: 0.01,
        mechanism_precondition_met,
        discovery_primary_passed: discovery.reward_ci95_lower_positive,
        validation_reproduced: validation.reward_ci95_lower_positive,
        discovery_safety_passed: discovery_stable.stable_loss_within_tolerance,
        validation_safety_passed: validation_stable.stable_loss_within_tolerance,
        reproducible_gain: false,
        conclusion: String::new(),
        discovery,
        validation,
    };
    assessment.reproducible_gain = assessment.mechanism_precondition_met
        && assessment.discovery_primary_passed
        && assessment.validation_reproduced
        && assessment.discovery_safety_passed
        && assessment.validation_safety_passed;
    assessment.conclusion = gain_conclusion(&assessment);
    Ok(assessment)
}

pub(super) fn factorial_differences<F>(runs: &[FactorialRun], value: F) -> [Vec<f64>; 4]
where
    F: Fn(&BanditReport) -> f64,
{
    let mut differences = core::array::from_fn(|_| Vec::with_capacity(runs.len()));
    for run in runs {
        let values = [
            value(&run.arms[0]),
            value(&run.arms[1]),
            value(&run.arms[2]),
            value(&run.arms[3]),
        ];
        differences[0].push(values[1] - values[0]);
        differences[1].push(values[2] - values[0]);
        differences[2].push(values[3] - values[0]);
        differences[3].push(values[3] - values[2] - values[1] + values[0]);
    }
    differences
}

pub(super) fn factorial_effects(runs: &[FactorialRun], seed: u64) -> [FactorialEffect; 4] {
    let reward = factorial_differences(runs, |report| report.mean_reward);
    let best_arm = factorial_differences(runs, |report| report.best_arm_rate);
    let adjusted = factorial_differences(runs, |report| report.mean_adjusted_reward);
    core::array::from_fn(|effect| FactorialEffect {
        reward: paired_difference(&reward[effect]),
        reward_bootstrap: bootstrap_difference(
            &reward[effect],
            seed ^ 0x4c314c32 ^ (effect as u64),
        ),
        best_arm_rate: paired_difference(&best_arm[effect]),
        adjusted_reward: paired_difference(&adjusted[effect]),
    })
}

pub(super) fn aggregate(reports: &[BanditReport]) -> L2BenchmarkAggregate {
    let shift_events = reports
        .first()
        .map(|r| match r.scenario.as_str() {
            "regime_shift" => 1,
            "cyclic_shift" => {
                r.episodes
                    .saturating_mul(r.steps_per_episode)
                    .saturating_sub(1)
                    / 12
            }
            _ => 0,
        })
        .unwrap_or(0);
    let runs = reports.len() as u32;
    if reports.is_empty() {
        return L2BenchmarkAggregate {
            runs,
            mean_reward: 0.0,
            mean_adjusted_reward: 0.0,
            best_arm_rate: 0.0,
            error_decrease_rate: 0.0,
            mean_initial_error: 0.0,
            mean_final_error: 0.0,
            mean_error_delta: 0.0,
            mean_patches_accepted: 0.0,
            mean_fixed_point_enters: 0.0,
            mean_fixed_point_exits: 0.0,
            mean_max_fixed_point_dwell: 0.0,
            mean_l2_nudges: 0.0,
            mean_l2_proposals: 0.0,
            mean_l2_commits: 0.0,
            mean_action_switches: 0.0,
            mean_post_commit_action_changes: 0.0,
            mean_post_commit_arm_changes: 0.0,
            mean_distinct_actions: 0.0,
            mean_l2_consequence_score: 0.0,
            mean_final_score_breakdown: BTreeMap::new(),
            mean_final_alignment_score: 0.0,
            mean_recovery_steps: None,
            recovery_rate: 0.0,
            mean_l1_rollback_count: 0.0,
            mean_l1_blocked_by_l2_count: 0.0,
            mean_l2_rollback_count: 0.0,
            dayan_convergence_rate: 0.0,
            mean_final_dayan_residual: 0.0,
            mean_dwell_hold_count: 0.0,
            mean_margin_hold_count: 0.0,
            mean_active_steps: 0.0,
            mean_committed_policies_applied: 0.0,
            mean_expert_committed: [0.0; 4],
            mean_expert_applied: [0.0; 4],
            mean_expert_not_applied: [0.0; 4],
            mean_expert_reward: [None; 4],
            mean_lyapunov_vetoes: 0.0,
            mean_meta_cache_hits: 0.0,
            recovery_event_rate: 0.0,
            mean_warm_recovery_steps: None,
            mean_residual_improvement: 0.0,
        };
    }
    let n = reports.len() as f64;
    let mean = |f: fn(&BanditReport) -> f64| reports.iter().map(f).sum::<f64>() / n;
    let mean_expert = |f: fn(&L2ExpertMetrics) -> f64, expert: usize| {
        reports
            .iter()
            .map(|report| f(&report.expert_metrics[expert]))
            .sum::<f64>()
            / n
    };
    L2BenchmarkAggregate {
        runs,
        mean_reward: mean(|r| r.mean_reward),
        mean_adjusted_reward: mean(|r| r.mean_adjusted_reward),
        best_arm_rate: mean(|r| r.best_arm_rate),
        error_decrease_rate: reports.iter().filter(|r| r.error_decreased).count() as f64 / n,
        mean_initial_error: mean(|r| r.initial_avg_error),
        mean_final_error: mean(|r| r.final_avg_error),
        mean_error_delta: mean(|r| r.final_avg_error - r.initial_avg_error),
        mean_patches_accepted: mean(|r| r.patches_accepted as f64),
        mean_fixed_point_enters: mean(|r| r.fixed_point_enters as f64),
        mean_fixed_point_exits: mean(|r| r.fixed_point_exits as f64),
        mean_max_fixed_point_dwell: mean(|r| r.max_fixed_point_dwell as f64),
        mean_l2_nudges: mean(|r| r.l2_nudges as f64),
        mean_l2_proposals: mean(|r| r.l2_proposals as f64),
        mean_l2_commits: mean(|r| r.l2_commits as f64),
        mean_action_switches: mean(|r| r.action_switches as f64),
        mean_post_commit_action_changes: mean(|r| r.post_commit_action_changes as f64),
        mean_post_commit_arm_changes: mean(|r| r.post_commit_arm_changes as f64),
        mean_distinct_actions: mean(|r| r.distinct_actions as f64),
        mean_l2_consequence_score: mean(|r| r.mean_l2_consequence_score),
        mean_final_score_breakdown: {
            // BTreeMap keeps each report's keys ordered. Accumulate in key order, then
            // sum across reports in the caller's deterministic report/seed order.
            let mut keys: Vec<&String> = reports
                .iter()
                .flat_map(|report| report.final_score_breakdown.keys())
                .collect();
            keys.sort_unstable();
            keys.dedup();
            keys.into_iter()
                .map(|key| {
                    let sum = reports
                        .iter()
                        .filter_map(|report| report.final_score_breakdown.get(key))
                        .sum::<f64>();
                    (key.clone(), sum / n)
                })
                .collect()
        },
        mean_final_alignment_score: mean(|r| r.final_alignment_score),
        mean_recovery_steps: {
            let recovered: Vec<u32> = reports.iter().filter_map(|r| r.recovery_steps).collect();
            (!recovered.is_empty())
                .then(|| recovered.iter().sum::<u32>() as f64 / recovered.len() as f64)
        },
        recovery_rate: reports
            .iter()
            .filter(|r| r.recovery_steps.is_some())
            .count() as f64
            / n,
        mean_l1_rollback_count: mean(|r| r.l1_rollback_count as f64),
        mean_l1_blocked_by_l2_count: mean(|r| r.l1_blocked_by_l2_count as f64),
        mean_l2_rollback_count: mean(|r| r.l2_rollback_count as f64),
        dayan_convergence_rate: reports.iter().filter(|r| r.dayan_converged).count() as f64 / n,
        mean_final_dayan_residual: mean(|r| r.final_dayan_residual),
        mean_dwell_hold_count: mean(|r| r.dwell_hold_count as f64),
        mean_margin_hold_count: mean(|r| r.margin_hold_count as f64),
        mean_active_steps: mean(|r| r.active_steps as f64),
        mean_committed_policies_applied: mean(|r| r.committed_policies_applied as f64),
        mean_expert_committed: core::array::from_fn(|expert| {
            mean_expert(|metrics| metrics.committed as f64, expert)
        }),
        mean_expert_applied: core::array::from_fn(|expert| {
            mean_expert(|metrics| metrics.applied as f64, expert)
        }),
        mean_expert_not_applied: core::array::from_fn(|expert| {
            mean_expert(|metrics| metrics.not_applied as f64, expert)
        }),
        mean_expert_reward: core::array::from_fn(|expert| {
            let applied = reports
                .iter()
                .map(|r| r.expert_metrics[expert].applied)
                .sum::<u64>();
            (applied > 0).then(|| {
                reports
                    .iter()
                    .map(|r| r.expert_metrics[expert].reward_sum)
                    .sum::<f64>()
                    / applied as f64
            })
        }),
        mean_lyapunov_vetoes: mean(|r| r.lyapunov_vetoes as f64),
        mean_meta_cache_hits: mean(|r| r.meta_cache_hits as f64),
        recovery_event_rate: if shift_events == 0 {
            0.0
        } else {
            mean(|r| r.recovery_latencies.len() as f64) / shift_events as f64
        },
        mean_warm_recovery_steps: {
            let recovered: Vec<u32> = reports
                .iter()
                .flat_map(|r| &r.warm_recovery_latencies)
                .copied()
                .collect();
            (!recovered.is_empty())
                .then(|| recovered.iter().sum::<u32>() as f64 / recovered.len() as f64)
        },
        mean_residual_improvement: mean(|r| r.mean_residual_improvement),
    }
}

pub(super) fn paired_difference(differences: &[f64]) -> PairedMeanDifference {
    let n = differences.len() as f64;
    let mean = differences.iter().sum::<f64>() / n;
    if differences.len() < 2 {
        return PairedMeanDifference {
            mean,
            ci95_low: None,
            ci95_high: None,
        };
    }
    let variance = differences
        .iter()
        .map(|difference| (difference - mean).powi(2))
        .sum::<f64>()
        / (n - 1.0);
    // Student t critical values (df=1..30, two-sided 95%); normal for df>30.
    const T95: [f64; 30] = [
        12.706, 4.303, 3.182, 2.776, 2.571, 2.447, 2.365, 2.306, 2.262, 2.228, 2.201, 2.179, 2.160,
        2.145, 2.131, 2.120, 2.110, 2.101, 2.093, 2.086, 2.080, 2.074, 2.069, 2.064, 2.060, 2.056,
        2.052, 2.048, 2.045, 2.042,
    ];
    let df = differences.len() - 1;
    let critical = T95.get(df - 1).copied().unwrap_or(1.96);
    let half_width = critical * (variance / n).sqrt();
    PairedMeanDifference {
        mean,
        ci95_low: Some(mean - half_width),
        ci95_high: Some(mean + half_width),
    }
}

pub(super) fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

pub(super) fn pearson(x: &[f64], y: &[f64]) -> Option<f64> {
    if x.len() < 2 || x.len() != y.len() {
        return None;
    }
    let mx = mean(x);
    let my = mean(y);
    let numerator = x
        .iter()
        .zip(y)
        .map(|(a, b)| (a - mx) * (b - my))
        .sum::<f64>();
    let sx = x.iter().map(|a| (a - mx).powi(2)).sum::<f64>().sqrt();
    let sy = y.iter().map(|b| (b - my).powi(2)).sum::<f64>().sqrt();
    (sx > 0.0 && sy > 0.0).then_some(numerator / (sx * sy))
}

pub(super) fn ranks(values: &[f64]) -> Vec<f64> {
    let mut sorted: Vec<(usize, f64)> = values.iter().copied().enumerate().collect();
    sorted.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(core::cmp::Ordering::Equal));
    let mut ranks = vec![0.0; values.len()];
    let mut start = 0;
    while start < sorted.len() {
        let mut end = start + 1;
        while end < sorted.len() && sorted[end].1 == sorted[start].1 {
            end += 1;
        }
        let rank = (start + end - 1) as f64 / 2.0 + 1.0;
        for &(index, _) in &sorted[start..end] {
            ranks[index] = rank;
        }
        start = end;
    }
    ranks
}

pub(super) fn correlation(pairs: &[(f64, f64)]) -> CorrelationDiagnostic {
    let x: Vec<f64> = pairs.iter().map(|pair| pair.0).collect();
    let y: Vec<f64> = pairs.iter().map(|pair| pair.1).collect();
    let spearman = pearson(&ranks(&x), &ranks(&y));
    let spearman_bootstrap_ci95 = if pairs.len() >= 8 {
        let mut rng = Rng::new(0x53504541524d414e);
        let mut bootstrap = Vec::with_capacity(1_000);
        for _ in 0..1_000 {
            let mut sample_x = Vec::with_capacity(pairs.len());
            let mut sample_y = Vec::with_capacity(pairs.len());
            for _ in 0..pairs.len() {
                let index = ((rng.next_f64() * pairs.len() as f64) as usize).min(pairs.len() - 1);
                sample_x.push(x[index]);
                sample_y.push(y[index]);
            }
            if let Some(value) = pearson(&ranks(&sample_x), &ranks(&sample_y)) {
                bootstrap.push(value);
            }
        }
        bootstrap.sort_by(|a, b| a.partial_cmp(b).unwrap_or(core::cmp::Ordering::Equal));
        (bootstrap.len() >= 20).then(|| {
            [
                bootstrap[bootstrap.len() / 40],
                bootstrap[bootstrap.len() * 39 / 40],
            ]
        })
    } else {
        None
    };
    CorrelationDiagnostic {
        samples: pairs.len(),
        pearson: pearson(&x, &y),
        spearman,
        spearman_bootstrap_ci95,
    }
}

pub(super) fn signal_diagnostics(samples: &[L2DiagnosticSample]) -> L2SignalDiagnostics {
    let mut reward = Vec::new();
    let mut residual = Vec::new();
    let mut regime = Vec::new();
    let mut optimal = Vec::new();
    for pair in samples.windows(2) {
        let current = &pair[0];
        let next = &pair[1];
        if current.normalized_energy > 0.0 {
            reward.push((current.spectral_bias, next.reward));
        }
        optimal.push((current.spectral_bias, next.optimal_arm as f64));
        residual.push((current.convergence_residual, next.convergence_residual));
        regime.push((
            current.spectral_bias,
            f64::from(current.optimal_arm != next.optimal_arm),
        ));
    }
    L2SignalDiagnostics {
        bias_to_next_reward: correlation(&reward),
        residual_to_next_error: correlation(&residual),
        bias_to_regime_change: correlation(&regime),
        bias_to_next_optimal_arm: correlation(&optimal),
    }
}

pub(super) fn bootstrap_difference(differences: &[f64], seed: u64) -> PairedMeanDifference {
    let mean_difference = mean(differences);
    if differences.len() < 2 {
        return PairedMeanDifference {
            mean: mean_difference,
            ci95_low: None,
            ci95_high: None,
        };
    }
    let mut rng = Rng::new(seed);
    let mut means = Vec::with_capacity(2_000);
    let mut sample = vec![0.0; differences.len()];
    for _ in 0..2_000 {
        for value in &mut sample {
            let index =
                ((rng.next_f64() * differences.len() as f64) as usize).min(differences.len() - 1);
            *value = differences[index];
        }
        means.push(mean(&sample));
    }
    means.sort_by(|a, b| a.partial_cmp(b).unwrap_or(core::cmp::Ordering::Equal));
    PairedMeanDifference {
        mean: mean_difference,
        ci95_low: Some(means[(means.len() as f64 * 0.025) as usize]),
        ci95_high: Some(means[(means.len() as f64 * 0.975) as usize]),
    }
}
