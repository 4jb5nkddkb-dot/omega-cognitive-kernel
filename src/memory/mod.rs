#[allow(unused_imports)]
use crate::prelude::*;

pub mod cas;
pub mod case;
pub mod consolidation;
pub mod strategy;
pub mod weights;

use crate::error::Result;
use crate::types::{RuleEffect, Trajectory};
use alloc::collections::BTreeMap;
use cas::CasState;
use case::CaseMemory;
use strategy::StrategyMemory;

pub use weights::{
    export_weights, migrate_payload, squash_delta_history, verify_weights, WeightsPayload,
    WEIGHTS_MAGIC, WEIGHTS_VERSION,
};

#[derive(Debug, Default)]
pub struct MemoryFacade {
    pub case: CaseMemory,
    pub strategy: StrategyMemory,
    pub cas: CasState,
    /// Active structured cognitive effect (updated when L1 commits a patch).
    pub cognitive_effect: RuleEffect,
}

impl MemoryFacade {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn retrieve(&self, query: &str, k: usize) -> Result<BTreeMap<String, serde_json::Value>> {
        let mut ctx = BTreeMap::new();
        let cases = self.case.retrieve(query, k);
        let strategies = self.strategy.retrieve(query, k);
        ctx.insert(
            "cases".into(),
            serde_json::to_value(cases).unwrap_or_default(),
        );
        ctx.insert(
            "strategies".into(),
            serde_json::to_value(strategies).unwrap_or_default(),
        );
        ctx.insert(
            "cas".into(),
            serde_json::to_value(&self.cas).unwrap_or_default(),
        );
        ctx.insert(
            "cognitive_effect".into(),
            serde_json::to_value(&self.cognitive_effect).unwrap_or_default(),
        );
        Ok(ctx)
    }

    /// Raw case/strategy/CAS absorb without idle decay.
    /// Prefer `Learner::update` for the full learning path.
    pub fn update(&mut self, traj: &Trajectory) -> Result<()> {
        self.case.add(traj);
        self.strategy.absorb(traj);
        self.cas.update(traj);
        Ok(())
    }

    /// Feed external task reward into strategy memory (closes the task loop).
    pub fn record_reward(&mut self, action: &str, reward: f64) {
        let r = reward.clamp(0.0, 1.0);
        self.strategy.absorb_reward(action, r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Action, Trajectory};
    use alloc::collections::BTreeMap;

    fn sample_traj() -> Trajectory {
        let mut meta = BTreeMap::new();
        meta.insert("goal".into(), serde_json::json!("test"));
        Trajectory {
            observations: vec![],
            predictions: vec![],
            actions: vec![Action {
                name: "observe".into(),
                params: BTreeMap::new(),
                constraints_checked: true,
            }],
            outcomes: vec![],
            prediction_errors: vec![0.15],
            meta,
        }
    }

    #[test]
    fn update_and_retrieve_roundtrip() {
        let mut mem = MemoryFacade::new();
        mem.update(&sample_traj()).unwrap();
        let ctx = mem.retrieve("test", 3).unwrap();
        assert!(ctx.contains_key("cases"));
        assert!(ctx.contains_key("strategies"));
        assert!(ctx.contains_key("cas"));
        assert_eq!(mem.cas.total_steps, 1);
    }
}
