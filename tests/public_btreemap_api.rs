use std::collections::BTreeMap;

use omega_cognitive_kernel::l0::{decision::DecisionMaker, predictor::Predictor};
use omega_cognitive_kernel::l2::L2MetaLayer;
use omega_cognitive_kernel::memory::MemoryFacade;
use omega_cognitive_kernel::persist::KernelSnapshot;
use omega_cognitive_kernel::types::{
    Action, Intent, L2Policy, Observation, Prediction, RuleEffect, SystemState, Trajectory,
};
use omega_cognitive_kernel::{Kernel, Result, TrajectoryReplayRow};

struct ExternalAdapters;

impl Predictor for ExternalAdapters {
    fn predict(
        &self,
        _observations: &[Observation],
        _memory_ctx: &BTreeMap<String, serde_json::Value>,
    ) -> Result<Vec<Prediction>> {
        Ok(Vec::new())
    }
}

impl DecisionMaker for ExternalAdapters {
    fn decide(
        &mut self,
        _intent: &Intent,
        _predictions: &[Prediction],
        _constraints: &BTreeMap<String, f64>,
        _memory_ctx: &BTreeMap<String, serde_json::Value>,
    ) -> Result<Vec<Action>> {
        Ok(Vec::new())
    }
}

#[test]
fn public_map_contract_uses_btree_map() {
    let intent = Intent {
        goal: "stable".into(),
        priority: 1.0,
        bias_from_memory: BTreeMap::new(),
    };
    let action = Action {
        name: "observe".into(),
        params: BTreeMap::new(),
        constraints_checked: true,
    };
    let trajectory = Trajectory {
        observations: Vec::new(),
        predictions: Vec::new(),
        actions: vec![action],
        outcomes: Vec::new(),
        prediction_errors: Vec::new(),
        meta: BTreeMap::new(),
    };
    let effect = RuleEffect::default();
    let state = SystemState {
        active_code: BTreeMap::new(),
        highest_attractor: String::new(),
        generative_base: None,
        last_trajectory_summary: None,
        avg_prediction_error: 0.0,
        total_steps: 0,
    };

    let memory_context = MemoryFacade::new().retrieve("stable", 1).unwrap();
    let constraints = omega_cognitive_kernel::safety::default_constraints();
    let mut adapters = ExternalAdapters;
    let _ = adapters.predict(&trajectory.observations, &memory_context);
    let _ = adapters.decide(&intent, &[], &constraints, &memory_context);

    let l2_result = L2MetaLayer::new()
        .step(&state, BTreeMap::new(), BTreeMap::new(), &effect)
        .unwrap();
    let _: &BTreeMap<String, f64> = &l2_result.biases;
    let _: &BTreeMap<String, f64> = &l2_result.constraints;
    let _: &BTreeMap<String, f64> = &l2_result.expert_weights;
    let _: &BTreeMap<String, f64> = &l2_result.score_breakdown;

    let snapshot = KernelSnapshot::default();
    let _: &BTreeMap<String, f64> = &snapshot.biases;
    let _: &BTreeMap<String, f64> = &snapshot.constraints;
    let _: &BTreeMap<String, String> = &snapshot.active_modules;

    let kernel = Kernel::with_state_path(std::env::temp_dir().join("omega-public-api-test.json"));
    let _: &BTreeMap<String, f64> = &kernel.inner.biases;
    let _: &BTreeMap<String, f64> = &kernel.inner.constraints;
    let status = kernel.status();
    let _: &BTreeMap<String, f64> = &status.l2_expert_weights;

    let row = TrajectoryReplayRow {
        step: 0,
        action: "observe".into(),
        patched: false,
        avg_err: None,
        goal: None,
        l2_decision: None,
        l2_gate_state: omega_cognitive_kernel::l2::control::L2GateState::Dormant,
        l2_alpha: 0.0,
        l2_expert_weights: BTreeMap::new(),
        l2_beta: 0.0,
        l2_lyapunov_potential: 0.0,
        l2_lyapunov_veto: false,
        l2_meta_cache_hit: false,
        l2_dayan_residual: 0.0,
        l2_applied_policy: L2Policy::default(),
        l2_pending_policy: L2Policy::default(),
    };
    let _: &BTreeMap<String, f64> = &row.l2_expert_weights;
}
