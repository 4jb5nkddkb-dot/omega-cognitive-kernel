mod cli;

#[allow(unused_imports)]
use omega_cognitive_kernel::prelude::*;

use clap::Parser;
use cli::args::{ApprovalsAction, Cli, Commands, McpPolicyAction, RuntimeAction};
#[cfg(feature = "sqlite")]
use cli::helpers::sqlite_store_path;
use cli::helpers::{
    load_intervention, open_kernel, open_state_store, print_adaptive_eval_report,
    print_audit_summary, resolve_effective_config, validate_store_option,
};
use omega_cognitive_kernel::api::{
    replay_trajectory_file, run_closed_loop_matrix_benchmark, ClosedLoopKernel, ClosedLoopSession,
    Kernel, StepTelemetry,
};
use omega_cognitive_kernel::audit::AuditLog;
#[cfg(feature = "sqlite")]
use omega_cognitive_kernel::persist::{KernelSnapshot, SqliteStateStore, StateStore};
use omega_cognitive_kernel::task::{
    run_bandit_task, run_closed_loop_comparison_benchmark, run_l1_l2_factorial_benchmark,
    run_l2_benchmark_scenario_with_gate, run_l2_gain_matrix, L2ExperimentSettings,
    L2_GAIN_DISCOVERY_SEED,
};
use uuid::Uuid;

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    validate_store_option(&cli)?;

    match &cli.command {
        Commands::Run {
            goal,
            steps,
            no_save,
        } => {
            let mut kernel = open_kernel(&cli)?;
            if *no_save {
                kernel.set_autosave(false);
            }
            let report = kernel.run(goal, *steps)?;
            if !*no_save {
                kernel.save()?;
            }
            println!("steps            : {}", report.steps);
            println!("patches_accepted : {}", report.patches_accepted);
            println!("early_avg_err    : {:.4}", report.early_avg_err);
            println!("final_avg_err    : {:.4}", report.final_avg_err);
            println!("final_damping    : {:.4}", report.final_damping);
            println!("error_decreased  : {}", report.error_decreased);
            if !report.last_actions.is_empty() {
                println!("last_actions     : {}", report.last_actions.join(", "));
            }
        }
        Commands::Status { json } => {
            let kernel = open_kernel(&cli)?;
            let st = kernel.status();
            if *json {
                println!("{}", serde_json::to_string_pretty(&st)?);
            } else {
                println!("schema_version     : {}", st.schema_version);
                println!("total_steps        : {}", st.total_steps);
                println!("avg_prediction_err : {:.4}", st.avg_prediction_error);
                println!("adaptation_score   : {:.4}", st.adaptation_score);
                println!("error_damping      : {:.4}", st.error_damping);
                println!("explore_bonus      : {:.4}", st.explore_bonus);
                println!("risk_tolerance     : {:.4}", st.risk_tolerance);
                println!("active_modules     : {}", st.active_modules);
                println!("strategy_count     : {}", st.strategy_count);
                println!("case_count         : {}", st.case_count);
                println!("checkpoint_count   : {}", st.checkpoint_count);
                println!("in_fixed_point     : {}", st.in_fixed_point);
                println!("dwell_steps        : {}", st.dwell_steps);
                println!("last_alignment     : {:.4}", st.last_alignment_score);
                println!("max_risk           : {:.2}", st.max_risk);
                println!("self_modify        : {}", st.self_modify_enabled);
                println!("l2_enabled        : {}", st.l2_enabled);
                println!("l2_cooldown       : {}", st.l2_commit_cooldown);
                println!("l2_consequence    : {:.4}", st.last_l2_consequence_score);
                println!("l2_defensive      : {}", st.l2_defensive_mode);
                println!("l2_negative_run   : {}", st.l2_negative_consequence_streak);
                if let Some(d) = &st.last_l2_decision {
                    println!(
                        "last_l2_decision  : arm={} bias={} mean={:.4} bonus={:.4} reason={:?}",
                        d.selected_arm,
                        d.selected_bias,
                        d.mean_reward,
                        d.exploration_bonus,
                        d.reason
                    );
                }
                println!("state_path         : {}", st.state_path);
            }
        }
        Commands::Reset { yes } => {
            if !*yes {
                anyhow::bail!("pass --yes to confirm reset (deletes state file)");
            }
            if let Some(store_uri) = cli.store.as_deref() {
                #[cfg(feature = "sqlite")]
                {
                    let path = sqlite_store_path(store_uri)?;
                    SqliteStateStore::open(&path)?.save_snapshot(&KernelSnapshot::default())?;
                    println!("reset ok; SQLite state cleared at {}", path.display());
                }
                #[cfg(not(feature = "sqlite"))]
                {
                    let _ = store_uri;
                    let _ = open_kernel(&cli)?;
                }
            } else {
                let mut kernel = open_kernel(&cli)?;
                kernel.reset()?;
                println!(
                    "reset ok; state cleared at {}",
                    kernel.state_path().display()
                );
            }
        }
        Commands::Demo { steps } => {
            println!("Omega Kernel Demo (S3: audit · checkpoint · consequence)\n");
            // Keep the default demo isolated, including its sibling audit and
            // trajectory files. An explicit --state or config path must be
            // honored so a subsequent status/audit command reads the same run.
            let mut kernel = if cli.state.is_some() || cli.config.is_some() || cli.store.is_some() {
                open_kernel(&cli)?
            } else {
                let demo_dir = std::env::temp_dir()
                    .join(format!("omega-demo-{}", omega_cognitive_kernel::new_uuid()));
                std::fs::create_dir_all(&demo_dir)?;
                Kernel::with_state_path(demo_dir.join("state.json"))
            };
            let demo_path = kernel.state_path().to_path_buf();
            kernel.set_autosave(true);
            kernel.set_dump_trajectory(true);
            let report =
                kernel.run("maintain coherent self-model while acting in world", *steps)?;
            kernel.save()?;
            println!("steps            : {}", report.steps);
            println!("patches_accepted : {}", report.patches_accepted);
            println!("early_avg_err    : {:.4}", report.early_avg_err);
            println!("final_avg_err    : {:.4}", report.final_avg_err);
            println!("final_damping    : {:.4}", report.final_damping);
            println!("error_decreased  : {}", report.error_decreased);
            println!("\n── audit.jsonl (tail) ──");
            match kernel.audit_tail(12) {
                Ok(rows) if rows.is_empty() => println!("(empty)"),
                Ok(rows) => {
                    for r in rows {
                        println!("{}  {:?}", r.ts.to_rfc3339(), r.event);
                    }
                }
                Err(e) => println!("(audit error: {e})"),
            }
            println!("\nstate: {}", demo_path.display());
        }
        Commands::Audit { tail, summary } => {
            let kernel = open_kernel(&cli)?;
            let log = AuditLog::beside_state(kernel.state_path());
            if *summary {
                let policy = load_intervention(&cli);
                print_audit_summary(&log, &policy)?;
            } else {
                let rows = kernel.audit_tail(*tail)?;
                if rows.is_empty() {
                    println!("(empty audit log)");
                }
                for r in rows {
                    println!("{}  {:?}", r.ts.to_rfc3339(), r.event);
                }
            }
        }
        Commands::Replay { path, tail } => {
            let traj = if let Some(p) = path {
                p.clone()
            } else {
                let kernel = open_kernel(&cli)?;
                let mut p = kernel.state_path().to_path_buf();
                p.set_file_name("trajectory.jsonl");
                p
            };
            let sum = replay_trajectory_file(&traj, *tail)?;
            println!("trajectory : {}", sum.path);
            println!("rows       : {}", sum.rows);
            println!("patches    : {}", sum.patches);
            if let Some(e) = sum.first_avg_err {
                println!("first_err  : {e:.4}");
            }
            if let Some(e) = sum.last_avg_err {
                println!("last_err   : {e:.4}");
            }
            if !sum.action_counts.is_empty() {
                println!("── actions ──");
                for (a, n) in &sum.action_counts {
                    println!("  {a:16} {n}");
                }
            }
            if !sum.tail.is_empty() {
                println!("── tail ──");
                for r in &sum.tail {
                    let err = r
                        .avg_err
                        .map(|e| format!("{e:.3}"))
                        .unwrap_or_else(|| "-".into());
                    println!(
                        "step={:<5} action={:<12} patched={} avg_err={} l2={}",
                        r.step,
                        r.action,
                        r.patched,
                        err,
                        r.l2_decision
                            .as_ref()
                            .map(|d| format!(
                                "arm={} mean={:.3} bonus={} reason={:?}",
                                d.selected_arm, d.mean_reward, d.exploration_bonus, d.reason
                            ))
                            .unwrap_or_else(|| "-".into())
                    );
                }
            }
        }
        Commands::Checkpoints => {
            let kernel = open_kernel(&cli)?;
            let list = kernel.list_checkpoints()?;
            if list.is_empty() {
                println!("(no checkpoints)");
            }
            for m in list {
                println!(
                    "{}  step={}  damp={:.2}  err={:.3}  label={}",
                    m.id, m.step, m.damping, m.avg_err, m.label
                );
            }
        }
        Commands::Checkpoint { label } => {
            let mut kernel = open_kernel(&cli)?;
            let meta = kernel.checkpoint(label)?;
            println!("checkpoint created: {} (step={})", meta.id, meta.step);
        }
        Commands::Rollback { id } => {
            let id = Uuid::parse_str(id).map_err(|e| anyhow::anyhow!("invalid uuid: {e}"))?;
            let mut kernel = open_kernel(&cli)?;
            kernel.rollback(id)?;
            kernel.save()?;
            println!("rolled back to {id}");
            println!("now at step {}", kernel.inner().total_steps);
        }
        Commands::Task { episodes, steps } => {
            let mut kernel = open_kernel(&cli)?;
            println!("bandit task  episodes={episodes} steps/ep={steps}");
            let report = run_bandit_task(&mut kernel, *episodes, *steps)?;
            kernel.save()?;
            println!("mean_reward       : {:.3}", report.mean_reward);
            println!("best_arm_rate     : {:.3}", report.best_arm_rate);
            println!("final_damping     : {:.3}", report.final_damping);
            println!("explore_bonus     : {:.3}", report.final_explore_bonus);
            println!("risk_tolerance    : {:.3}", report.final_risk_tolerance);
            println!("patches_accepted  : {}", report.patches_accepted);
            println!("error_decreased   : {}", report.error_decreased);
            println!("── strategy decay ──");
            println!("strategies        : {}", report.strategy_count);
            println!("idle_strategies   : {}", report.idle_strategy_count);
            println!("mean_weight       : {:.3}", report.mean_strategy_weight);
            println!("mean_idle_steps   : {:.2}", report.mean_idle_steps);
            println!("max_idle_steps    : {}", report.max_idle_steps);
            println!("mean_idle_weight  : {:.3}", report.mean_idle_weight);
            println!("mean_active_weight: {:.3}", report.mean_active_weight);
        }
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
        Commands::StrategyWeight { name, weight } => {
            let mut kernel = open_kernel(&cli)?;
            if kernel.set_strategy_weight(name, *weight) {
                kernel.save()?;
                println!("ok  {name} weight -> {weight:.3}");
            } else {
                anyhow::bail!("unknown strategy: {name}");
            }
        }
        Commands::AuditPoll { offset } => {
            let kernel = open_kernel(&cli)?;
            let log = AuditLog::beside_state(kernel.state_path());
            let (rows, next) = log.poll_after(*offset)?;
            println!("offset_in  : {offset}");
            println!("offset_out : {next}");
            println!("new_events : {}", rows.len());
            for r in &rows {
                println!("{}  {:?}", r.ts.to_rfc3339(), r.event);
            }
        }
        Commands::StepExternal {
            step_id,
            error,
            risk,
            outcome,
            shadow,
            json,
            no_save,
        } => {
            let mut cfg = resolve_effective_config(&cli)?;
            if *shadow {
                cfg.l1_shadow_mode = true;
            }
            let mut kernel = open_kernel(&cli)?;
            if *no_save {
                kernel.set_autosave(false);
            }
            let mut session = ClosedLoopSession::from_kernel(kernel, &cfg);
            let telemetry = StepTelemetry {
                step_id: *step_id,
                prediction_error: *error,
                observed_risk: *risk,
                signal_window: vec![*error],
                last_outcome: outcome.map(Into::into),
            };
            let directive = session.step_external(telemetry)?;
            if *json {
                println!("{}", serde_json::to_string_pretty(&directive)?);
            } else {
                println!("step_id     : {}", directive.step_id);
                println!("l1_gate     : {:?}", directive.l1_gate);
                println!("keep_steady : {}", directive.keep_steady);
                println!("rule_patch  : {:?}", directive.rule_patch);
                println!("l2_prior    : {:?}", directive.l2_prior);
                println!("rollback_to : {:?}", directive.rollback_to_checkpoint);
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
        Commands::AdaptiveEval { json } => {
            let report = omega_cognitive_kernel::adaptive::run_adaptive_v1_preregistered_eval();
            if *json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_adaptive_eval_report(&report);
            }
        }
        Commands::AdaptiveStatus { json } => {
            let store = open_state_store(&cli)?;
            let snapshot = store.load_snapshot()?;
            let Some(snap) = snapshot else {
                if *json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "has_snapshot": false,
                            "has_adaptive_state": false,
                        }))?
                    );
                } else {
                    println!("No persisted snapshot found in the configured state store.");
                }
                return Ok(());
            };
            let Some(ref adaptive) = snap.adaptive_state else {
                if *json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "has_snapshot": true,
                            "schema_version": snap.version,
                            "has_adaptive_state": false,
                        }))?
                    );
                } else {
                    println!(
                        "Snapshot found (schema v{}), but no Adaptive Kernel Protocol v1 state is persisted.",
                        snap.version
                    );
                }
                return Ok(());
            };
            let summary = serde_json::json!({
                "has_snapshot": true,
                "schema_version": snap.version,
                "has_adaptive_state": true,
                "mode": adaptive.mode,
                "active_permission_granted": adaptive.active_permission_granted,
                "revision": adaptive.revision,
                "confirmed_policy": adaptive.confirmed_policy,
                "next_candidate_version": adaptive.next_candidate_version,
                "pending_active_proposal_id": adaptive.pending_active_proposal_id,
                "reconciliation_required": adaptive.reconciliation_required,
                "counts": {
                    "proposals": adaptive.proposals.len(),
                    "requests": adaptive.requests.len(),
                    "feedbacks": adaptive.feedbacks.len(),
                    "expired_tombstones": adaptive.expired_tombstones.len(),
                }
            });
            if *json {
                println!("{}", serde_json::to_string_pretty(&summary)?);
            } else {
                println!("Adaptive Kernel Protocol v1 (schema v{})", snap.version);
                println!("  Mode:                  {:?}", adaptive.mode);
                println!(
                    "  Active permission:     {}",
                    adaptive.active_permission_granted
                );
                println!("  Revision:              {}", adaptive.revision);
                println!(
                    "  Confirmed version:     v{}",
                    adaptive.confirmed_policy.version
                );
                println!(
                    "  Confirmed params:      {}",
                    serde_json::to_string(&adaptive.confirmed_policy.params)?
                );
                println!(
                    "  Pending active prop:   {}",
                    adaptive
                        .pending_active_proposal_id
                        .as_deref()
                        .unwrap_or("none")
                );
                println!(
                    "  Reconciliation needed: {}",
                    adaptive.reconciliation_required
                );
                println!(
                    "  Retained records:      proposals={}, requests={}, feedbacks={}, tombstones={}",
                    adaptive.proposals.len(),
                    adaptive.requests.len(),
                    adaptive.feedbacks.len(),
                    adaptive.expired_tombstones.len()
                );
            }
        }
        Commands::AdaptiveRecover { params_json, json } => {
            let store = open_state_store(&cli)?;
            let snap = store.load_snapshot()?.ok_or_else(|| {
                anyhow::anyhow!("no persisted snapshot found in the configured state store")
            })?;
            let adaptive = snap.adaptive_state.ok_or_else(|| {
                anyhow::anyhow!(
                    "snapshot (schema v{}) contains no Adaptive Kernel Protocol v1 state",
                    snap.version
                )
            })?;
            let cfg = omega_cognitive_kernel::adaptive::AdaptiveConfig {
                mode: adaptive.mode,
                ..omega_cognitive_kernel::adaptive::AdaptiveConfig::default()
            };
            let machine =
                omega_cognitive_kernel::adaptive::AdaptiveStateMachine::from_persisted_state(
                    cfg, adaptive,
                )?;
            let target_params: std::collections::BTreeMap<String, f64> = match params_json {
                Some(raw) => serde_json::from_str(raw)?,
                None => machine.confirmed_policy().params.clone(),
            };
            let rec = machine.recommend_recovery(target_params)?;
            if *json {
                println!("{}", serde_json::to_string_pretty(&rec)?);
            } else {
                println!(
                    "Adaptive Recovery Recommendation (next version v{})",
                    rec.next_candidate_version
                );
                println!(
                    "  Recovery params: {}",
                    serde_json::to_string(&rec.recovery_params)?
                );
            }
        }
        Commands::McpServe {
            mode,
            template,
            list_templates,
            baseline_json,
            bounds_json,
            state_dir,
            state_dir_backend,
            team,
            project,
            env,
            lease_backend,
            lease_endpoint,
            lease_key,
            lease_holder,
            lease_ttl_secs,
            encrypt_state,
            state_key,
        } => {
            let tenant = cli::mcp_tenant::TenantContext::new(team, project, env)?;
            let state_vault =
                cli::mcp_proxy::resolve_state_vault(*encrypt_state, state_key.as_deref())?;
            if *list_templates {
                print!("{}", cli::mcp::format_mcp_templates_help()?);
                return Ok(());
            }
            let (baseline, bounds) = cli::mcp::resolve_mcp_serve_params(
                template.as_deref(),
                baseline_json.as_deref(),
                bounds_json.as_deref(),
            )?;
            let mut server = match state_dir {
                Some(dir) => {
                    let effective_dir = if tenant.is_default() {
                        dir.clone()
                    } else {
                        tenant.state_dir_under(dir)
                    };
                    let lease_manager = build_mcp_lease_manager(
                        lease_backend,
                        lease_endpoint.as_deref(),
                        lease_key,
                        lease_holder.as_deref(),
                        *lease_ttl_secs,
                    )?;
                    cli::mcp::NativeMcpServer::open_scoped_with_backend_and_lease(
                        Some(effective_dir),
                        state_dir_backend,
                        mode,
                        baseline,
                        bounds,
                        lease_manager,
                    )?
                }
                None => {
                    let store = open_state_store(&cli)?;
                    cli::mcp::NativeMcpServer::open(store, mode, baseline, bounds)?
                }
            };
            let stdin = std::io::stdin();
            let stdout = std::io::stdout();
            server.serve_stdio(stdin.lock(), stdout.lock())?;
            if let (Some(vault), Some(dir)) = (state_vault.as_ref(), state_dir.as_ref()) {
                let effective_dir = if tenant.is_default() {
                    dir.clone()
                } else {
                    tenant.state_dir_under(dir)
                };
                let marker = serde_json::json!({
                    "encrypted": true,
                    "tenant": tenant.key(),
                    "mode": mode,
                });
                vault
                    .save_sealed(
                        &effective_dir.join("gatekeeper_state.vault"),
                        marker.to_string().as_bytes(),
                    )
                    .map_err(|e| {
                        anyhow::anyhow!("failed to seal encrypted mcp-serve state: {e}")
                    })?;
            }
        }
        Commands::McpProxy {
            upstream,
            upstream_url,
            mode,
            policy,
            policy_name,
            policy_dir,
            auth_header,
            audit_log,
            team,
            project,
            env,
            tenant_max_calls_per_minute,
            metrics_out,
            auth_config,
            api_key,
            require_auth,
            adaptive_valve,
            encrypt_state,
            state_key,
        } => {
            let tenant = cli::mcp_tenant::TenantContext::new(team, project, env)?;
            let loaded_policy = match (policy.as_deref(), policy_name.as_deref()) {
                (Some(_), Some(_)) => {
                    anyhow::bail!("specify either --policy or --policy-name, not both");
                }
                (None, Some(name)) => {
                    let store = cli::mcp_policy::PolicyStore::new(policy_dir);
                    store.load_current(name)?.policy
                }
                (Some(path), None) => cli::mcp_proxy::McpProxyPolicy::load(path)?,
                (None, None) => cli::mcp_proxy::McpProxyPolicy::default(),
            };
            let mut auth_cfg = match auth_config {
                Some(path) => cli::mcp_auth::AuthConfig::load(path)?,
                None => cli::mcp_auth::AuthConfig::default(),
            };
            if let Some(inline_key) = api_key
                .as_deref()
                .map(str::to_string)
                .or_else(|| std::env::var("OMEGA_MCP_API_KEY").ok())
            {
                if !inline_key.trim().is_empty() {
                    auth_cfg.require_auth = true;
                    auth_cfg.api_keys.push(cli::mcp_auth::ApiKeyEntry {
                        subject: "inline-api-key".to_string(),
                        key: Some(inline_key),
                        key_sha256: None,
                        team: None,
                        project: None,
                        env: None,
                    });
                }
            }
            if *require_auth {
                auth_cfg.require_auth = true;
            }
            let mut proxy = cli::mcp_proxy::McpProxyServer::open_with_options(
                upstream.as_deref(),
                upstream_url.as_deref(),
                mode,
                loaded_policy,
                auth_header.clone(),
                audit_log.clone(),
                tenant,
                *tenant_max_calls_per_minute,
                metrics_out.clone(),
                auth_cfg,
                *adaptive_valve,
                *encrypt_state,
                state_key.as_deref(),
            )?;
            let stdin = std::io::stdin();
            let stdout = std::io::stdout();
            proxy.serve_stdio(stdin.lock(), stdout.lock())?;
        }
        Commands::McpAudit {
            file,
            team,
            project,
            env,
            tool,
            decision,
            since_ms,
            until_ms,
            limit,
            format,
            out,
        } => {
            let query = cli::mcp_tenant::AuditQuery {
                team: team.clone(),
                project: project.clone(),
                env: env.clone(),
                tool: tool.clone(),
                decision: decision.clone(),
                since_ms: *since_ms,
                until_ms: *until_ms,
                limit: *limit,
            };
            let records = cli::mcp_tenant::query_audit_file(file, &query)?;
            let rendered = cli::mcp_tenant::export_audit_records(&records, format)?;
            match out {
                Some(path) => {
                    if let Some(parent) = path.parent() {
                        if !parent.as_os_str().is_empty() {
                            std::fs::create_dir_all(parent)?;
                        }
                    }
                    std::fs::write(path, &rendered)?;
                    println!(
                        "Exported {} audit record(s) to {}",
                        records.len(),
                        path.display()
                    );
                }
                None => print!("{rendered}"),
            }
        }
        Commands::McpView {
            audit_log,
            audit_dir,
            policy_dir,
            state_dir,
            trace_log,
            recent_limit,
            listen,
            once_json,
            html_out,
        } => {
            if *once_json {
                let summary = cli::mcp_view::build_unified_summary_with_traces(
                    audit_log,
                    audit_dir.as_deref(),
                    policy_dir.as_deref(),
                    state_dir.as_deref(),
                    trace_log.as_deref(),
                    *recent_limit,
                )?;
                println!("{}", serde_json::to_string_pretty(&summary)?);
            } else if let Some(out_path) = html_out {
                let summary = cli::mcp_view::build_unified_summary_with_traces(
                    audit_log,
                    audit_dir.as_deref(),
                    policy_dir.as_deref(),
                    state_dir.as_deref(),
                    trace_log.as_deref(),
                    *recent_limit,
                )?;
                let html = cli::mcp_view::render_summary_html(&summary);
                if let Some(parent) = out_path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent)?;
                    }
                }
                std::fs::write(out_path, html)?;
                println!(
                    "Wrote read-only Gatekeeper control plane HTML to {}",
                    out_path.display()
                );
            } else {
                cli::mcp_view::serve_read_only_http_with_traces(
                    listen,
                    audit_log,
                    audit_dir.as_deref(),
                    policy_dir.as_deref(),
                    state_dir.as_deref(),
                    trace_log.as_deref(),
                    *recent_limit,
                )?;
            }
        }
        Commands::McpPolicy { action } => match action {
            McpPolicyAction::Import {
                name,
                file,
                policy_dir,
                actor,
                note,
            } => {
                let store = cli::mcp_policy::PolicyStore::new(policy_dir);
                let rec = store.import_file(name, file, actor, note.as_deref())?;
                println!(
                    "Imported policy '{}' v{} (sha256: {})",
                    rec.policy_name,
                    rec.version,
                    &rec.sha256[..12]
                );
            }
            McpPolicyAction::Export {
                name,
                version,
                format,
                out,
                policy_dir,
            } => {
                let store = cli::mcp_policy::PolicyStore::new(policy_dir);
                let rendered = store.export_policy(name, *version, format)?;
                match out {
                    Some(path) => {
                        if let Some(parent) = path.parent() {
                            if !parent.as_os_str().is_empty() {
                                std::fs::create_dir_all(parent)?;
                            }
                        }
                        std::fs::write(path, &rendered)?;
                        println!("Exported policy '{}' to {}", name, path.display());
                    }
                    None => print!("{rendered}"),
                }
            }
            McpPolicyAction::History {
                name,
                policy_dir,
                json,
            } => {
                let store = cli::mcp_policy::PolicyStore::new(policy_dir);
                let (current, records) = store.history(name)?;
                if *json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "policy_name": name,
                            "current_version": current,
                            "versions": records,
                        }))?
                    );
                } else if records.is_empty() {
                    println!("No versions recorded for policy '{name}'.");
                } else {
                    for rec in &records {
                        let marker = if current == Some(rec.version) {
                            "* "
                        } else {
                            "  "
                        };
                        let restored = rec
                            .restored_from_version
                            .map(|v| format!(" (rollback from v{v})"))
                            .unwrap_or_default();
                        println!(
                            "{marker}v{} [{}] {} — {}{restored}",
                            rec.version,
                            &rec.sha256[..12],
                            rec.actor,
                            rec.note
                        );
                    }
                }
            }
            McpPolicyAction::Diff {
                name,
                from,
                to,
                policy_dir,
            } => {
                let store = cli::mcp_policy::PolicyStore::new(policy_dir);
                print!("{}", store.diff_versions(name, *from, *to)?);
            }
            McpPolicyAction::Rollback {
                name,
                to,
                policy_dir,
                actor,
                note,
            } => {
                let store = cli::mcp_policy::PolicyStore::new(policy_dir);
                let rec = store.rollback(name, *to, actor, note.as_deref())?;
                println!(
                    "Rolled back policy '{}' to v{} -> new active v{} (sha256: {})",
                    rec.policy_name,
                    to,
                    rec.version,
                    &rec.sha256[..12]
                );
            }
            McpPolicyAction::Audit {
                name,
                out,
                policy_dir,
            } => {
                let store = cli::mcp_policy::PolicyStore::new(policy_dir);
                let events = store.read_audit_log(name.as_deref())?;
                let mut lines = String::new();
                for ev in &events {
                    lines.push_str(&serde_json::to_string(ev)?);
                    lines.push('\n');
                }
                match out {
                    Some(path) => {
                        if let Some(parent) = path.parent() {
                            if !parent.as_os_str().is_empty() {
                                std::fs::create_dir_all(parent)?;
                            }
                        }
                        std::fs::write(path, &lines)?;
                        println!(
                            "Exported {} audit event(s) to {}",
                            events.len(),
                            path.display()
                        );
                    }
                    None => print!("{lines}"),
                }
            }
        },
        Commands::Daemon {
            daemon_config,
            state_dir,
            heartbeat_secs,
            max_steps,
            max_tokens,
            timeout_ms,
            encrypt_state,
            foreground: _,
            once,
            max_ticks,
        } => {
            let snapshot = cli::runtime::run_daemon(&cli::runtime::DaemonArgs {
                daemon_config: daemon_config.clone(),
                state_dir: state_dir.clone(),
                heartbeat_secs: *heartbeat_secs,
                max_steps: *max_steps,
                max_tokens: *max_tokens,
                timeout_ms: *timeout_ms,
                encrypt_state: *encrypt_state,
                once: *once,
                max_ticks: *max_ticks,
            })?;
            println!(
                "Omega Agent Runtime finished {} tick(s) (completed={}, tripped={}, state_dir={})",
                snapshot.ticks_completed,
                snapshot.completed_tasks,
                snapshot.tripped_tasks,
                snapshot.state_dir
            );
        }
        Commands::Runtime { action } => match action {
            RuntimeAction::Status { state_dir, json } => {
                cli::runtime::print_runtime_status(state_dir, *json)?;
            }
        },
        Commands::Approvals { action } => match action {
            ApprovalsAction::List {
                state_dir,
                status,
                json,
            } => {
                cli::approvals::run_approvals_list(state_dir, status.as_deref(), *json)?;
            }
            ApprovalsAction::Approve {
                id,
                state_dir,
                actor,
                note,
                json,
            } => {
                cli::approvals::run_approvals_decide(
                    state_dir,
                    id,
                    true,
                    actor,
                    note.as_deref(),
                    *json,
                )?;
            }
            ApprovalsAction::Deny {
                id,
                state_dir,
                actor,
                note,
                json,
            } => {
                cli::approvals::run_approvals_decide(
                    state_dir,
                    id,
                    false,
                    actor,
                    note.as_deref(),
                    *json,
                )?;
            }
        },
        Commands::Init {
            os_profile,
            state_dir,
            out_dir,
            service_user,
            memory_max,
            cpu_quota,
            force,
            json,
        } => {
            let report = cli::init::run_init_profile(&cli::init::InitOptions {
                os_profile,
                state_dir,
                out_dir,
                service_user,
                memory_max,
                cpu_quota,
                force: *force,
            })?;
            if *json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Initialized {} OS profile (state_dir={}, out_dir={}, MemoryMax={}, CPUQuota={}).",
                    report.os_profile,
                    report.state_dir,
                    report.out_dir,
                    report.memory_max,
                    report.cpu_quota
                );
                for f in &report.created_files {
                    println!("  created: {f}");
                }
                for chk in &report.permission_checks {
                    println!(
                        "  dir: {} (mode={}, private_ok={})",
                        chk.path,
                        chk.mode_octal.as_deref().unwrap_or("n/a"),
                        chk.private_ok
                    );
                }
            }
        }
        Commands::Top {
            state_dir,
            interval_secs,
            once,
            json,
        } => {
            cli::top::run_top(&cli::top::TopArgs {
                state_dir: state_dir.clone(),
                interval_secs: *interval_secs,
                once: *once,
                json: *json,
            })?;
        }
    }
    Ok(())
}

fn build_mcp_lease_manager(
    backend: &str,
    endpoint: Option<&str>,
    key: &str,
    holder: Option<&str>,
    ttl_secs: u64,
) -> anyhow::Result<Option<omega_cognitive_kernel::ha::LeaseManager>> {
    #[cfg(feature = "ureq")]
    use omega_cognitive_kernel::ha::{LeaseBackend, LeaseConfig, LeaseManager};
    #[cfg(feature = "ureq")]
    use std::sync::Arc;
    #[cfg(feature = "ureq")]
    use std::time::Duration;

    match backend.trim().to_ascii_lowercase().as_str() {
        "none" => Ok(None),
        "etcd" => {
            #[cfg(feature = "ureq")]
            {
                let ep = endpoint.ok_or_else(|| {
                    anyhow::anyhow!("--lease-endpoint is required when --lease-backend etcd")
                })?;
                let ttl = Duration::from_secs(ttl_secs.max(1));
                let holder_id = holder
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("mcp-serve-{}", std::process::id()));
                let b: Arc<dyn LeaseBackend> = Arc::new(
                    omega_cognitive_kernel::ha::EtcdLeaseBackend::new_with_ttl(ep, ttl)?,
                );
                let cfg = LeaseConfig::new(key, holder_id, ttl)?;
                let mgr = LeaseManager::new(b, cfg);
                let _ = mgr.try_acquire()?;
                Ok(Some(mgr))
            }
            #[cfg(not(feature = "ureq"))]
            {
                let _ = (endpoint, key, holder, ttl_secs);
                anyhow::bail!("etcd lease backend requires building with `--features ureq`");
            }
        }
        "consul" => {
            #[cfg(feature = "ureq")]
            {
                let ep = endpoint.ok_or_else(|| {
                    anyhow::anyhow!("--lease-endpoint is required when --lease-backend consul")
                })?;
                let ttl = Duration::from_secs(ttl_secs.max(1));
                let holder_id = holder
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("mcp-serve-{}", std::process::id()));
                let b: Arc<dyn LeaseBackend> = Arc::new(
                    omega_cognitive_kernel::ha::ConsulLeaseBackend::new_with_ttl(ep, ttl)?,
                );
                let cfg = LeaseConfig::new(key, holder_id, ttl)?;
                let mgr = LeaseManager::new(b, cfg);
                let _ = mgr.try_acquire()?;
                Ok(Some(mgr))
            }
            #[cfg(not(feature = "ureq"))]
            {
                let _ = (endpoint, key, holder, ttl_secs);
                anyhow::bail!("consul lease backend requires building with `--features ureq`");
            }
        }
        other => {
            anyhow::bail!("unsupported --lease-backend {other:?}; expected none, etcd, or consul")
        }
    }
}
