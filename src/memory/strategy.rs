#[allow(unused_imports)]
use crate::prelude::*;

use crate::types::Trajectory;
use alloc::collections::BTreeMap;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
/// Data structure representing strategy.
pub struct Strategy {
    /// Name used to identify this parameter or action.
    pub name: String,
    /// Weight for this value.
    pub weight: f64,
    /// Number of success.
    pub success_count: u32,
    /// Number of fail.
    pub fail_count: u32,
    /// Steps since this strategy was last selected / bumped.
    #[serde(default)]
    pub idle_steps: u32,
}

/// Snapshot of strategy-decay observability for tasks / status.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StrategyStats {
    /// Number of stored strategies.
    pub strategy_count: usize,
    /// Number of idle.
    pub idle_count: usize,
    /// Mean weight for this value.
    pub mean_weight: f64,
    /// Number of mean idle.
    pub mean_idle_steps: f64,
    /// Maximum idle steps.
    pub max_idle_steps: u32,
    /// Mean idle weight for this value.
    pub mean_idle_weight: f64,
    /// Mean active weight for this value.
    pub mean_active_weight: f64,
}

#[derive(Debug, Default)]
/// Data structure representing strategy memory.
pub struct StrategyMemory {
    strategies: BTreeMap<String, Strategy>,
}

impl StrategyMemory {
    /// Performs absorb for this type.
    pub fn absorb(&mut self, traj: &Trajectory) {
        for s in self.strategies.values_mut() {
            s.idle_steps = s.idle_steps.saturating_add(1);
        }

        let success = traj.prediction_errors.iter().all(|&e| e < 0.4);
        let key = if traj.actions.is_empty() {
            "noop".to_string()
        } else {
            traj.actions[0].name.clone()
        };
        self.bump(&key, success);
    }

    /// Performs absorb reward for this type.
    pub fn absorb_reward(&mut self, action: &str, reward: f64) {
        let success = reward >= 0.5;
        self.bump(action, success);
        let entry = self
            .strategies
            .entry(action.to_string())
            .or_insert(Strategy {
                name: action.to_string(),
                weight: 1.0,
                success_count: 0,
                fail_count: 0,
                idle_steps: 0,
            });
        let delta = (reward - 0.5) * 0.2;
        entry.weight = (entry.weight + delta).clamp(0.1, 10.0);
        entry.idle_steps = 0;
    }

    fn bump(&mut self, key: &str, success: bool) {
        let entry = self.strategies.entry(key.to_string()).or_insert(Strategy {
            name: key.to_string(),
            weight: 1.0,
            success_count: 0,
            fail_count: 0,
            idle_steps: 0,
        });
        entry.idle_steps = 0;
        if success {
            entry.success_count += 1;
            entry.weight = (entry.weight * 1.05).min(10.0);
        } else {
            entry.fail_count += 1;
            entry.weight = (entry.weight * 0.95).max(0.1);
        }
    }

    /// Operator / integrator nudge: set weight for an existing strategy.
    /// Returns false if the name is unknown.
    pub fn set_weight(&mut self, name: &str, weight: f64) -> bool {
        if let Some(s) = self.strategies.get_mut(name) {
            s.weight = weight.clamp(0.1, 10.0);
            s.idle_steps = 0;
            true
        } else {
            false
        }
    }

    /// Slowly decay weights of strategies that have been idle for a while.
    pub fn decay_idle(&mut self, idle_threshold: u32, factor: f64) {
        let factor = factor.clamp(0.5, 0.99);
        for s in self.strategies.values_mut() {
            if s.idle_steps >= idle_threshold {
                s.weight = (s.weight * factor).max(0.1);
            }
        }
    }

    /// Performs stats for this type.
    pub fn stats(&self, idle_threshold: u32) -> StrategyStats {
        let n = self.strategies.len();
        if n == 0 {
            return StrategyStats::default();
        }
        let mut sum_w = 0.0;
        let mut sum_idle = 0u64;
        let mut max_idle = 0u32;
        let mut idle_count = 0usize;
        let mut sum_idle_w = 0.0;
        let mut sum_active_w = 0.0;
        let mut active_count = 0usize;

        let mut ordered: Vec<_> = self.strategies.values().collect();
        ordered.sort_unstable_by(|left, right| left.name.cmp(&right.name));
        for s in ordered {
            sum_w += s.weight;
            sum_idle += s.idle_steps as u64;
            max_idle = max_idle.max(s.idle_steps);
            if s.idle_steps >= idle_threshold {
                idle_count += 1;
                sum_idle_w += s.weight;
            } else {
                active_count += 1;
                sum_active_w += s.weight;
            }
        }

        StrategyStats {
            strategy_count: n,
            idle_count,
            mean_weight: sum_w / n as f64,
            mean_idle_steps: sum_idle as f64 / n as f64,
            max_idle_steps: max_idle,
            mean_idle_weight: if idle_count == 0 {
                0.0
            } else {
                sum_idle_w / idle_count as f64
            },
            mean_active_weight: if active_count == 0 {
                0.0
            } else {
                sum_active_w / active_count as f64
            },
        }
    }

    /// Performs retrieve for this type.
    pub fn retrieve(&self, _query: &str, k: usize) -> Vec<Strategy> {
        let mut v: Vec<_> = self.strategies.values().cloned().collect();
        v.sort_by(|a, b| {
            b.weight
                .partial_cmp(&a.weight)
                .unwrap_or(core::cmp::Ordering::Equal)
                .then_with(|| a.name.cmp(&b.name))
        });
        v.into_iter().take(k).collect()
    }

    /// Performs snapshot for this type.
    pub fn snapshot(&self) -> BTreeMap<String, Strategy> {
        self.strategies.clone()
    }

    /// Performs restore for this type.
    pub fn restore(strategies: BTreeMap<String, Strategy>) -> Self {
        Self { strategies }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Action, Trajectory};
    use alloc::collections::BTreeMap;

    fn traj_with_action(name: &str, low_error: bool) -> Trajectory {
        Trajectory {
            observations: vec![],
            predictions: vec![],
            actions: vec![Action {
                name: name.into(),
                params: BTreeMap::new(),
                constraints_checked: true,
            }],
            outcomes: vec![],
            prediction_errors: if low_error { vec![0.1] } else { vec![0.8] },
            meta: BTreeMap::new(),
        }
    }

    #[test]
    fn success_increases_weight() {
        let mut sm = StrategyMemory::default();
        sm.absorb(&traj_with_action("observe", true));
        sm.absorb(&traj_with_action("observe", true));
        let strategies = sm.retrieve("any", 5);
        assert_eq!(strategies.len(), 1);
        assert!(strategies[0].weight > 1.0);
        assert_eq!(strategies[0].success_count, 2);
    }

    #[test]
    fn failure_decreases_weight() {
        let mut sm = StrategyMemory::default();
        sm.absorb(&traj_with_action("risky", false));
        let strategies = sm.retrieve("any", 5);
        assert!(strategies[0].weight < 1.0);
        assert_eq!(strategies[0].fail_count, 1);
    }

    #[test]
    fn set_weight_clamps() {
        let mut sm = StrategyMemory::default();
        sm.absorb(&traj_with_action("observe", true));
        assert!(sm.set_weight("observe", 99.0));
        assert!((sm.retrieve("", 1)[0].weight - 10.0).abs() < 1e-9);
        assert!(!sm.set_weight("missing", 1.0));
    }

    #[test]
    fn idle_decay_lowers_unused_strategy() {
        let mut sm = StrategyMemory::default();
        sm.absorb(&traj_with_action("explore", true));
        let before = sm.retrieve("any", 1)[0].weight;
        for _ in 0..6 {
            sm.absorb(&traj_with_action("observe", true));
        }
        sm.decay_idle(3, 0.9);
        let explore = sm
            .retrieve("any", 10)
            .into_iter()
            .find(|s| s.name == "explore")
            .unwrap();
        assert!(explore.weight < before);
    }

    #[test]
    fn stats_reports_idle() {
        let mut sm = StrategyMemory::default();
        sm.absorb(&traj_with_action("explore", true));
        for _ in 0..6 {
            sm.absorb(&traj_with_action("observe", true));
        }
        let st = sm.stats(3);
        assert!(st.strategy_count >= 2);
        assert!(st.idle_count >= 1);
        assert!(st.max_idle_steps >= 3);
    }
}
