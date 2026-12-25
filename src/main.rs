mod cli;

#[allow(unused_imports)]
use omega_cognitive_kernel::prelude::*;

use clap::Parser;
use cli::args::{ApprovalsAction, Cli, Commands, RuntimeAction};
#[cfg(feature = "sqlite")]
use cli::helpers::sqlite_store_path;
use cli::helpers::{
    load_intervention, open_kernel, open_state_store, print_adaptive_eval_report,
    print_audit_summary, resolve_effective_config, validate_store_option,
};
use omega_cognitive_kernel::api::{
    replay_trajectory_file, ClosedLoopKernel, ClosedLoopSession, Kernel, StepTelemetry,
};
use omega_cognitive_kernel::audit::AuditLog;
#[cfg(feature = "sqlite")]
use omega_cognitive_kernel::persist::{KernelSnapshot, SqliteStateStore, StateStore};
use omega_cognitive_kernel::task::run_bandit_task;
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
        Commands::BenchmarkL2 { .. }
        | Commands::BenchmarkL1l2 { .. }
        | Commands::BenchmarkL2Gain { .. }
        | Commands::BenchmarkLoops { .. }
        | Commands::BenchmarkClosedLoop { .. } => {
            cli::benchmark_commands::handle(&cli)?;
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
        Commands::McpServe { .. }
        | Commands::McpProxy { .. }
        | Commands::McpAudit { .. }
        | Commands::McpView { .. }
        | Commands::McpPolicy { .. } => {
            cli::mcp_commands::handle(&cli)?;
        }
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
                daemon_config: resolve_daemon_config_path(daemon_config, &cli.config),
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
        Commands::Panel {
            port,
            repo_root,
            open,
            sandbox,
            check_only,
            json,
        } => {
            cli::panel::run_panel(&cli::panel::PanelArgs {
                port: *port,
                repo_root: repo_root.clone(),
                open: *open,
                sandbox: *sandbox,
                check_only: *check_only,
                json: *json,
            })?;
        }
        Commands::Sandbox { action } => {
            cli::sandbox::handle(action)?;
        }
        Commands::Agent { action } => {
            cli::agent::handle(action)?;
        }
    }
    Ok(())
}

fn resolve_daemon_config_path(
    daemon_config: &Option<std::path::PathBuf>,
    global_config: &Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    daemon_config.clone().or_else(|| global_config.clone())
}

#[cfg(test)]
mod tests {
    use super::resolve_daemon_config_path;
    use std::path::PathBuf;

    #[test]
    fn daemon_config_flag_takes_precedence_with_global_config_fallback() {
        let explicit = Some(PathBuf::from("/etc/omega-runtime/daemon.toml"));
        let global = Some(PathBuf::from("/etc/omega-runtime/global.toml"));
        assert_eq!(
            resolve_daemon_config_path(&explicit, &global),
            Some(PathBuf::from("/etc/omega-runtime/daemon.toml"))
        );
        assert_eq!(
            resolve_daemon_config_path(&None, &global),
            Some(PathBuf::from("/etc/omega-runtime/global.toml"))
        );
        assert_eq!(resolve_daemon_config_path(&None, &None), None);
    }
}
