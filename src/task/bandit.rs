//! Nonstationary 2-armed bandit environment and seeded task runner.

use super::stats::signal_diagnostics;
use super::types::{
    BanditReport, L2DiagnosticSample, L2ExperimentSettings, L2ExpertMetrics, L2PipelineDiagnostics,
};
use crate::api::Kernel;
use crate::error::Result;
use crate::l0::bandit_decision::BanditUcbDecisionMaker;
use crate::l0::decision::DecisionMaker;
use alloc::collections::BTreeMap;

pub(super) struct Rng {
    state: u64,
}

impl Rng {
    pub(super) fn new(seed: u64) -> Self {
        Self { state: seed | 1 }
    }

    pub(super) fn next_f64(&mut self) -> f64 {
        self.state = self.state.wrapping_mul(1664525).wrapping_add(1013904223);
        (self.state >> 8) as f64 / (1u64 << 56) as f64
    }
}

pub(super) fn arm_for_action(action: &str) -> usize {
    match action {
        "stabilize" | "exploit" => 0,
        "explore" => 1,
        _ => 0,
    }
}

/// Runs run bandit task and returns its result.
pub fn run_bandit_task(
    kernel: &mut Kernel,
    episodes: u32,
    steps_per_episode: u32,
) -> Result<BanditReport> {
    run_bandit_task_seeded(kernel, episodes, steps_per_episode, 405123076)
}

/// Runs run bandit task seeded and returns its result.
pub fn run_bandit_task_seeded(
    kernel: &mut Kernel,
    episodes: u32,
    steps_per_episode: u32,
    seed: u64,
) -> Result<BanditReport> {
    run_bandit_task_seeded_scenario(
        kernel,
        episodes,
        steps_per_episode,
        seed,
        "nonstationary",
        None,
    )
}

pub(super) fn run_bandit_task_seeded_scenario<D>(
    kernel: &mut Kernel<
        crate::l0::observer::MultiModalObserver,
        D,
        crate::l0::executor::SandboxedExecutor,
    >,
    episodes: u32,
    steps_per_episode: u32,
    seed: u64,
    scenario: &str,
    experiment: Option<L2ExperimentSettings>,
) -> Result<BanditReport>
where
    D: DecisionMaker,
{
    let mut rng = Rng::new(seed);
    let mut total_reward = 0.0;
    let mut total_adjusted_reward = 0.0;
    let mut best_hits = 0u32;
    let mut total_choices = 0u32;
    let mut patches = 0u64;
    let mut l2_nudges = 0usize;
    let mut l2_proposals = 0usize;
    let mut l2_commits = 0usize;
    let mut action_switches = 0usize;
    let mut post_commit_action_changes = 0usize;
    let mut post_commit_arm_changes = 0usize;
    let mut distinct_actions = std::collections::HashSet::new();
    let mut previous_action: Option<String> = None;
    let mut pending_proposal: Option<(usize, String, usize)> = None;
    let mut max_fixed_point_dwell = 0u64;
    let mut consequence_sum = 0.0;
    let mut early_err = None;
    let mut final_score_breakdown = BTreeMap::new();
    let mut recovery_steps = None;
    let mut recovery_streak = 0;
    let mut l1_rollback_count = 0;
    let mut l1_blocked_by_l2_count = 0;
    let mut l2_rollback_count = 0;
    let mut final_dayan_residual = 1.0;
    let mut dwell_hold_count = 0;
    let mut margin_hold_count = 0;
    let mut active_steps = 0;
    let mut committed_policies_applied = 0;
    let mut expert_metrics: [L2ExpertMetrics; 4] =
        core::array::from_fn(|_| L2ExpertMetrics::default());
    let mut lyapunov_vetoes = 0;
    let mut meta_cache_hits = 0;
    let mut recovery_latencies = Vec::new();
    let mut warm_recovery_latencies = Vec::new();
    let mut recovery_started_at = None;
    let mut recovery_warm = false;
    let mut recovery_used_commit = false;
    let mut last_warm_commit: Option<crate::types::L2Policy> = None;
    let mut pipeline = L2PipelineDiagnostics::default();
    let mut diagnostic_samples = Vec::new();
    let collect_diagnostics = experiment.is_some();
    let mut residual_improvement = 0.0;
    let mut initial_dayan_residual = None;
    let mut previous_dayan_residual = None;
    let mut dayan_decreased_steps = 0u64;
    let total_steps = episodes.saturating_mul(steps_per_episode);
    let shift_step = total_steps / 2;
    let recovery_target = total_steps.saturating_sub(shift_step) / 3;

    for ep in 0..episodes {
        // Non-stationary: best arm flips halfway (and once more late if many episodes).
        let best = match scenario {
            "stable" | "fixedpoint" => 0,
            "degraded" if ep >= episodes / 2 => 0,
            _ if ep >= episodes / 2 && !(episodes >= 4 && ep >= (episodes * 3) / 4) => 1,
            _ => 0,
        };
        if scenario == "degraded" && ep == episodes / 2 {
            kernel.inner_mut().l0.memory.cas.avg_prediction_error = 0.9;
        }
        if scenario == "fixedpoint" {
            kernel.inner_mut().l0.memory.cas.avg_prediction_error =
                if ep < episodes / 2 { 0.2 } else { 0.9 };
        }
        let mut ep_reward = 0.0;

        for step_in_episode in 0..steps_per_episode {
            let global_step = ep * steps_per_episode + step_in_episode;
            let best = if scenario == "cyclic_shift" {
                (global_step / 12) as usize % 2
            } else if matches!(scenario, "regime_shift" | "nonstationary")
                && global_step >= shift_step
            {
                if scenario == "nonstationary" && global_step >= (total_steps * 3) / 4 {
                    0
                } else {
                    1
                }
            } else {
                best
            };
            let mut before_err = kernel.inner().l0.memory.cas.avg_prediction_error;
            if matches!(scenario, "regime_shift" | "cyclic_shift")
                && ((scenario == "regime_shift" && global_step >= shift_step)
                    || (scenario == "cyclic_shift" && global_step % 12 < 3))
            {
                // Inject observation noise before learning and preserve the
                // same pre-step error for the consequence calculation.
                kernel.inner_mut().l0.memory.cas.avg_prediction_error =
                    if global_step == shift_step { 0.9 } else { 0.65 };
                before_err = kernel.inner().l0.memory.cas.avg_prediction_error;
            }
            // Capture the state before L0 consumes the one-shot policy. Both
            // dry-runs must use this exact snapshot: a post-action snapshot has
            // already changed the incumbent/dwell state and cannot attribute
            // this action to L2.
            let dry_run = if collect_diagnostics {
                let applied = kernel.inner().l2.pending_policy.effective();
                kernel
                    .inner()
                    .l0
                    .decision
                    .bandit_snapshot()
                    .map(|mut snapshot| {
                        // The snapshot's policy was consumed by the previous action.
                        // run_once replaces it with pending_policy before deciding.
                        snapshot.l2_policy = crate::types::L2Policy::default();
                        let mut baseline = BanditUcbDecisionMaker::default();
                        baseline.restore(snapshot.clone());
                        let (baseline, _) =
                            baseline.dry_run_policy(crate::types::L2Policy::default());
                        let mut treatment = BanditUcbDecisionMaker::default();
                        treatment.restore(snapshot);
                        let (treatment, _) = treatment.dry_run_policy(applied);
                        (baseline, treatment)
                    })
            } else {
                None
            };
            let r = kernel
                .step("maintain coherent self-model omega dayan while maximizing bandit reward")?;
            let after_err = kernel.inner().l0.memory.cas.avg_prediction_error;
            if early_err.is_none() {
                early_err = Some(after_err);
            }
            if r.l1.patched {
                patches += 1;
            }
            let l1_rolled_back = kernel.observe_l1_consequence(after_err - before_err);
            let l1_rollback = l1_rolled_back || r.l1.rollback_effect.is_some();
            let applied = r.l2.applied_policy;
            if let Some(logged_policy) = r
                .trajectory
                .actions
                .first()
                .and_then(|action| action.params.get("l2_policy"))
                .and_then(|value| {
                    serde_json::from_value::<crate::types::L2Policy>(value.clone()).ok()
                })
            {
                debug_assert_eq!(applied, logged_policy);
            }
            let kl_policy = r
                .trajectory
                .actions
                .first()
                .and_then(|action| {
                    serde_json::from_value::<[f64; 2]>(action.params.get("kl_policy")?.clone()).ok()
                })
                .unwrap_or([1.0, 0.0]);
            if r.l2.effect_nudge.is_some() {
                l2_nudges += 1;
            }
            if r.l2.modulation_proposed {
                l2_proposals += 1;
            }
            if r.l2.modulation_committed {
                l2_commits += 1;
            }
            if collect_diagnostics {
                pipeline.observations += 1;
                pipeline.spectral_active += u64::from(
                    r.l2.spectral_output
                        .is_some_and(|output| output.state == crate::l2::L2State::Active),
                );
                pipeline.history_discounts += u64::from(
                    r.l2.spectral_output
                        .is_some_and(|output| output.regime_detected),
                );
                match r.l2.rejection_reason.as_deref() {
                    Some("spectral_gate") => pipeline.spectral_rejections += 1,
                    Some("lyapunov_veto") => pipeline.lyapunov_rejections += 1,
                    Some("commit_cooldown") => pipeline.cooldown_rejections += 1,
                    Some("commit_threshold") | Some("trust_or_confidence_zero") => {
                        pipeline.confidence_rejections += 1
                    }
                    _ => {}
                }
            }
            max_fixed_point_dwell = max_fixed_point_dwell.max(r.l2.dwell_steps);
            final_dayan_residual = r.l2.dayan_residual;
            residual_improvement += previous_dayan_residual
                .map(|previous| previous - r.l2.dayan_residual)
                .unwrap_or(0.0);
            dayan_decreased_steps += u64::from(
                previous_dayan_residual
                    .map(|previous| r.l2.dayan_residual < previous)
                    .unwrap_or(false),
            );
            initial_dayan_residual.get_or_insert(r.l2.dayan_residual);
            previous_dayan_residual = Some(r.l2.dayan_residual);
            let l2_policy_applied =
                r.l2.decision
                    .as_ref()
                    .map(|decision| decision.l2_policy_applied)
                    .unwrap_or(applied.committed);
            if collect_diagnostics {
                pipeline.dry_runs += 1;
                if let Some((baseline, treatment)) = &dry_run {
                    let candidate_changed = baseline.candidate_arm != treatment.candidate_arm;
                    let selected_changed = baseline.selected_arm != treatment.selected_arm;
                    pipeline.candidate_changes += u64::from(candidate_changed);
                    pipeline.selected_changes += u64::from(selected_changed);
                    pipeline.candidate_changes_not_selected +=
                        u64::from(candidate_changed && !selected_changed);
                }
                pipeline.proposals += u64::from(r.l2.modulation_committed);
                let spec = r.l2.spectral_output;
                diagnostic_samples.push(L2DiagnosticSample {
                    step: kernel.inner().total_steps,
                    selected_arm: r.l2.decision.as_ref().map(|d| d.selected_arm).unwrap_or(0),
                    optimal_arm: best,
                    reward: 0.0,
                    spectral_bias: spec.map(|s| s.bias).unwrap_or(0.0),
                    normalized_energy: spec.map(|s| s.normalized_energy).unwrap_or(0.0),
                    spectral_dc_drift: spec.map(|s| s.dc_drift).unwrap_or(0.0),
                    convergence_residual: spec.map(|s| s.convergence_residual).unwrap_or(0.0),
                    controller_residual: r.l2.dayan_residual,
                    alpha: r.l2.alpha,
                    beta: r.l2.beta,
                    confidence: kernel.inner().l2.controller.model_confidence,
                    proposed_expert: r.l2.modulation_committed.then_some(r.l2.l2_policy.expert),
                    applied: l2_policy_applied,
                    dry_run_baseline_arm: dry_run
                        .as_ref()
                        .map(|(baseline, _)| baseline.selected_arm),
                    dry_run_treatment_arm: dry_run
                        .as_ref()
                        .map(|(_, treatment)| treatment.selected_arm),
                    dry_run_baseline_candidate: dry_run
                        .as_ref()
                        .map(|(baseline, _)| baseline.candidate_arm),
                    dry_run_treatment_candidate: dry_run
                        .as_ref()
                        .map(|(_, treatment)| treatment.candidate_arm),
                    rejection_reason: r.l2.rejection_reason.clone(),
                });
            }
            active_steps += u64::from(r.l2.gate_state == crate::l2::control::L2GateState::Active);
            committed_policies_applied += u64::from(l2_policy_applied);
            lyapunov_vetoes += u64::from(r.l2.lyapunov_veto);
            meta_cache_hits += u64::from(r.l2.meta_cache_hit);
            if let Some(decision) = &r.l2.decision {
                dwell_hold_count += u64::from(decision.dwell_suppressed);
                margin_hold_count += u64::from(decision.margin_suppressed);
            }
            if !r.l2.score_breakdown.is_empty() {
                final_score_breakdown = r.l2.score_breakdown.clone();
            }
            let action = r
                .trajectory
                .actions
                .first()
                .map(|a| a.name.clone())
                .unwrap_or_else(|| "observe".into());
            let arm = arm_for_action(&action);
            distinct_actions.insert(action.clone());
            if previous_action
                .as_deref()
                .map(|prev| prev != action)
                .unwrap_or(false)
            {
                action_switches += 1;
            }
            if let Some((commit_step, before_action, before_arm)) = pending_proposal.take() {
                debug_assert_eq!(commit_step + 1, kernel.inner().total_steps as usize);
                if l2_policy_applied {
                    if action != before_action {
                        post_commit_action_changes += 1;
                    }
                    if arm != before_arm {
                        post_commit_arm_changes += 1;
                    }
                }
            }
            if r.l2.modulation_committed {
                pending_proposal = Some((kernel.inner().total_steps as usize, action.clone(), arm));
            }
            previous_action = Some(action.clone());
            let p = if scenario == "degraded" && ep >= episodes / 2 {
                if arm == best {
                    0.45
                } else {
                    0.35
                }
            } else if arm == best {
                0.85
            } else {
                0.25
            };
            let reward = if rng.next_f64() < p { 1.0 } else { 0.0 };
            if let Some(sample) = diagnostic_samples.last_mut() {
                sample.reward = reward;
            }
            if let Some(proposed) = r
                .trajectory
                .actions
                .first()
                .and_then(|action| action.params.get("l2_proposed_policy"))
                .and_then(|value| {
                    serde_json::from_value::<crate::types::L2Policy>(value.clone()).ok()
                })
                .filter(|policy| policy.committed && policy.expert < 4)
            {
                let metrics = &mut expert_metrics[proposed.expert];
                metrics.committed += 1;
                if l2_policy_applied {
                    metrics.applied += 1;
                    metrics.reward_sum += reward;
                } else {
                    metrics.not_applied += 1;
                }
            }

            let rollback_count = u64::from(l1_rollback) + u64::from(r.l1.safety_degraded);
            let switch_cost =
                r.l2.decision
                    .as_ref()
                    .filter(|decision| decision.switched && decision.selected_arm == arm)
                    .map(|decision| decision.switch_cost_applied)
                    .unwrap_or(0.0);
            let rollback_penalty = kernel
                .inner()
                .l0
                .decision
                .bandit_config()
                .map(|config| config.rollback_penalty)
                .unwrap_or(0.0);
            let adjusted_reward = reward
                - 0.25 * (after_err - before_err)
                - rollback_penalty * rollback_count as f64
                - switch_cost;
            total_adjusted_reward += adjusted_reward;
            kernel.inner_mut().l0.memory.record_reward(&action, reward);
            // External reward is separated from error improvement and explicit
            // L1 safety costs so a rollback cannot disappear behind a good error.
            kernel.inner_mut().l0.decision.observe_with_feedback(
                arm,
                reward,
                crate::types::DecisionFeedback {
                    l1_rollback,
                    safety_degradation: r.l1.safety_degraded,
                    error_delta: after_err - before_err,
                },
            );
            debug_assert!(
                kernel.inner().l0.decision.bandit_config().is_none()
                    || kernel
                        .inner()
                        .l0
                        .decision
                        .l2_decision()
                        .and_then(|decision| decision.adjusted_reward)
                        == Some(adjusted_reward),
                "reported net reward must equal the UCB learning feedback"
            );
            kernel.observe_l2_feedback(
                reward,
                after_err,
                l1_rollback,
                kernel.inner().l2.last_consequence_score,
                kl_policy,
            );
            let consequence_score = 0.60 * (reward - 0.5) - 0.25 * (after_err - before_err);
            consequence_sum += consequence_score;
            kernel.observe_l2_consequence(reward - 0.5, after_err - before_err, 0.0);
            if kernel.inner().l2.last_consequence_score < -0.05
                && kernel.inner().l2.rollback_effect.is_some()
            {
                l2_rollback_count += 1;
            }
            l1_blocked_by_l2_count += u64::from(r.l1_blocked_by_l2);
            l1_rollback_count += u64::from(l1_rollback);
            if r.l2.modulation_committed {
                last_warm_commit = kernel
                    .inner()
                    .l2
                    .controller
                    .meta_cache_hit
                    .then_some(r.l2.l2_policy);
            }
            recovery_used_commit |= last_warm_commit == Some(applied) && applied.committed;
            if matches!(scenario, "regime_shift" | "cyclic_shift") {
                let transition = (scenario == "regime_shift" && global_step == shift_step)
                    || (scenario == "cyclic_shift"
                        && global_step > 0
                        && global_step.is_multiple_of(12));
                if transition {
                    recovery_started_at = Some(global_step);
                    recovery_streak = 0;
                    recovery_warm = false;
                    recovery_used_commit = false;
                    last_warm_commit = None;
                }
                let target = if scenario == "regime_shift" {
                    recovery_target
                } else {
                    3
                };
                if let Some(start) = recovery_started_at {
                    recovery_warm |= kernel.inner().l2.controller.meta_cache_hit;
                    recovery_streak = if arm == best { recovery_streak + 1 } else { 0 };
                    if recovery_streak >= target.max(1) {
                        let latency = global_step - start + 1;
                        recovery_latencies.push(latency);
                        if recovery_warm && recovery_used_commit {
                            warm_recovery_latencies.push(latency);
                        }
                        recovery_steps.get_or_insert(latency);
                        recovery_started_at = None;
                    }
                }
            }

            ep_reward += reward;
            total_reward += reward;
            total_choices += 1;
            if arm == best {
                best_hits += 1;
            }
        }

        kernel.audit_task("bandit2", ep_reward, steps_per_episode)?;
    }

    let final_err = kernel.inner().l0.memory.cas.avg_prediction_error;
    let initial_err = early_err.unwrap_or(final_err);
    let effect = &kernel.inner().l0.memory.cognitive_effect;
    let idle_threshold = kernel.inner().l0.learner.decay_idle_threshold;
    let st = kernel.inner().l0.memory.strategy.stats(idle_threshold);
    let audit = kernel.audit_summary()?;
    let status = kernel.status();

    let signals = collect_diagnostics.then(|| signal_diagnostics(&diagnostic_samples));
    Ok(BanditReport {
        scenario: scenario.into(),
        episodes,
        steps_per_episode,
        mean_reward: if total_choices == 0 {
            0.0
        } else {
            total_reward / total_choices as f64
        },
        mean_adjusted_reward: total_adjusted_reward / total_choices.max(1) as f64,
        best_arm_rate: if total_choices == 0 {
            0.0
        } else {
            best_hits as f64 / total_choices as f64
        },
        final_damping: effect.error_damping,
        final_explore_bonus: effect.explore_bonus,
        final_risk_tolerance: effect.risk_tolerance,
        error_decreased: final_err < initial_err,
        patches_accepted: patches,
        seed,
        strategy_count: st.strategy_count,
        idle_strategy_count: st.idle_count,
        mean_strategy_weight: st.mean_weight,
        mean_idle_steps: st.mean_idle_steps,
        max_idle_steps: st.max_idle_steps,
        mean_idle_weight: st.mean_idle_weight,
        mean_active_weight: st.mean_active_weight,
        initial_avg_error: initial_err,
        final_avg_error: final_err,
        fixed_point_enters: audit.fixed_point_enters,
        fixed_point_exits: audit.fixed_point_exits,
        max_fixed_point_dwell,
        l2_nudges,
        l2_proposals,
        l2_commits,
        action_switches,
        post_commit_action_changes,
        post_commit_arm_changes,
        distinct_actions: distinct_actions.len(),
        mean_l2_consequence_score: if total_choices == 0 {
            0.0
        } else {
            consequence_sum / total_choices as f64
        },
        final_score_breakdown,
        final_alignment_score: status.last_alignment_score,
        recovery_steps,
        l1_rollback_count,
        l1_blocked_by_l2_count,
        l2_rollback_count,
        dayan_converged: final_dayan_residual <= 0.18
            && dayan_decreased_steps > 0
            && initial_dayan_residual
                .map(|initial| final_dayan_residual <= initial)
                .unwrap_or(false),
        final_dayan_residual,
        dwell_hold_count,
        margin_hold_count,
        active_steps,
        committed_policies_applied,
        expert_metrics,
        lyapunov_vetoes,
        meta_cache_hits,
        recovery_latencies,
        warm_recovery_latencies,
        mean_residual_improvement: residual_improvement / total_choices.max(1) as f64,
        experiment,
        pipeline: collect_diagnostics.then_some(pipeline),
        diagnostics: collect_diagnostics.then_some(diagnostic_samples),
        signals,
    })
}
