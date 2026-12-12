use super::args::{Cli, Commands};
use omega_cognitive_kernel::api::run_closed_loop_matrix_benchmark;
use omega_cognitive_kernel::task::{
    run_closed_loop_comparison_benchmark, run_l1_l2_factorial_benchmark,
    run_l2_benchmark_scenario_with_gate, run_l2_gain_matrix, L2ExperimentSettings,
    L2_GAIN_DISCOVERY_SEED,
};

pub(crate) fn handle(cli: &Cli) -> anyhow::Result<()> {
    match &cli.command {
        Commands::BenchmarkL2 {
            scenario,
            runs,
            episodes,
            steps,
            seed,
            commit_threshold,
            commit_cooldown,
            negative_reward_required,
            spectral_control,
            no_purity_prior,
            no_reverse_brake,
            no_history_discount,
            diagnostics,
            json,
        } => {
            let commit_threshold =
                commit_threshold.unwrap_or(if scenario == "degraded" { 0.50 } else { 0.35 });
            let commit_cooldown = commit_cooldown.unwrap_or(3);
            let negative_reward_required =
                negative_reward_required.unwrap_or(if scenario == "stable" { 5 } else { 3 });
            let report = run_l2_benchmark_scenario_with_gate(
                scenario,
                *runs,
                *episodes,
                *steps,
                *seed,
                commit_threshold,
                commit_cooldown,
                negative_reward_required,
                (*spectral_control || *diagnostics).then_some(L2ExperimentSettings {
                    spectral_control: *spectral_control,
                    purity_prior: !*no_purity_prior,
                    reverse_brake: !*no_reverse_brake,
                    history_discount: !*no_history_discount,
                }),
            )?;
            if *json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                let base = &report.baseline_l2_disabled;
                let l2 = &report.treatment_l2_enabled;
                println!("L2 benchmark (same seeds, baseline vs treatment)");
                println!("runs              : {}", report.runs);
                println!("scenario          : {}", report.scenario);
                println!(
                    "episodes/steps    : {}/{}",
                    report.episodes, report.steps_per_episode
                );
                println!("seed              : {}", report.seed);
                println!("                    baseline      L2 enabled     delta");
                println!(
                    "mean_reward       : {:>10.4}    {:>10.4}    {:+.4}",
                    base.mean_reward, l2.mean_reward, report.delta_mean_reward
                );
                println!(
                    "best_arm_rate     : {:>10.4}    {:>10.4}    {:+.4}",
                    base.best_arm_rate, l2.best_arm_rate, report.delta_best_arm_rate
                );
                println!(
                    "error_delta       : {:>10.4}    {:>10.4}",
                    base.mean_error_delta, l2.mean_error_delta
                );
                println!(
                    "error_decrease_rt  : {:>10.4}    {:>10.4}    {:+.4}",
                    base.error_decrease_rate,
                    l2.error_decrease_rate,
                    report.delta_error_decrease_rate
                );
                println!(
                    "patches/run       : {:>10.4}    {:>10.4}",
                    base.mean_patches_accepted, l2.mean_patches_accepted
                );
                println!(
                    "fp enters/run     : {:>10.4}    {:>10.4}",
                    base.mean_fixed_point_enters, l2.mean_fixed_point_enters
                );
                println!(
                    "fp exits/run      : {:>10.4}    {:>10.4}",
                    base.mean_fixed_point_exits, l2.mean_fixed_point_exits
                );
                println!(
                    "fp max dwell/run  : {:>10.4}    {:>10.4}",
                    base.mean_max_fixed_point_dwell, l2.mean_max_fixed_point_dwell
                );
                println!(
                    "proposals/run     : {:>10.4}    {:>10.4}",
                    base.mean_l2_proposals, l2.mean_l2_proposals
                );
                println!(
                    "commits/run       : {:>10.4}    {:>10.4}",
                    base.mean_l2_commits, l2.mean_l2_commits
                );
                println!(
                    "l2 nudges/run     : {:>10.4}    {:>10.4}",
                    base.mean_l2_nudges, l2.mean_l2_nudges
                );
                println!(
                    "action switches   : {:>10.4}    {:>10.4}",
                    base.mean_action_switches, l2.mean_action_switches
                );
                println!(
                    "post-L2 Δaction   : {:>10.4}    {:>10.4}",
                    base.mean_post_commit_action_changes, l2.mean_post_commit_action_changes
                );
                println!(
                    "post-L2 Δarm      : {:>10.4}    {:>10.4}",
                    base.mean_post_commit_arm_changes, l2.mean_post_commit_arm_changes
                );
                println!(
                    "distinct actions  : {:>10.4}    {:>10.4}",
                    base.mean_distinct_actions, l2.mean_distinct_actions
                );
                println!(
                    "consequence       : {:>10.4}    {:>10.4}",
                    base.mean_l2_consequence_score, l2.mean_l2_consequence_score
                );
                println!(
                    "final alignment   : {:>10.4}    {:>10.4}",
                    base.mean_final_alignment_score, l2.mean_final_alignment_score
                );
                println!(
                    "recovery steps    : {:>10?}    {:>10?}",
                    base.mean_recovery_steps, l2.mean_recovery_steps
                );
                println!(
                    "L1 rollbacks/run  : {:>10.4}    {:>10.4}",
                    base.mean_l1_rollback_count, l2.mean_l1_rollback_count
                );
                println!(
                    "Dayan residual    : {:>10.4}    {:>10.4}",
                    base.mean_final_dayan_residual, l2.mean_final_dayan_residual
                );
            }
        }
        Commands::BenchmarkL1l2 {
            scenario,
            runs,
            episodes,
            steps,
            seed,
            commit_threshold,
            commit_cooldown,
            negative_reward_required,
            json,
        } => {
            let report = run_l1_l2_factorial_benchmark(
                scenario,
                *runs,
                *episodes,
                *steps,
                *seed,
                commit_threshold.unwrap_or(if scenario == "degraded" { 0.50 } else { 0.35 }),
                commit_cooldown.unwrap_or(3),
                negative_reward_required.unwrap_or(if scenario == "stable" { 5 } else { 3 }),
            )?;
            if *json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("L1/L2 factorial benchmark (common seeded environments)");
                println!(
                    "scenario={} runs={} episodes={} steps={} seed={}",
                    report.scenario,
                    report.runs,
                    report.episodes,
                    report.steps_per_episode,
                    report.seed
                );
                println!(
                    "arm        reward    best-arm  adjusted  patches  L1-block  commits/applied"
                );
                for (arm, aggregate) in report.arm_order.iter().zip(&report.aggregates) {
                    println!(
                        "{:<7} {:>9.4}  {:>9.4}  {:>8.4}  {:>7.2}  {:>8.2}  {:.2}/{:.2}",
                        arm.label(),
                        aggregate.mean_reward,
                        aggregate.best_arm_rate,
                        aggregate.mean_adjusted_reward,
                        aggregate.mean_patches_accepted,
                        aggregate.mean_l1_blocked_by_l2_count,
                        aggregate.mean_l2_commits,
                        aggregate.mean_committed_policies_applied,
                    );
                }
                for (name, effect) in [
                    ("L1-L0", &report.l1_effect),
                    ("L2-L0", &report.l2_effect),
                    ("L1+L2-L0", &report.joint_effect),
                    ("interaction", &report.interaction_effect),
                ] {
                    println!(
                        "{name:<10} reward={:+.6} t95=[{:+.6}, {:+.6}] adjusted={:+.6}",
                        effect.reward.mean,
                        effect.reward.ci95_low.unwrap_or(f64::NAN),
                        effect.reward.ci95_high.unwrap_or(f64::NAN),
                        effect.adjusted_reward.mean,
                    );
                }
                println!("Reward deltas are descriptive; patches/commits are not benefits.");
            }
        }
        Commands::BenchmarkL2Gain {
            runs,
            episodes,
            steps,
            smoke,
            json,
        } => {
            let report = if *smoke {
                run_l2_gain_matrix(2, 8, 8)?
            } else {
                run_l2_gain_matrix(*runs, *episodes, *steps)?
            };
            if *json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("L2 gain matrix (paired L2-only minus L0 external reward)");
                println!(
                    "seeds={} discovery={} validation={} horizon={}x{}",
                    report.runs_per_scenario,
                    report.discovery_seed,
                    report.validation_seed,
                    report.episodes,
                    report.steps_per_episode,
                );
                println!(
                    "scale={} kernel runs / {} decision steps",
                    report.kernel_runs, report.decision_steps
                );
                for factorial in &report.reports {
                    let seed_set = if factorial.seed == L2_GAIN_DISCOVERY_SEED {
                        "discovery"
                    } else {
                        "validation "
                    };
                    println!(
                        "{} {:<14} reward={:+.6} t95=[{:+.6}, {:+.6}] applied={:.2}",
                        seed_set,
                        factorial.scenario,
                        factorial.l2_effect.reward.mean,
                        factorial.l2_effect.reward.ci95_low.unwrap_or(f64::NAN),
                        factorial.l2_effect.reward.ci95_high.unwrap_or(f64::NAN),
                        factorial.aggregates[2].mean_committed_policies_applied,
                    );
                }
                let assessment = &report.assessment;
                println!(
                    "primary discovery={} validation={} safety discovery={} validation={} executed={}",
                    assessment.discovery_primary_passed,
                    assessment.validation_reproduced,
                    assessment.discovery_safety_passed,
                    assessment.validation_safety_passed,
                    assessment.mechanism_precondition_met,
                );
                println!("reproducible_gain={}", assessment.reproducible_gain);
                println!("conclusion: {}", assessment.conclusion);
            }
        }
        Commands::BenchmarkLoops {
            scenario,
            steps,
            json,
        } => {
            let report = run_closed_loop_matrix_benchmark((*scenario).into(), *steps);
            if *json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "scenario={:?} steps_per_preset={}",
                    report.scenario, report.steps_per_preset
                );
                println!(
                    "{:<15} {:<10} {:>6} {:>10} {:>8} {:>9} {:>7} {:>11}",
                    "preset",
                    "mode",
                    "steps",
                    "mean_err",
                    "patches",
                    "rollbacks",
                    "steady",
                    "avg_step_us"
                );
                for row in &report.rows {
                    println!(
                        "{:<15} {:<10} {:>6} {:>10.4} {:>8} {:>9} {:>7} {:>11.2}",
                        row.preset,
                        row.mode,
                        row.steps,
                        row.mean_error,
                        row.patches_emitted,
                        row.rollbacks,
                        row.steady_steps,
                        row.avg_step_us
                    );
                }
            }
        }
        Commands::BenchmarkClosedLoop { steps, json } => {
            let report = run_closed_loop_comparison_benchmark(*steps);
            if *json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Closed-loop multi-parameter comparison (steps_per_arm={})",
                    report.steps_per_arm
                );
                println!(
                    "{:<18} {:>9} {:>9} {:>9} {:>10} {:>8} {:>6} {:>7} {:>9}",
                    "arm",
                    "mean_err",
                    "drift_err",
                    "p95_err",
                    "recover",
                    "steady%",
                    "osc",
                    "patches",
                    "rollbacks"
                );
                for r in &report.rows {
                    let rec = r
                        .drift_recovery_steps
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| String::from("-"));
                    println!(
                        "{:<18} {:>9.4} {:>9.4} {:>9.4} {:>10} {:>7.1}% {:>6} {:>7} {:>9}",
                        r.arm,
                        r.mean_error,
                        r.drift_mean_error,
                        r.p95_error,
                        rec,
                        r.steady_preservation_rate * 100.0,
                        r.param_oscillations,
                        r.patches_emitted,
                        r.rollbacks,
                    );
                }
            }
        }
        _ => unreachable!("non-benchmark command routed to benchmark_commands"),
    }
    Ok(())
}
