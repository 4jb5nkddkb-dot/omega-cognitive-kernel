use super::*;
use std::env::temp_dir;

#[test]
fn gain_matrix_has_fixed_independent_design_and_replay() {
    let first = run_l2_gain_matrix(2, 8, 8).unwrap();
    let second = run_l2_gain_matrix(2, 8, 8).unwrap();
    assert_eq!(
        serde_json::to_vec(&first).unwrap(),
        serde_json::to_vec(&second).unwrap()
    );
    assert_eq!(first.schema_version, 1);
    assert_eq!(first.reports.len(), 8);
    assert_eq!(first.kernel_runs, 64);
    assert_eq!(first.decision_steps, 4_096);
    assert_ne!(first.discovery_seed, first.validation_seed);
    assert!(first.discovery_seed + first.runs_per_scenario as u64 <= first.validation_seed);
    for report in &first.reports {
        assert_eq!(report.runs, 2);
        assert_eq!(report.arm_order, FactorialArm::ALL);
        for pair in &report.paired_runs {
            for (arm, arm_report) in FactorialArm::ALL.iter().zip(&pair.arms) {
                assert!(arm_report.mean_reward.is_finite());
                assert!(arm_report.mean_adjusted_reward.is_finite());
                if !arm.l1_enabled() {
                    assert_eq!(arm_report.patches_accepted, 0);
                    assert_eq!(arm_report.l1_rollback_count, 0);
                }
                if !arm.l2_enabled() {
                    assert_eq!(arm_report.l2_proposals, 0);
                    assert_eq!(arm_report.l2_commits, 0);
                    assert_eq!(arm_report.committed_policies_applied, 0);
                    assert_eq!(arm_report.l2_rollback_count, 0);
                }
            }
        }
    }
    let mut missing_primary = first.reports.clone();
    missing_primary.retain(|report| {
        !(report.scenario == "regime_shift" && report.seed == L2_GAIN_VALIDATION_SEED)
    });
    assert!(assess_l2_gain_matrix(&missing_primary).is_err());
    let mut duplicate_primary = first.reports.clone();
    duplicate_primary[6] = duplicate_primary[2].clone();
    assert!(assess_l2_gain_matrix(&duplicate_primary).is_err());
    let mut missing_seed = first.reports.clone();
    missing_seed[2].paired_runs.pop();
    assert!(assess_l2_gain_matrix(&missing_seed).is_err());
    assert!(run_l2_gain_matrix(1, 8, 8).is_err());
    assert!(run_l2_gain_matrix(2, 0, 8).is_err());
    assert!(run_l2_gain_matrix(2, 8, 0).is_err());
}

#[test]
fn gain_verdict_requires_execution_discovery_validation_and_safety() {
    let mut matrix = run_l2_gain_matrix(2, 8, 8).unwrap();
    for report in &mut matrix.reports {
        for pair in &mut report.paired_runs {
            pair.arms[FactorialArm::L2.index()].committed_policies_applied = 1;
        }
        if report.scenario == "regime_shift" {
            report.l2_effect.reward = PairedMeanDifference {
                mean: 0.02,
                ci95_low: Some(0.01),
                ci95_high: Some(0.03),
            };
        }
        if report.scenario == "stable" {
            report.l2_effect.reward = PairedMeanDifference {
                mean: 0.0,
                ci95_low: Some(-0.005),
                ci95_high: Some(0.005),
            };
        }
    }
    let assessment = assess_l2_gain_matrix(&matrix.reports).unwrap();
    assert!(assessment.mechanism_precondition_met);
    assert!(assessment.reproducible_gain);

    let mut no_execution = matrix.clone();
    for report in &mut no_execution.reports {
        if report.scenario == "regime_shift" && report.seed == L2_GAIN_VALIDATION_SEED {
            for pair in &mut report.paired_runs {
                pair.arms[FactorialArm::L2.index()].committed_policies_applied = 0;
            }
        }
    }
    let assessment = assess_l2_gain_matrix(&no_execution.reports).unwrap();
    assert!(!assessment.mechanism_precondition_met);
    assert!(!assessment.reproducible_gain);
    assert!(assessment.conclusion.contains("No executed"));

    let mut failed_replication = matrix.clone();
    let validation = failed_replication
        .reports
        .iter_mut()
        .find(|report| report.scenario == "regime_shift" && report.seed == L2_GAIN_VALIDATION_SEED)
        .unwrap();
    validation.l2_effect.reward.ci95_low = Some(-0.01);
    let assessment = assess_l2_gain_matrix(&failed_replication.reports).unwrap();
    assert!(!assessment.validation_reproduced);
    assert!(!assessment.reproducible_gain);
    assert!(assessment.conclusion.contains("did not reproduce"));

    let mut unsafe_stable = matrix;
    let stable = unsafe_stable
        .reports
        .iter_mut()
        .find(|report| report.scenario == "stable" && report.seed == L2_GAIN_DISCOVERY_SEED)
        .unwrap();
    stable.l2_effect.reward.ci95_low = Some(-0.011);
    let assessment = assess_l2_gain_matrix(&unsafe_stable.reports).unwrap();
    assert!(!assessment.discovery_safety_passed);
    assert!(!assessment.reproducible_gain);
}

#[test]
fn preregistered_gain_defaults_are_large_and_unchanged() {
    assert_eq!(L2_GAIN_DEFAULT_RUNS, 30);
    assert_eq!(L2_GAIN_DEFAULT_EPISODES, 12);
    assert_eq!(L2_GAIN_DEFAULT_STEPS, 12);
    assert_eq!(L2_GAIN_DISCOVERY_SEED, 20261115);
    assert_eq!(L2_GAIN_VALIDATION_SEED, 20270001);
    assert_eq!(L2_GAIN_SCENARIOS.len(), 4);
    let kernel_runs = L2_GAIN_DEFAULT_RUNS as u64 * 4 * 2 * 4;
    assert_eq!(kernel_runs, 960);
    assert_eq!(
        kernel_runs * L2_GAIN_DEFAULT_EPISODES as u64 * L2_GAIN_DEFAULT_STEPS as u64,
        138_240
    );
}

fn test_path(label: &str) -> std::path::PathBuf {
    let dir = temp_dir().join(format!(
        "omega-task-{}-{}-{}",
        std::process::id(),
        label,
        crate::new_uuid()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("state.json")
}

#[test]
fn factorial_benchmark_is_deterministic_and_separates_gates() {
    let run = || run_l1_l2_factorial_benchmark("regime_shift", 2, 8, 8, 73, 0.35, 3, 3).unwrap();
    let first = run();
    let second = run();
    assert_eq!(
        serde_json::to_vec(&first).unwrap(),
        serde_json::to_vec(&second).unwrap()
    );
    assert_eq!(first.arm_order, FactorialArm::ALL);
    for pair in &first.paired_runs {
        for (arm, report) in FactorialArm::ALL.iter().zip(&pair.arms) {
            if !arm.l1_enabled() {
                assert_eq!(report.patches_accepted, 0);
                assert_eq!(report.l1_rollback_count, 0);
            }
            if !arm.l2_enabled() {
                assert_eq!(report.l2_proposals, 0);
                assert_eq!(report.l2_commits, 0);
                assert_eq!(report.committed_policies_applied, 0);
                assert_eq!(report.l2_rollback_count, 0);
                assert_eq!(report.l1_blocked_by_l2_count, 0);
            }
            assert!(report.mean_adjusted_reward.is_finite());
        }
        let values = [
            pair.arms[0].mean_reward,
            pair.arms[1].mean_reward,
            pair.arms[2].mean_reward,
            pair.arms[3].mean_reward,
        ];
        assert_eq!(pair.l1_reward_delta, values[1] - values[0]);
        assert_eq!(pair.l2_reward_delta, values[2] - values[0]);
        assert_eq!(pair.joint_reward_delta, values[3] - values[0]);
        assert_eq!(
            pair.interaction_reward_delta,
            values[3] - values[2] - values[1] + values[0]
        );
    }
    assert!(first
        .paired_runs
        .iter()
        .any(|pair| pair.arms[1].patches_accepted > 0));
    assert!(first
        .paired_runs
        .iter()
        .any(|pair| pair.arms[3].l1_blocked_by_l2_count > 0));
}

#[test]
fn factorial_effect_uses_four_arm_interaction_contrast() {
    let report =
        run_l1_l2_factorial_benchmark("nonstationary", 3, 8, 8, 20261115, 0.35, 3, 3).unwrap();
    for (effect, selector) in [
        (&report.l1_effect, 0),
        (&report.l2_effect, 1),
        (&report.joint_effect, 2),
        (&report.interaction_effect, 3),
    ] {
        let differences = factorial_differences(&report.paired_runs, |arm| arm.mean_reward);
        assert_eq!(effect.reward, paired_difference(&differences[selector]));
    }
    assert!(run_l1_l2_factorial_benchmark("invalid", 1, 1, 1, 1, 0.35, 3, 3).is_err());
}

#[test]
fn score_aggregation_and_json_ignore_hash_map_iteration_order() {
    let path = test_path("aggregate-order");
    let mut kernel = Kernel::with_bandit_ucb(&path);
    kernel.set_autosave(false);
    kernel.set_auto_checkpoint_on_patch(false);
    kernel.set_dump_trajectory(false);
    let mut left =
        run_bandit_task_seeded_scenario(&mut kernel, 2, 4, 73, "regime_shift", None).unwrap();
    let mut right = left.clone();
    left.final_score_breakdown = BTreeMap::from_iter([
        ("a".into(), 1.0e16),
        ("b".into(), 1.0),
        ("c".into(), -1.0e16),
    ]);
    right.final_score_breakdown = BTreeMap::from_iter([
        ("c".into(), -1.0e16),
        ("b".into(), 1.0),
        ("a".into(), 1.0e16),
    ]);
    assert_eq!(
        serde_json::to_vec(&left).unwrap(),
        serde_json::to_vec(&right).unwrap()
    );

    let mut reverse = right.clone();
    reverse.seed = left.seed.wrapping_add(1);
    let forward = aggregate(&[left.clone(), right.clone()]);
    let backward = aggregate(&[reverse, left]);
    assert_eq!(
        forward.mean_final_score_breakdown["a"],
        backward.mean_final_score_breakdown["a"]
    );
    assert_eq!(
        forward.mean_final_score_breakdown["b"],
        backward.mean_final_score_breakdown["b"]
    );
    assert_eq!(
        forward.mean_final_score_breakdown["c"],
        backward.mean_final_score_breakdown["c"]
    );
    assert_eq!(
        serde_json::to_vec(&forward.mean_final_score_breakdown).unwrap(),
        serde_json::to_vec(&backward.mean_final_score_breakdown).unwrap()
    );
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn bandit_runs() {
    let path = test_path("bandit");
    let mut k = Kernel::with_state_path(&path);
    k.set_autosave(false);
    let report = run_bandit_task_seeded(&mut k, 4, 3, 42).unwrap();
    assert_eq!(report.episodes, 4);
    assert!(report.mean_reward >= 0.0);
    assert!(report.strategy_count >= 1);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn reward_feeds_strategy_memory() {
    let path = test_path("reward");
    let mut k = Kernel::with_state_path(&path);
    k.set_autosave(false);
    k.set_auto_checkpoint_on_patch(false);
    let before = k.inner().l0.memory.strategy.retrieve("", 20).len();
    let report = run_bandit_task_seeded(&mut k, 3, 4, 7).unwrap();
    let after = k.inner().l0.memory.strategy.retrieve("", 20);
    assert!(after.len() >= before);
    assert!(after.iter().any(|s| s.success_count + s.fail_count > 0));
    assert_eq!(report.strategy_count, after.len());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn seeded_bandit_is_deterministic() {
    let p1 = test_path("deterministic-a");
    let p2 = test_path("deterministic-b");
    let mut k1 = Kernel::with_state_path(&p1);
    let mut k2 = Kernel::with_state_path(&p2);
    k1.set_autosave(false);
    k2.set_autosave(false);
    k1.set_auto_checkpoint_on_patch(false);
    k2.set_auto_checkpoint_on_patch(false);
    let r1 = run_bandit_task_seeded(&mut k1, 5, 3, 12345).unwrap();
    let r2 = run_bandit_task_seeded(&mut k2, 5, 3, 12345).unwrap();
    assert_eq!(r1.mean_reward, r2.mean_reward);
    assert_eq!(r1.best_arm_rate, r2.best_arm_rate);
    assert_eq!(r1.strategy_count, r2.strategy_count);
    let _ = std::fs::remove_file(&p1);
    let _ = std::fs::remove_file(&p2);
}

#[test]
fn bandit_reports_strategy_decay_metrics() {
    let path = test_path("decay");
    let mut k = Kernel::with_state_path(&path);
    k.set_autosave(false);
    k.set_auto_checkpoint_on_patch(false);
    // Longer run so some strategies go idle
    let report = run_bandit_task_seeded(&mut k, 6, 5, 99).unwrap();
    assert!(report.strategy_count >= 1);
    assert!(report.mean_strategy_weight > 0.0);
    // max_idle_steps should be tracked (may be 0 if all actions stay hot)
    let _ = report.max_idle_steps;
    let _ = std::fs::remove_file(&path);
}

#[test]
fn regime_shift_benchmark_exposes_recovery_and_residual() {
    let report = run_l2_benchmark_scenario("regime_shift", 2, 8, 8, 73).unwrap();
    assert_eq!(report.scenario, "regime_shift");
    for branch in [&report.baseline_l2_disabled, &report.treatment_l2_enabled] {
        assert!(branch.recovery_rate >= 0.0 && branch.recovery_rate <= 1.0);
        assert!(branch.mean_final_dayan_residual.is_finite());
        assert!(branch.mean_l1_rollback_count >= 0.0);
        assert!(branch.mean_dwell_hold_count >= 0.0);
    }
    assert!(report.treatment_l2_enabled.mean_dwell_hold_count > 0.0);
}

#[test]
fn diagnostic_statistics_and_paired_replay_are_deterministic() {
    let ranks = ranks(&[0.2, 0.1, 0.2, 0.4]);
    assert_eq!(ranks, vec![2.5, 1.0, 2.5, 4.0]);
    assert!(pearson(&[1.0, 1.0], &[0.0, 1.0]).is_none());
    let constant = correlation(&[(0.0, 0.0); 8]);
    assert_eq!(constant.pearson, None);
    assert_eq!(constant.spearman, None);
    let settings = L2ExperimentSettings {
        spectral_control: true,
        purity_prior: true,
        reverse_brake: true,
        history_discount: true,
    };
    let first = run_l2_benchmark_scenario_with_gate(
        "regime_shift",
        2,
        8,
        8,
        20261115,
        0.35,
        3,
        3,
        Some(settings.clone()),
    )
    .unwrap();
    let second = run_l2_benchmark_scenario_with_gate(
        "regime_shift",
        2,
        8,
        8,
        20261115,
        0.35,
        3,
        3,
        Some(settings),
    )
    .unwrap();
    let json = |report: &L2BenchmarkReport| serde_json::to_value(report).unwrap();
    let first_json = json(&first);
    let second_json = json(&second);
    if first_json != second_json {
        fn first_difference<'a>(
            path: &str,
            left: &'a serde_json::Value,
            right: &'a serde_json::Value,
        ) -> Option<(String, &'a serde_json::Value, &'a serde_json::Value)> {
            match (left, right) {
                (serde_json::Value::Object(left), serde_json::Value::Object(right)) => {
                    let mut keys: Vec<_> = left.keys().chain(right.keys()).collect();
                    keys.sort_unstable();
                    keys.dedup();
                    keys.into_iter().find_map(|key| {
                        first_difference(
                            &format!("{path}.{key}"),
                            left.get(key).unwrap_or(&serde_json::Value::Null),
                            right.get(key).unwrap_or(&serde_json::Value::Null),
                        )
                    })
                }
                (serde_json::Value::Array(left), serde_json::Value::Array(right)) => {
                    (0..left.len().max(right.len())).find_map(|index| {
                        first_difference(
                            &format!("{path}[{index}]"),
                            left.get(index).unwrap_or(&serde_json::Value::Null),
                            right.get(index).unwrap_or(&serde_json::Value::Null),
                        )
                    })
                }
                _ if left == right => None,
                _ => Some((path.to_string(), left, right)),
            }
        }
        panic!(
            "replay mismatch: {:?}",
            first_difference("$", &first_json, &second_json)
        );
    }
    assert_eq!(
        serde_json::to_vec(&first).unwrap(),
        serde_json::to_vec(&second).unwrap()
    );
    for (left, right) in first.paired_runs.iter().zip(&second.paired_runs) {
        for (a, b) in [
            (&left.baseline, &right.baseline),
            (&left.treatment, &right.treatment),
        ] {
            assert_eq!(a.mean_reward, b.mean_reward);
            assert_eq!(a.best_arm_rate, b.best_arm_rate);
            assert_eq!(a.action_switches, b.action_switches);
            assert_eq!(a.patches_accepted, b.patches_accepted);
            assert_eq!(a.diagnostics, b.diagnostics);
        }
    }
    for run in first.paired_runs.iter().map(|run| &run.treatment) {
        let pipeline = run.pipeline.as_ref().unwrap();
        assert_eq!(pipeline.proposals, run.l2_commits as u64);
        for sample in run.diagnostics.as_ref().unwrap() {
            assert_eq!(sample.dry_run_treatment_arm, Some(sample.selected_arm));
        }
    }
    let run = &first.paired_runs[0].treatment;
    assert_eq!(run.pipeline.as_ref().unwrap().observations, 64);
    assert_eq!(run.diagnostics.as_ref().unwrap().len(), 64);
    assert!(run.signals.as_ref().unwrap().bias_to_next_reward.samples > 0);
}

#[test]
fn diagnostics_do_not_change_the_paired_run() {
    let settings = L2ExperimentSettings::default();
    let plain =
        run_l2_benchmark_scenario_with_gate("nonstationary", 3, 8, 8, 20261115, 0.35, 3, 3, None)
            .unwrap();
    let observed = run_l2_benchmark_scenario_with_gate(
        "nonstationary",
        3,
        8,
        8,
        20261115,
        0.35,
        3,
        3,
        Some(settings),
    )
    .unwrap();
    let without_diagnostics = |report: &L2BenchmarkReport| {
        let mut value = serde_json::to_value(report).unwrap();
        for pair in value["paired_runs"].as_array_mut().unwrap() {
            for branch in ["baseline", "treatment"] {
                let branch = &mut pair[branch];
                for field in ["pipeline", "diagnostics", "signals", "experiment"] {
                    branch.as_object_mut().unwrap().remove(field);
                }
            }
        }
        value
    };
    assert_eq!(without_diagnostics(&plain), without_diagnostics(&observed));
}

#[test]
fn l2_benchmark_is_paired_and_reports_intervention_limits() {
    let report = run_l2_benchmark(1, 8, 8, 42).unwrap();
    assert_eq!(report.runs, 1);
    assert_eq!(report.baseline_l2_disabled.mean_l2_nudges, 0.0);
    assert_eq!(report.baseline_l2_disabled.mean_l2_proposals, 0.0);
    assert_eq!(report.baseline_l2_disabled.mean_l2_commits, 0.0);
    assert_eq!(
        report.baseline_l2_disabled.mean_committed_policies_applied,
        0.0
    );
    assert!(report.treatment_l2_enabled.mean_final_alignment_score > 0.0);
    assert!(report.treatment_l2_enabled.mean_dwell_hold_count > 0.0);
    // A proposal/cache hit is not evidence that L2 influenced L0. Any
    // actual commit must be attributed to its immutable applied snapshot.
    assert_eq!(report.paired_reward_difference.ci95_low, None);
    assert_eq!(report.paired_reward_difference.ci95_high, None);
    assert_eq!(report.paired_runs.len(), 1);
    let paired = &report.paired_runs[0];
    let treatment_influenced_l0 =
        paired.treatment.committed_policies_applied > 0 || paired.treatment.l2_nudges > 0;
    assert_eq!(
        report.l0_influenced_runs,
        u32::from(treatment_influenced_l0)
    );
    assert_eq!(paired.seed, 42);
    assert_eq!(
        paired.delta_mean_reward,
        paired.treatment.mean_reward - paired.baseline.mean_reward
    );
    assert_eq!(
        paired.delta_best_arm_rate,
        paired.treatment.best_arm_rate - paired.baseline.best_arm_rate
    );
    assert_eq!(paired.treatment_influenced_l0, treatment_influenced_l0);
    for metrics in &paired.treatment.expert_metrics {
        assert_eq!(metrics.committed, metrics.applied + metrics.not_applied);
        if metrics.applied == 0 {
            assert_eq!(metrics.reward_sum, 0.0);
        }
    }
    assert!(
        report.treatment_l2_enabled.mean_committed_policies_applied
            <= report.treatment_l2_enabled.mean_l2_commits
    );
}

#[test]
fn closed_loop_comparison_shows_adaptation_over_baseline() {
    let report = run_closed_loop_comparison_benchmark(150);
    assert_eq!(report.rows.len(), 3);
    let baseline = &report.rows[0];
    let l1 = &report.rows[1];
    let guarded = &report.rows[2];
    assert!(l1.drift_mean_error < baseline.drift_mean_error);
    assert!(guarded.drift_mean_error < baseline.drift_mean_error);
    assert!(baseline.drift_recovery_steps.is_none());
    assert!(guarded.drift_recovery_steps.is_some());
}
