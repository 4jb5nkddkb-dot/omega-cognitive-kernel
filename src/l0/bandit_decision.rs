//! Standard UCB decision maker for the nonstationary 2-armed bandit task.
//!
//! This is the "standard interpretation": maintain per-arm statistics and
//! pick the arm with the highest upper confidence bound. It coexists with
//! the existing ConstrainedDecisionMaker and is intended for bandit benchmarks
//! and similar discrete choice tasks.

#[allow(unused_imports)]
use crate::prelude::*;

use crate::error::Result;
use crate::l0::decision::DecisionMaker;
use crate::types::{
    Action, BanditConfig, DecisionFeedback, Intent, L2DecisionReason, L2DecisionRecord, Prediction,
};
use alloc::collections::BTreeMap;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
/// Snapshot of bandit UCB .
pub struct BanditUcbSnapshot {
    /// Means for this value.
    pub means: [f64; 2],
    /// Counts for this value.
    pub counts: [u64; 2],
    /// Total for this value.
    pub total: u64,
    /// Optional current arm.
    pub current_arm: Option<usize>,
    /// Number of steps spent in the current regime or arm.
    pub dwell_steps: u64,
    /// Whether safety override is enabled or active.
    pub safety_override: bool,
    /// Most recent decision.
    pub last_decision: Option<L2DecisionRecord>,
    /// Config for this value.
    pub config: BanditConfig,
    #[serde(default)]
    /// L2 policy for this value.
    pub l2_policy: crate::types::L2Policy,
    /// Optional nonstationary discount in (0, 1]; 1 retains classic UCB means.
    pub discount_factor: f64,
}

impl Default for BanditUcbSnapshot {
    fn default() -> Self {
        Self {
            means: [0.5, 0.5],
            counts: [0, 0],
            total: 0,
            current_arm: None,
            dwell_steps: 0,
            safety_override: false,
            last_decision: None,
            config: BanditConfig::default(),
            l2_policy: crate::types::L2Policy::default(),
            discount_factor: 1.0,
        }
    }
}

#[derive(Debug, Clone)]
/// Data structure representing bandit UCB decision maker.
pub struct BanditUcbDecisionMaker {
    state: BanditUcbSnapshot,
    exploration: f64,
    last_kl_policy: [f64; 2],
}

impl Default for BanditUcbDecisionMaker {
    fn default() -> Self {
        Self {
            state: BanditUcbSnapshot::default(),
            exploration: core::f64::consts::SQRT_2,
            last_kl_policy: [1.0, 0.0],
        }
    }
}

impl BanditUcbDecisionMaker {
    /// Creates a new value of this type.
    pub fn new(c: f64) -> Self {
        Self {
            exploration: c.max(0.1),
            ..Self::default()
        }
    }

    /// Performs snapshot for this type.
    pub fn snapshot(&self) -> BanditUcbSnapshot {
        self.state.clone()
    }

    /// Performs restore for this type.
    pub fn restore(&mut self, snapshot: BanditUcbSnapshot) {
        let mut snapshot = snapshot;
        if snapshot.means.iter().any(|mean| !mean.is_finite()) {
            snapshot.means = [0.5, 0.5];
            snapshot.safety_override = true;
        }
        if snapshot.current_arm.is_some_and(|arm| arm >= 2) {
            snapshot.current_arm = None;
            snapshot.dwell_steps = 0;
            snapshot.safety_override = true;
        }
        self.state = snapshot;
        self.last_kl_policy = self.kl_policy();
    }

    /// Performs mean reward for this type.
    pub fn mean_reward(&self, arm: usize) -> Option<f64> {
        self.state.means.get(arm).copied()
    }

    /// Performs config for this type.
    pub fn config(&self) -> &BanditConfig {
        &self.state.config
    }

    /// Dry-run a candidate policy without mutating this decision maker, L0
    /// memory, persistence, or the environment. The returned policy is the one
    /// consumed by this exact decision, not a post-consumption default.
    pub fn dry_run_policy(&self, policy: crate::types::L2Policy) -> (L2DecisionRecord, [f64; 2]) {
        self.dry_run_policy_pair(policy)
    }

    fn dry_run_policy_pair(&self, policy: crate::types::L2Policy) -> (L2DecisionRecord, [f64; 2]) {
        let mut probe = self.clone();
        probe.set_l2_policy(policy);
        let record = probe.decide_arm();
        (record, probe.last_kl_policy)
    }

    /// Return both sides of the counterfactual comparison. Neither branch
    /// mutates this decision maker or the environment.
    pub fn dry_run_counterfactual(
        &self,
        policy: crate::types::L2Policy,
    ) -> ((L2DecisionRecord, [f64; 2]), (L2DecisionRecord, [f64; 2])) {
        (
            self.dry_run_policy(crate::types::L2Policy::default()),
            self.dry_run_policy(policy),
        )
    }

    /// Reduce all sampling statistics together. Exponentially discounted means
    /// retain their semantics; classic sample means are reweighted as if the
    /// discarded fractional observations had the historical mean.
    pub fn discount_history(&mut self, factor: f64) {
        let factor = if factor.is_finite() {
            factor.clamp(0.01, 1.0)
        } else {
            1.0
        };
        if factor >= 1.0 {
            return;
        }
        let previous = self.state.counts;
        let scaled: Vec<f64> = previous.iter().map(|&n| n as f64 * factor).collect();
        let total = scaled.iter().sum::<f64>();
        let mut counts = [0_u64; 2];
        for arm in 0..2 {
            counts[arm] = (libm::floor(scaled[arm]) as u64).min(previous[arm]);
        }
        // Preserve the established arm-order allocation of aggregate rounding
        // remainder, but never assign to an arm with no prior samples or round
        // it above its previous effective count.
        let target_total = libm::floor(total) as u64;
        let mut integer_total = counts[0] + counts[1];
        while integer_total < target_total {
            let candidate = (0..2).find(|&arm| counts[arm] < previous[arm]);
            let Some(arm) = candidate else { break };
            counts[arm] += 1;
            integer_total += 1;
        }
        for (arm, count) in counts.into_iter().enumerate() {
            if self.state.discount_factor >= 1.0 && self.state.counts[arm] > 0 && count == 0 {
                self.state.means[arm] = 0.5;
            }
            self.state.counts[arm] = count;
        }
        self.state.total = integer_total;
    }

    fn sanitized_config(config: BanditConfig) -> BanditConfig {
        BanditConfig {
            switch_margin: config.switch_margin.max(0.0),
            rollback_penalty: config.rollback_penalty.max(0.0),
            switch_cost: config.switch_cost.max(0.0),
            ..config
        }
    }

    /// Performs observe for this type.
    pub fn observe(&mut self, arm: usize, reward: f64) {
        self.observe_with_feedback(arm, reward, DecisionFeedback::default());
    }

    /// Performs observe with feedback for this type.
    pub fn observe_with_feedback(&mut self, arm: usize, reward: f64, feedback: DecisionFeedback) {
        if arm > 1 || !reward.is_finite() || !feedback.error_delta.is_finite() {
            return;
        }
        let switch_cost = self
            .state
            .last_decision
            .as_ref()
            .filter(|d| d.switched && d.selected_arm == arm)
            .map(|d| d.switch_cost_applied)
            .unwrap_or(0.0);
        let rollback = u64::from(feedback.l1_rollback) + u64::from(feedback.safety_degradation);
        let adjusted = reward.clamp(0.0, 1.0)
            - 0.25 * feedback.error_delta
            - self.state.config.rollback_penalty * rollback as f64
            - switch_cost;
        if !adjusted.is_finite() {
            return;
        }
        if self.state.current_arm.is_none() {
            self.state.current_arm = Some(arm);
            self.state.dwell_steps = 1;
        }
        let n = self.state.counts[arm];
        let discount = self.state.discount_factor.clamp(0.01, 1.0);
        self.state.means[arm] = if discount < 1.0 {
            discount * self.state.means[arm] + (1.0 - discount) * adjusted
        } else {
            (self.state.means[arm] * n as f64 + adjusted) / (n as f64 + 1.0)
        };
        self.state.counts[arm] = if discount < 1.0 {
            (self.state.counts[arm] + 1).min(32)
        } else {
            self.state.counts[arm] + 1
        };
        self.state.total += 1;
        if let Some(decision) = self.state.last_decision.as_mut() {
            if decision.selected_arm == arm {
                decision.adjusted_reward = Some(adjusted);
                decision.rollback_count = rollback;
            }
        } else {
            self.state.last_decision = Some(L2DecisionRecord {
                selected_arm: arm,
                selected_bias: if arm == 1 { "explore" } else { "stabilize" }.into(),
                candidate_arm: arm,
                mean_reward: self.state.means[arm],
                exploration_bonus: self.bonus(arm),
                ucb_score: self.record_ucb(arm),
                candidate_ucb_score: self.record_ucb(arm),
                current_ucb_score: self.record_ucb(arm),
                reason: L2DecisionReason::Exploit,
                dwell_steps: self.state.dwell_steps,
                dwell_suppressed: false,
                margin_suppressed: false,
                l2_policy_applied: false,
                switched: false,
                safety_override: false,
                adjusted_reward: Some(adjusted),
                rollback_count: rollback,
                switch_cost_applied: 0.0,
            });
        }
    }

    fn bonus(&self, arm: usize) -> f64 {
        let n = self.state.counts[arm];
        self.exploration * libm::sqrt(libm::log(self.state.total.max(1) as f64) / n.max(1) as f64)
    }

    fn ucb(&self, arm: usize) -> f64 {
        if self.state.counts[arm] == 0 {
            f64::INFINITY
        } else {
            self.state.means[arm] + self.bonus(arm)
        }
    }

    fn record_ucb(&self, arm: usize) -> Option<f64> {
        let score = self.ucb(arm);
        score.is_finite().then_some(score)
    }

    /// Exact solution of `E[R] - beta KL(pi || prior)` for a validated commit.
    pub fn kl_policy(&self) -> [f64; 2] {
        let policy = self.state.l2_policy.effective();
        if !policy.committed {
            return [
                f64::from(self.ucb(0) >= self.ucb(1)),
                f64::from(self.ucb(1) > self.ucb(0)),
            ];
        }
        let rewards = [
            if self.state.counts[0] == 0 {
                1.0
            } else {
                self.ucb(0)
            },
            if self.state.counts[1] == 0 {
                1.0
            } else {
                self.ucb(1)
            },
        ];
        let mut prior = policy.prior;
        // STABILIZE favors the incumbent selected by unmodified L0, not a new
        // incumbent selected using the very prior being constructed.
        if policy.expert == 1 {
            let incumbent = self
                .state
                .current_arm
                .unwrap_or_else(|| usize::from(self.ucb(1) > self.ucb(0)));
            prior = if incumbent == 0 {
                [0.9, 0.1]
            } else {
                [0.1, 0.9]
            };
        } else if policy.expert == 2
            && libm::fabs(prior[0] - 0.5) < 1e-9
            && libm::fabs(prior[1] - 0.5) < 1e-9
        {
            let incumbent = self
                .state
                .current_arm
                .unwrap_or_else(|| usize::from(self.ucb(1) > self.ucb(0)));
            prior = if incumbent == 0 {
                [0.25, 0.75]
            } else {
                [0.75, 0.25]
            };
        }
        if !policy.spectral_weighting {
            return crate::l2::control::kl_regularized_policy(rewards, prior, policy.beta);
        }
        let alpha = if policy.alpha.is_finite() {
            policy.alpha.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let prior = [
            (1.0 - alpha) * 0.5 + alpha * prior[0],
            (1.0 - alpha) * 0.5 + alpha * prior[1],
        ];
        let confidence = if policy.confidence.is_finite() {
            policy.confidence.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let beta_eff = policy.beta * alpha / 0.35 * confidence;
        crate::l2::control::kl_regularized_policy(rewards, prior, beta_eff)
    }

    fn decide_arm(&mut self) -> L2DecisionRecord {
        let policy = self.state.l2_policy.effective();
        let baseline_candidate = if self.ucb(1) > self.ucb(0) { 1 } else { 0 };
        let kl_policy = self.kl_policy();
        self.last_kl_policy = kl_policy;
        let candidate = if policy.committed {
            usize::from(kl_policy[1] > kl_policy[0])
        } else {
            baseline_candidate
        };
        let incumbent = self.state.current_arm;
        let previous_dwell = self.state.dwell_steps;
        let mut selected = incumbent.unwrap_or(candidate);
        let mut reason = if incumbent.is_none() {
            L2DecisionReason::InitialExplore
        } else if candidate == selected {
            if self.bonus(candidate) > self.state.means[candidate] {
                L2DecisionReason::Explore
            } else {
                L2DecisionReason::Exploit
            }
        } else {
            L2DecisionReason::Switched
        };
        let mut dwell_suppressed = false;
        let mut margin_suppressed = false;
        let safety_override = self.state.safety_override;
        // A committed EXPLORE policy gets one candidate evaluation without
        // L0's anti-oscillation holds. Safety always takes precedence, and the
        // policy is consumed after this decision so it cannot act repeatedly.
        let explore_probe = !safety_override && policy.committed && policy.expert == 2;
        if incumbent.is_some() && explore_probe {
            reason = L2DecisionReason::Explore;
        }

        if safety_override && selected != 0 {
            selected = 0;
            reason = L2DecisionReason::SafetyOverride;
        } else if let Some(current) = incumbent {
            if candidate != current
                && !safety_override
                && !explore_probe
                && self.state.counts[candidate] > 0
            {
                if previous_dwell < self.state.config.min_dwell_steps {
                    dwell_suppressed = true;
                }
                if self.ucb(candidate) < self.ucb(current) + self.state.config.switch_margin {
                    margin_suppressed = true;
                }
            }
            if dwell_suppressed || margin_suppressed {
                selected = current;
                if dwell_suppressed {
                    reason = L2DecisionReason::DwellHold;
                } else {
                    reason = L2DecisionReason::MarginHold;
                }
            } else if candidate != current {
                selected = candidate;
            }
        }

        let switched = incumbent.map(|arm| arm != selected).unwrap_or(false);
        self.state.dwell_steps = if switched {
            1
        } else {
            previous_dwell.saturating_add(1)
        };
        self.state.current_arm = Some(selected);
        self.state.safety_override = false;
        let l2_policy_applied = policy.committed
            && !safety_override
            && candidate != baseline_candidate
            && selected == candidate;
        self.state.l2_policy = crate::types::L2Policy::default();
        let record = L2DecisionRecord {
            selected_arm: selected,
            selected_bias: if selected == 1 {
                "explore"
            } else {
                "stabilize"
            }
            .into(),
            candidate_arm: candidate,
            mean_reward: self.state.means[selected],
            exploration_bonus: self.bonus(selected),
            ucb_score: self.record_ucb(selected),
            candidate_ucb_score: self.record_ucb(candidate),
            current_ucb_score: incumbent.and_then(|arm| self.record_ucb(arm)),
            reason,
            dwell_steps: self.state.dwell_steps,
            dwell_suppressed,
            margin_suppressed,
            l2_policy_applied,
            switched,
            safety_override,
            adjusted_reward: None,
            rollback_count: 0,
            switch_cost_applied: if switched {
                self.state.config.switch_cost
            } else {
                0.0
            },
        };
        self.state.last_decision = Some(record.clone());
        record
    }
}

impl DecisionMaker for BanditUcbDecisionMaker {
    fn decide(
        &mut self,
        intent: &Intent,
        _predictions: &[Prediction],
        _constraints: &BTreeMap<String, f64>,
        memory_ctx: &BTreeMap<String, serde_json::Value>,
    ) -> Result<Vec<Action>> {
        let record = self.decide_arm();
        let name = record.selected_bias.clone();
        let effect = memory_ctx
            .get("cognitive_effect")
            .cloned()
            .unwrap_or_default();
        let mut params = BTreeMap::new();
        params.insert(
            "goal".into(),
            serde_json::Value::String(intent.goal.clone()),
        );
        params.insert("arm".into(), serde_json::json!(record.selected_arm));
        params.insert(
            "l2_decision".into(),
            serde_json::to_value(&record)
                .map_err(|e| crate::error::OmegaError::Memory(e.to_string()))?,
        );
        params.insert("rule_effect".into(), effect);
        params.insert("kl_policy".into(), serde_json::json!(self.last_kl_policy));
        params.insert("l2_policy".into(), serde_json::json!(self.state.l2_policy));
        Ok(vec![Action {
            name,
            params,
            constraints_checked: true,
        }])
    }

    fn observe(&mut self, arm: usize, reward: f64) {
        BanditUcbDecisionMaker::observe(self, arm, reward);
    }

    fn observe_with_feedback(&mut self, arm: usize, reward: f64, feedback: DecisionFeedback) {
        BanditUcbDecisionMaker::observe_with_feedback(self, arm, reward, feedback);
    }

    fn set_bandit_config(&mut self, config: BanditConfig) {
        self.state.config = Self::sanitized_config(config);
    }

    fn bandit_config(&self) -> Option<BanditConfig> {
        Some(self.state.config.clone())
    }

    fn set_l2_policy(&mut self, policy: crate::types::L2Policy) {
        self.state.l2_policy = policy.effective();
    }

    fn discount_bandit_history(&mut self, factor: f64) {
        self.discount_history(factor);
    }

    fn l2_decision(&self) -> Option<L2DecisionRecord> {
        self.state.last_decision.clone()
    }

    fn restore_l2_decision(&mut self, decision: L2DecisionRecord) {
        self.state.last_decision = Some(decision);
    }

    fn request_safety_override(&mut self) {
        self.state.safety_override = true;
    }

    fn bandit_snapshot(&self) -> Option<BanditUcbSnapshot> {
        Some(self.snapshot())
    }

    fn restore_bandit_snapshot(&mut self, snapshot: BanditUcbSnapshot) {
        self.restore(snapshot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decision(dm: &mut BanditUcbDecisionMaker) -> L2DecisionRecord {
        dm.decide_arm()
    }

    fn configured() -> BanditUcbDecisionMaker {
        let mut dm = BanditUcbDecisionMaker::default();
        dm.set_bandit_config(BanditConfig {
            min_dwell_steps: 3,
            switch_margin: 0.75,
            rollback_penalty: 2.0,
            switch_cost: 0.0,
        });
        dm
    }

    #[test]
    fn invalid_restored_arm_fails_closed() {
        let mut dm = configured();
        dm.restore(BanditUcbSnapshot {
            current_arm: Some(usize::MAX),
            ..BanditUcbSnapshot::default()
        });
        let restored = decision(&mut dm);
        assert!(restored.selected_arm < 2);
        dm.restore(BanditUcbSnapshot {
            means: [0.1, 0.9],
            counts: [32, 32],
            total: 64,
            current_arm: Some(1),
            ..BanditUcbSnapshot::default()
        });
        dm.request_safety_override();
        dm.restore(BanditUcbSnapshot {
            current_arm: Some(2),
            ..dm.snapshot()
        });
        assert_eq!(decision(&mut dm).selected_arm, 0);
    }

    #[test]
    fn non_finite_reward_and_error_delta_leave_state_unchanged() {
        let mut dm = configured();
        let before = serde_json::to_value(dm.snapshot()).unwrap();
        let invalid_values = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY];

        for value in invalid_values {
            dm.observe(0, value);
            dm.observe_with_feedback(
                0,
                0.75,
                DecisionFeedback {
                    error_delta: value,
                    ..DecisionFeedback::default()
                },
            );
        }

        assert_eq!(serde_json::to_value(dm.snapshot()).unwrap(), before);
        assert!(dm.snapshot().means.iter().all(|mean| mean.is_finite()));
    }

    #[test]
    fn non_finite_restored_means_are_replaced_with_safe_defaults() {
        for invalid_mean in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut dm = configured();
            dm.restore(BanditUcbSnapshot {
                means: [0.1, invalid_mean],
                counts: [2, 3],
                total: 5,
                ..BanditUcbSnapshot::default()
            });

            let restored = dm.snapshot();
            assert_eq!(restored.means, [0.5, 0.5]);
            assert!(restored.safety_override);
            assert!(restored.means.iter().all(|mean| mean.is_finite()));
            assert!(serde_json::to_value(restored).is_ok());
        }
    }

    #[test]
    fn all_noncommitted_l2_states_are_identical_to_keep_l0() {
        let baseline = configured();
        for (gate_state, committed, beta, alpha, expert) in [
            (crate::l2::control::L2GateState::Dormant, false, 2.0, 0.3, 2),
            (crate::l2::control::L2GateState::Active, false, 2.0, 0.3, 2),
            (crate::l2::control::L2GateState::Active, true, 0.0, 0.3, 2),
            (crate::l2::control::L2GateState::Active, true, 2.0, 0.0, 2),
            (crate::l2::control::L2GateState::Active, true, 2.0, 0.3, 0),
            // An active KEEP_L0 proposal cannot smuggle a nonzero prior.
            (crate::l2::control::L2GateState::Dormant, true, 2.0, 0.3, 2),
            (
                crate::l2::control::L2GateState::Active,
                true,
                f64::NAN,
                0.3,
                2,
            ),
        ] {
            let mut treatment = configured();
            treatment.set_l2_policy(crate::types::L2Policy {
                prior: [0.0, 1.0],
                beta,
                alpha,
                committed,
                expert,
                gate_state,
                ..crate::types::L2Policy::default()
            });
            let mut plain = baseline.clone();
            let expected = decision(&mut plain);
            let actual = decision(&mut treatment);
            assert_eq!(actual.selected_arm, expected.selected_arm);
            assert_eq!(actual.reason, expected.reason);
            assert_eq!(treatment.kl_policy(), plain.kl_policy());
            assert!(!treatment.snapshot().l2_policy.committed);
        }
    }

    #[test]
    fn valid_commit_uses_kl_prior() {
        let mut dm = configured();
        dm.restore(BanditUcbSnapshot {
            means: [0.8, 0.2],
            counts: [32, 32],
            total: 256,
            current_arm: Some(0),
            dwell_steps: 5,
            ..dm.snapshot()
        });
        dm.set_l2_policy(crate::types::L2Policy {
            prior: [0.01, 0.99],
            beta: 0.5,
            alpha: 0.1,
            committed: true,
            expert: 2,
            gate_state: crate::l2::control::L2GateState::Active,
            confidence: 0.9,
            spectral_weighting: false,
            expert_probabilities: [0.05, 0.05, 0.85, 0.05],
        });
        dm.set_bandit_config(BanditConfig {
            switch_margin: 0.75,
            ..dm.config().clone()
        });
        assert!(dm.kl_policy()[1] > 0.5);
        let record = decision(&mut dm);
        assert_eq!(record.candidate_arm, 1);
        assert_eq!(record.selected_arm, 1);
        assert!(!record.margin_suppressed);
        assert!(!record.dwell_suppressed);
        assert_eq!(record.reason, L2DecisionReason::Explore);
        assert!(record.l2_policy_applied);
        assert!(!dm.snapshot().l2_policy.committed);
        dm.set_bandit_config(BanditConfig {
            switch_margin: 0.75,
            ..dm.config().clone()
        });
        // Exploration is a one-step probe, not a persistent override.
        dm.observe(1, 0.2);
        dm.restore(BanditUcbSnapshot {
            means: [0.0, 0.5],
            counts: [32, 128],
            total: 9,
            current_arm: Some(0),
            dwell_steps: 2,
            ..dm.snapshot()
        });
        let next = decision(&mut dm);
        assert_eq!(next.reason, L2DecisionReason::DwellHold);
        assert!(!next.l2_policy_applied);
    }

    #[test]
    fn dwell_and_margin_suppress_ucb_switch() {
        let mut dm = configured();
        decision(&mut dm);
        dm.observe(0, 1.0);
        decision(&mut dm);
        dm.observe(1, 0.5);
        dm.observe(0, 0.0);
        dm.restore(BanditUcbSnapshot {
            means: [0.0, 0.5],
            counts: [32, 128],
            total: 9,
            current_arm: Some(0),
            dwell_steps: 2,
            ..dm.snapshot()
        });

        let held = decision(&mut dm);
        assert_eq!(held.selected_arm, 0);
        assert!(held.dwell_suppressed);
        assert_eq!(held.reason, L2DecisionReason::DwellHold);

        let held = decision(&mut dm);
        assert_eq!(held.reason, L2DecisionReason::MarginHold);
        assert!(held.margin_suppressed);
        assert_eq!(held.selected_arm, 0);

        dm.set_bandit_config(BanditConfig {
            switch_margin: 0.0,
            ..dm.config().clone()
        });
        dm.observe(1, 1.0);
        dm.observe(1, 1.0);
        let switched = decision(&mut dm);
        assert_eq!(switched.selected_arm, 1);
        assert!(switched.switched);
        assert_eq!(switched.reason, L2DecisionReason::Switched);
    }

    #[test]
    fn unseen_arm_can_initialize_during_dwell() {
        let mut dm = configured();
        decision(&mut dm);
        dm.observe(0, 1.0);
        let second = decision(&mut dm);
        assert_eq!(second.selected_arm, 1);
        assert!(!second.dwell_suppressed);
    }

    #[test]
    fn rollback_penalty_changes_mean_and_next_arm() {
        let mut penalized = configured();
        let mut normal = configured();
        for dm in [&mut penalized, &mut normal] {
            dm.restore(BanditUcbSnapshot {
                means: [0.8, 0.8],
                counts: [1, 16],
                total: 2,
                current_arm: Some(0),
                dwell_steps: 3,
                last_decision: None,
                ..dm.snapshot()
            });
        }
        penalized.observe_with_feedback(
            0,
            0.8,
            DecisionFeedback {
                l1_rollback: true,
                error_delta: -0.4,
                ..DecisionFeedback::default()
            },
        );
        normal.observe_with_feedback(
            0,
            0.8,
            DecisionFeedback {
                error_delta: -0.4,
                ..DecisionFeedback::default()
            },
        );
        assert!(penalized.mean_reward(0).unwrap() < normal.mean_reward(0).unwrap());
        assert_eq!(penalized.l2_decision().unwrap().rollback_count, 1);
        assert!(penalized.l2_decision().unwrap().adjusted_reward.unwrap() < 0.8);
        for dm in [&mut penalized, &mut normal] {
            let mut state = dm.snapshot();
            state.total = 256;
            state.means[1] = 0.4;
            state.counts[1] = state.counts[0];
            dm.restore(state);
            dm.set_bandit_config(BanditConfig {
                switch_margin: 0.0,
                ..dm.config().clone()
            });
        }
        assert_eq!(decision(&mut penalized).selected_arm, 1);
        assert_eq!(decision(&mut normal).selected_arm, 0);
    }

    #[test]
    fn consumed_policy_does_not_reappear_after_snapshot_restore() {
        let mut dm = configured();
        dm.restore(BanditUcbSnapshot {
            means: [0.8, 0.2],
            counts: [32, 32],
            total: 256,
            current_arm: Some(0),
            dwell_steps: 5,
            ..dm.snapshot()
        });
        dm.set_l2_policy(crate::types::L2Policy {
            prior: [0.01, 0.99],
            beta: 0.5,
            alpha: 0.1,
            committed: true,
            expert: 2,
            gate_state: crate::l2::control::L2GateState::Active,
            confidence: 0.9,
            spectral_weighting: false,
            expert_probabilities: [0.05, 0.05, 0.85, 0.05],
        });
        assert!(decision(&mut dm).l2_policy_applied);
        let mut restored = dm.clone();
        restored.restore(dm.snapshot());
        assert!(!restored.snapshot().l2_policy.committed);
        assert!(!decision(&mut restored).l2_policy_applied);
    }

    #[test]
    fn stabilize_commit_still_obeys_l0_hysteresis() {
        let mut dm = configured();
        dm.restore(BanditUcbSnapshot {
            means: [0.8, 0.2],
            counts: [32, 128],
            total: 9,
            current_arm: Some(0),
            dwell_steps: 5,
            ..dm.snapshot()
        });
        dm.set_l2_policy(crate::types::L2Policy {
            prior: [0.1, 0.9],
            beta: 0.5,
            alpha: 0.1,
            committed: true,
            expert: 1,
            gate_state: crate::l2::control::L2GateState::Active,
            confidence: 0.9,
            spectral_weighting: false,
            expert_probabilities: [0.05, 0.85, 0.05, 0.05],
        });
        let record = decision(&mut dm);
        assert_eq!(record.candidate_arm, 0);
        assert_eq!(record.selected_arm, 0);
        assert!(!record.margin_suppressed);
        assert!(!record.dwell_suppressed);
        // STABILIZE changes the incumbent prior, but this is not an action
        // intervention: its maximizer is identical to the original UCB arm.
        assert!(!record.l2_policy_applied);
    }

    #[test]
    fn history_discount_preserves_counts_and_dry_run_is_immutable() {
        let mut dm = configured();
        dm.restore(BanditUcbSnapshot {
            means: [0.8, 0.2],
            counts: [32, 128],
            total: 160,
            current_arm: Some(0),
            dwell_steps: 5,
            ..dm.snapshot()
        });
        let before = dm.snapshot();
        let _ = dm.dry_run_policy(crate::types::L2Policy::default());
        assert_eq!(dm.snapshot().counts, before.counts);
        dm.discount_history(0.85);
        assert_eq!(dm.snapshot().counts, [28, 108]);
        assert_eq!(dm.snapshot().total, 136);
        dm.observe(0, 1.0);
        assert_eq!(dm.snapshot().total, 137);
    }

    #[test]
    fn history_discount_never_increases_arm_counts() {
        let factors = [0.01, 0.1, 0.25, 0.5, 0.75, 0.85, 0.99];
        for first in 0..=8 {
            for second in 0..=8 {
                for factor in factors {
                    let mut dm = BanditUcbDecisionMaker::default();
                    dm.restore(BanditUcbSnapshot {
                        counts: [first, second],
                        total: first + second,
                        ..BanditUcbSnapshot::default()
                    });
                    dm.discount_history(factor);
                    let discounted = dm.snapshot();
                    assert!(discounted.counts[0] <= first, "{first}, {second}, {factor}");
                    assert!(
                        discounted.counts[1] <= second,
                        "{first}, {second}, {factor}"
                    );
                    assert_eq!(
                        discounted.total,
                        discounted.counts[0] + discounted.counts[1]
                    );
                }
            }
        }
    }

    #[test]
    fn history_discount_does_not_allocate_rounding_remainder_to_empty_arm() {
        let mut dm = BanditUcbDecisionMaker::default();
        dm.restore(BanditUcbSnapshot {
            counts: [0, 10],
            total: 10,
            ..BanditUcbSnapshot::default()
        });
        dm.discount_history(0.2);
        assert_eq!(dm.snapshot().counts, [0, 2]);
        assert_eq!(dm.snapshot().total, 2);
    }

    #[test]
    fn spectral_alpha_and_confidence_weight_kl_once() {
        let mut dm = configured();
        dm.restore(BanditUcbSnapshot {
            means: [0.8, 0.2],
            counts: [32, 32],
            total: 64,
            current_arm: Some(0),
            dwell_steps: 5,
            ..dm.snapshot()
        });
        let policy = |alpha, confidence, beta| crate::types::L2Policy {
            prior: [0.01, 0.99],
            beta,
            alpha,
            committed: true,
            expert: 2,
            gate_state: crate::l2::control::L2GateState::Active,
            confidence,
            spectral_weighting: true,
            expert_probabilities: [0.05, 0.05, 0.85, 0.05],
        };
        dm.set_l2_policy(policy(0.35, 1.0, 2.0));
        let strong = dm.kl_policy();
        dm.set_l2_policy(policy(0.08, 1.0, 2.0));
        let weak = dm.kl_policy();
        assert!(strong[1] > weak[1]);
        // Reducing confidence in this already subcritical-beta regime weakens
        // the explore preference without forcing an argmax flip.
        dm.set_l2_policy(policy(0.35, 0.5, 2.0));
        let lower_confidence = dm.kl_policy();
        assert!(lower_confidence[1] > 0.5);
        assert!(lower_confidence[1] < strong[1]);
        // With a dominant reward, weak confidence must return to UCB's better arm.
        dm.set_l2_policy(policy(0.35, 0.01, 20.0));
        assert!(dm.kl_policy()[0] > 0.5);
    }

    #[test]
    fn safety_override_bypasses_dwell() {
        let mut dm = configured();
        decision(&mut dm);
        dm.observe(0, 1.0);
        decision(&mut dm);
        dm.observe(1, 0.2);
        dm.request_safety_override();
        let decision = decision(&mut dm);
        assert_eq!(decision.reason, L2DecisionReason::SafetyOverride);
        assert_eq!(decision.selected_arm, 0);
        assert!(!decision.dwell_suppressed);
    }
}
