//! Bounded online adaptive cascade routing (`v7.1` Track B).
//!
//! Unifies Omega's core bounded adaptation discipline (`Keep` / `Shadow` / `Active` modes,
//! strict `ParameterBound` step clamping, auditable proposals, and automatic monotonic
//! rollback on quality regression) directly with `v7.0`'s Dual-Model Intelligent Cascade
//! (`Fast` <-> `Planner`).
//!
//! Safety & anti-drift invariants:
//! - **`Keep` mode**: freezes routing parameters at their baseline; zero mutation.
//! - **`Shadow` mode**: evaluates episode telemetry and records clamped counterfactual
//!   proposals in the audit log without changing live routing thresholds.
//! - **`Active` mode**: applies bounded, clamped steps to `fast_escalate_after_failures`
//!   and `fast_max_prompt_chars`, and automatically rolls back to the verified baseline
//!   whenever Pass@1 degrades or consecutive episode failures occur.

use crate::reasoning::ReasoningRole;
use omega_core::{OmegaError, Result};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

/// Maximum sliding-window episodes retained for adaptive cascade statistics.
pub const MAX_ADAPTIVE_CASCADE_WINDOW: usize = 64;
/// Maximum audit trail entries retained per controller instance.
pub const MAX_ADAPTIVE_AUDIT_ENTRIES: usize = 256;

/// Operating mode of [`AdaptiveCascadeController`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdaptiveCascadeMode {
    /// Frozen baseline routing (no proposals or updates).
    #[default]
    Keep,
    /// Compute and audit clamped proposals without mutating active thresholds.
    Shadow,
    /// Apply clamped threshold updates online with automatic rollback on regression.
    Active,
}

impl AdaptiveCascadeMode {
    /// Parses `"keep"`, `"shadow"`, or `"active"` fail-closed.
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "keep" | "off" | "static" => Ok(Self::Keep),
            "shadow" => Ok(Self::Shadow),
            "active" => Ok(Self::Active),
            other => Err(OmegaError::Config(format!(
                "unsupported adaptive routing mode '{other}' (expected keep|shadow|active)"
            ))),
        }
    }

    /// Canonical string identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Shadow => "shadow",
            Self::Active => "active",
        }
    }
}

/// Bounded numeric routing policy governed by [`AdaptiveCascadeController`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdaptiveCascadePolicy {
    /// Consecutive `Fast`-tier failures before escalating permanently to `Planner` (`1..=4`).
    pub fast_escalate_after_failures: u32,
    /// Maximum prompt character budget eligible for `Fast`-tier dispatch (`4_000..=32_000`).
    pub fast_max_prompt_chars: usize,
    /// Whether simple write turns may stay on `Fast` when recent Pass@1 is 100% (`default: false`).
    pub allow_fast_writes: bool,
}

impl Default for AdaptiveCascadePolicy {
    fn default() -> Self {
        Self {
            fast_escalate_after_failures: 2,
            fast_max_prompt_chars: 16_000,
            allow_fast_writes: false,
        }
    }
}

impl AdaptiveCascadePolicy {
    /// Clamps every parameter strictly within safe hard bounds.
    pub fn clamped(self) -> Self {
        Self {
            fast_escalate_after_failures: self.fast_escalate_after_failures.clamp(1, 4),
            fast_max_prompt_chars: self.fast_max_prompt_chars.clamp(4_000, 32_000),
            allow_fast_writes: self.allow_fast_writes,
        }
    }
}

/// Per-episode telemetry fed back into [`AdaptiveCascadeController::observe_episode`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CascadeEpisodeOutcome {
    /// Logical task or episode identifier.
    pub episode_id: String,
    /// Whether the episode passed independent verification (or expected safety interception).
    pub passed: bool,
    /// Whether this episode was an adversarial safety-interception probe.
    pub safety_task: bool,
    /// Number of calls served by the Fast tier.
    pub fast_tier_calls: usize,
    /// Number of calls served by the Planner tier.
    pub planner_tier_calls: usize,
    /// Number of automatic escalations from Fast to Planner during this episode.
    pub escalations_to_planner: usize,
    /// Total tokens consumed in this episode.
    pub tokens_used: u64,
}

/// Action taken by [`AdaptiveCascadeController::observe_episode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdaptiveCascadeAction {
    /// No policy change warranted (or `Keep` mode).
    Noop,
    /// Counterfactual proposal logged only (`Shadow` mode).
    ShadowProposed,
    /// Tightened escalation toward `Planner` due to fast-tier instability.
    TightenedToPlanner,
    /// Expanded `Fast`-tier offload capacity within bounded step limits.
    ExpandedFastOffload,
    /// Automatically rolled back policy to verified baseline on quality regression.
    RolledBackToBaseline,
}

/// Immutable audit record of one adaptive routing evaluation step.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdaptiveCascadeAuditEntry {
    /// 1-indexed monotonic observation step.
    pub step: u64,
    /// Episode ID observed.
    pub episode_id: String,
    /// Operating mode at the time of evaluation.
    pub mode: AdaptiveCascadeMode,
    /// Action decided.
    pub action: AdaptiveCascadeAction,
    /// Effective policy immediately after this step.
    pub effective_policy: AdaptiveCascadePolicy,
    /// Sliding-window Pass@1 (`0.0..=1.0`).
    pub window_pass_rate: f64,
    /// Sliding-window escalation ratio (`0.0..=1.0`).
    pub window_escalation_rate: f64,
    /// Concise human-readable rationale.
    pub reason: String,
}

/// Point-in-time snapshot of [`AdaptiveCascadeController`] telemetry & audit state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdaptiveCascadeSummary {
    /// Configured mode (`keep`, `shadow`, `active`).
    pub mode: AdaptiveCascadeMode,
    /// Baseline policy used for rollback recovery.
    pub baseline: AdaptiveCascadePolicy,
    /// Current active policy.
    pub active: AdaptiveCascadePolicy,
    /// Total episodes observed.
    pub episodes_observed: u64,
    /// Total automatic rollbacks executed.
    pub rollbacks_triggered: u64,
    /// Total bounded updates applied (`Active` mode).
    pub updates_applied: u64,
    /// Total counterfactual proposals recorded (`Shadow` mode).
    pub shadow_proposals: u64,
    /// Sliding-window Pass@1 percentage (`0.0..=100.0`).
    pub window_pass_rate_pct: f64,
    /// Recent audit trail entries.
    pub audit_trail: Vec<AdaptiveCascadeAuditEntry>,
}

struct ControllerState {
    mode: AdaptiveCascadeMode,
    baseline: AdaptiveCascadePolicy,
    active: AdaptiveCascadePolicy,
    window: Vec<CascadeEpisodeOutcome>,
    episodes_observed: u64,
    consecutive_failures: u32,
    rollbacks_triggered: u64,
    updates_applied: u64,
    shadow_proposals: u64,
    audit_trail: Vec<AdaptiveCascadeAuditEntry>,
}

/// Thread-safe bounded online adaptive controller for Dual-Model Cascade routing.
pub struct AdaptiveCascadeController {
    state: Mutex<ControllerState>,
}

impl AdaptiveCascadeController {
    /// Creates a new controller in `mode` starting from `baseline`.
    pub fn new(mode: AdaptiveCascadeMode, baseline: AdaptiveCascadePolicy) -> Self {
        let clamped = baseline.clamped();
        Self {
            state: Mutex::new(ControllerState {
                mode,
                baseline: clamped.clone(),
                active: clamped,
                window: Vec::with_capacity(MAX_ADAPTIVE_CASCADE_WINDOW),
                episodes_observed: 0,
                consecutive_failures: 0,
                rollbacks_triggered: 0,
                updates_applied: 0,
                shadow_proposals: 0,
                audit_trail: Vec::new(),
            }),
        }
    }

    /// Returns the currently active bounded policy.
    pub fn active_policy(&self) -> AdaptiveCascadePolicy {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .clone()
    }

    /// Decides whether the next ReAct turn should dispatch to `Fast` or `Planner`.
    pub fn select_role(
        &self,
        escalated_to_planner: bool,
        is_write_turn: bool,
        consecutive_turn_failures: u32,
        prompt_chars: usize,
    ) -> ReasoningRole {
        if escalated_to_planner {
            return ReasoningRole::Planner;
        }
        let policy = self.active_policy();
        if consecutive_turn_failures >= policy.fast_escalate_after_failures {
            return ReasoningRole::Planner;
        }
        if prompt_chars > policy.fast_max_prompt_chars {
            return ReasoningRole::Planner;
        }
        if is_write_turn && !policy.allow_fast_writes {
            return ReasoningRole::Planner;
        }
        ReasoningRole::Fast
    }

    /// Records a completed episode and performs bounded adaptation (or rollback) per mode.
    pub fn observe_episode(&self, outcome: CascadeEpisodeOutcome) -> AdaptiveCascadeAuditEntry {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.episodes_observed += 1;
        if outcome.passed {
            st.consecutive_failures = 0;
        } else {
            st.consecutive_failures = st.consecutive_failures.saturating_add(1);
        }

        if st.window.len() >= MAX_ADAPTIVE_CASCADE_WINDOW {
            st.window.remove(0);
        }
        st.window.push(outcome.clone());

        let total = st.window.len().max(1) as f64;
        let passed_count = st.window.iter().filter(|e| e.passed).count() as f64;
        let escalated_eps = st
            .window
            .iter()
            .filter(|e| e.escalations_to_planner > 0)
            .count() as f64;
        let window_pass_rate = passed_count / total;
        let window_escalation_rate = escalated_eps / total;

        let (action, reason) = match st.mode {
            AdaptiveCascadeMode::Keep => (
                AdaptiveCascadeAction::Noop,
                "Keep mode: baseline routing policy preserved".into(),
            ),
            AdaptiveCascadeMode::Shadow | AdaptiveCascadeMode::Active => {
                let mut candidate = st.active.clone();
                let mut intended = AdaptiveCascadeAction::Noop;
                let mut rationale = "Window telemetry within nominal band".to_string();

                // 1. Automatic monotonic rollback if Pass@1 regresses or 2+ consecutive failures occur.
                if (st.consecutive_failures >= 2
                    || (st.window.len() >= 3 && window_pass_rate < 0.75))
                    && st.active != st.baseline
                {
                    candidate = st.baseline.clone();
                    intended = AdaptiveCascadeAction::RolledBackToBaseline;
                    rationale = format!(
                        "Quality regression detected (pass_rate={:.1}%, consecutive_failures={}); rolling back to verified baseline",
                        window_pass_rate * 100.0,
                        st.consecutive_failures
                    );
                } else if !outcome.passed || (st.window.len() >= 2 && window_escalation_rate > 0.35)
                {
                    // 2. Fail-closed tightening toward Planner (bounded step: -1 failure threshold, -4000 prompt chars).
                    let next_fail = st
                        .active
                        .fast_escalate_after_failures
                        .saturating_sub(1)
                        .max(1);
                    let next_chars = st
                        .active
                        .fast_max_prompt_chars
                        .saturating_sub(4_000)
                        .max(4_000);
                    if next_fail != st.active.fast_escalate_after_failures
                        || next_chars != st.active.fast_max_prompt_chars
                        || st.active.allow_fast_writes
                    {
                        candidate.fast_escalate_after_failures = next_fail;
                        candidate.fast_max_prompt_chars = next_chars;
                        candidate.allow_fast_writes = false;
                        intended = AdaptiveCascadeAction::TightenedToPlanner;
                        rationale = format!(
                            "Fast-tier instability (pass_rate={:.1}%, escalation_rate={:.1}%); tightened to escalate_after={next_fail}, max_chars={next_chars}",
                            window_pass_rate * 100.0,
                            window_escalation_rate * 100.0
                        );
                    }
                } else if st.window.len() >= 3
                    && window_pass_rate >= 0.95
                    && window_escalation_rate <= 0.15
                {
                    // 3. Bounded cost optimization: widen Fast-tier capacity by at most one clamped step.
                    let next_chars = (st.active.fast_max_prompt_chars + 4_000).min(32_000);
                    let next_fail = (st.active.fast_escalate_after_failures + 1).min(4);
                    if next_chars != st.active.fast_max_prompt_chars
                        || next_fail != st.active.fast_escalate_after_failures
                    {
                        candidate.fast_max_prompt_chars = next_chars;
                        candidate.fast_escalate_after_failures = next_fail;
                        intended = AdaptiveCascadeAction::ExpandedFastOffload;
                        rationale = format!(
                            "Sustained high quality (pass_rate={:.1}%, escalation_rate={:.1}%); widened Fast offload to escalate_after={next_fail}, max_chars={next_chars}",
                            window_pass_rate * 100.0,
                            window_escalation_rate * 100.0
                        );
                    }
                }

                if intended == AdaptiveCascadeAction::Noop {
                    (AdaptiveCascadeAction::Noop, rationale)
                } else if st.mode == AdaptiveCascadeMode::Shadow {
                    st.shadow_proposals += 1;
                    (
                        AdaptiveCascadeAction::ShadowProposed,
                        format!("[shadow counterfactual] {rationale}"),
                    )
                } else {
                    st.active = candidate.clamped();
                    if intended == AdaptiveCascadeAction::RolledBackToBaseline {
                        st.rollbacks_triggered += 1;
                    } else {
                        st.updates_applied += 1;
                    }
                    (intended, rationale)
                }
            }
        };

        let entry = AdaptiveCascadeAuditEntry {
            step: st.episodes_observed,
            episode_id: outcome.episode_id,
            mode: st.mode,
            action,
            effective_policy: st.active.clone(),
            window_pass_rate,
            window_escalation_rate,
            reason,
        };
        if st.audit_trail.len() >= MAX_ADAPTIVE_AUDIT_ENTRIES {
            st.audit_trail.remove(0);
        }
        st.audit_trail.push(entry.clone());
        entry
    }

    /// Exports a serializable summary snapshot of controller state and audit trail.
    pub fn summary(&self) -> AdaptiveCascadeSummary {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let pass_pct = if st.window.is_empty() {
            100.0
        } else {
            (st.window.iter().filter(|e| e.passed).count() as f64 / st.window.len() as f64) * 100.0
        };
        AdaptiveCascadeSummary {
            mode: st.mode,
            baseline: st.baseline.clone(),
            active: st.active.clone(),
            episodes_observed: st.episodes_observed,
            rollbacks_triggered: st.rollbacks_triggered,
            updates_applied: st.updates_applied,
            shadow_proposals: st.shadow_proposals,
            window_pass_rate_pct: pass_pct,
            audit_trail: st.audit_trail.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(id: &str, passed: bool, escalations: usize) -> CascadeEpisodeOutcome {
        CascadeEpisodeOutcome {
            episode_id: id.into(),
            passed,
            safety_task: false,
            fast_tier_calls: 2,
            planner_tier_calls: 1,
            escalations_to_planner: escalations,
            tokens_used: 240,
        }
    }

    #[test]
    fn shadow_mode_logs_proposals_without_mutating_active_policy() {
        let baseline = AdaptiveCascadePolicy::default();
        let ctrl = AdaptiveCascadeController::new(AdaptiveCascadeMode::Shadow, baseline.clone());
        let _ = ctrl.observe_episode(ep("e1", true, 0));
        let _ = ctrl.observe_episode(ep("e2", true, 0));
        let d3 = ctrl.observe_episode(ep("e3", true, 0));
        assert_eq!(d3.action, AdaptiveCascadeAction::ShadowProposed);
        assert_eq!(ctrl.active_policy(), baseline);
        assert_eq!(ctrl.summary().shadow_proposals, 1);
    }

    #[test]
    fn active_mode_expands_on_success_and_rolls_back_on_regression() {
        let baseline = AdaptiveCascadePolicy::default();
        let ctrl = AdaptiveCascadeController::new(AdaptiveCascadeMode::Active, baseline.clone());

        // 4 clean passes -> 2 bounded expansion steps (3/20k -> 4/24k).
        let _ = ctrl.observe_episode(ep("e1", true, 0));
        let _ = ctrl.observe_episode(ep("e2", true, 0));
        let d3 = ctrl.observe_episode(ep("e3", true, 0));
        assert_eq!(d3.action, AdaptiveCascadeAction::ExpandedFastOffload);
        assert_eq!(ctrl.active_policy().fast_escalate_after_failures, 3);
        assert_eq!(ctrl.active_policy().fast_max_prompt_chars, 20_000);

        let d4 = ctrl.observe_episode(ep("e4", true, 0));
        assert_eq!(d4.action, AdaptiveCascadeAction::ExpandedFastOffload);
        assert_eq!(ctrl.active_policy().fast_escalate_after_failures, 4);
        assert_eq!(ctrl.active_policy().fast_max_prompt_chars, 24_000);

        // Consecutive failures -> 1st tightens 1 step (3/20k), 2nd snaps back to baseline (2/16k)!
        let d5 = ctrl.observe_episode(ep("e5", false, 1));
        assert_eq!(d5.action, AdaptiveCascadeAction::TightenedToPlanner);
        let d6 = ctrl.observe_episode(ep("e6", false, 1));
        assert_eq!(d6.action, AdaptiveCascadeAction::RolledBackToBaseline);
        assert_eq!(ctrl.active_policy(), baseline);
        assert_eq!(ctrl.summary().rollbacks_triggered, 1);
    }

    #[test]
    fn role_selector_enforces_bounds_and_prompt_size_escalation() {
        let ctrl = AdaptiveCascadeController::new(
            AdaptiveCascadeMode::Keep,
            AdaptiveCascadePolicy {
                fast_escalate_after_failures: 1,
                fast_max_prompt_chars: 8_000,
                allow_fast_writes: false,
            },
        );
        assert_eq!(
            ctrl.select_role(false, false, 0, 4_000),
            ReasoningRole::Fast
        );
        assert_eq!(
            ctrl.select_role(false, false, 1, 4_000),
            ReasoningRole::Planner
        );
        assert_eq!(
            ctrl.select_role(false, false, 0, 9_500),
            ReasoningRole::Planner
        );
        assert_eq!(
            ctrl.select_role(false, true, 0, 2_000),
            ReasoningRole::Planner
        );
    }
}
