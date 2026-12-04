//! Deterministic fault-injection comparison of L0 closed-loop safeguards (v1.6.0):
//!
//! Compares three configurations across identical seeded episodes containing:
//!   1. Healthy baseline steps
//!   2. Sensor fault bursts (low observation confidence + noisy readings)
//!   3. Real model drift under a blindly confident predictor (low uncertainty, high outcome residual)
//!   4. Post-drift recovery
//!
//! Usage:
//!     cargo run --example l0_closed_loop_eval

use omega_cognitive_kernel::adaptive::{
    AdaptiveConfig, AdaptiveMode, AdaptiveStateMachine, L0AdaptiveBridge, ParameterBound,
    PolicySnapshot,
};
use omega_cognitive_kernel::error::Result;
use omega_cognitive_kernel::l0::decision::DecisionMaker;
use omega_cognitive_kernel::l0::executor::Executor;
use omega_cognitive_kernel::l0::observer::Observer;
use omega_cognitive_kernel::l0::predictor::Predictor;
use omega_cognitive_kernel::l0::{
    AttributionTrackerConfig, ErrorAttribution, L0GateConfig, L0WorldLayer,
};
use omega_cognitive_kernel::l1::learner::Learner;
use omega_cognitive_kernel::memory::MemoryFacade;
use omega_cognitive_kernel::types::{
    Action, Intent, Modality, Observation, Prediction, UtcTimestamp,
};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
enum Phase {
    Healthy,
    SensorFault,
    ModelDrift,
    Recovery,
}

fn phase_for_step(step: usize) -> Phase {
    match step {
        0..=9 => Phase::Healthy,
        10..=17 => Phase::SensorFault,
        18..=29 => Phase::ModelDrift,
        _ => Phase::Recovery,
    }
}

struct ScenarioObserver {
    step: usize,
    seed: u64,
}

impl ScenarioObserver {
    fn next_noise(&mut self) -> f64 {
        self.seed = self
            .seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let unit = ((self.seed >> 33) as f64) / ((1u64 << 31) as f64);
        (unit - 0.5) * 0.2
    }
}

impl Observer for ScenarioObserver {
    fn observe(&mut self) -> Result<Vec<Observation>> {
        let phase = phase_for_step(self.step);
        let noise = self.next_noise();
        let (confidence, latency) = match phase {
            Phase::Healthy | Phase::Recovery => (0.95, 1.0 + noise),
            Phase::SensorFault => (0.20, 9.0 + noise * 5.0),
            Phase::ModelDrift => (0.95, 1.0 + noise),
        };
        Ok(vec![Observation {
            timestamp: UtcTimestamp::from_rfc3339("2026-12-03T00:00:00Z").expect("ts"),
            modality: Modality::Structured,
            content: serde_json::json!({"latency": latency}),
            confidence,
            source: "eval_sensor".into(),
        }])
    }
}

struct BlindConfidentPredictor;

impl Predictor for BlindConfidentPredictor {
    fn predict(
        &self,
        _observations: &[Observation],
        _memory_ctx: &BTreeMap<String, serde_json::Value>,
    ) -> Result<Vec<Prediction>> {
        Ok(vec![Prediction {
            expected: serde_json::json!({"latency": 1.0}),
            uncertainty: 0.08, // blindly confident even during drift
            horizon_secs: 1.0,
        }])
    }
}

struct StaticDecision;

impl DecisionMaker for StaticDecision {
    fn decide(
        &mut self,
        _intent: &Intent,
        _predictions: &[Prediction],
        _constraints: &BTreeMap<String, f64>,
        _memory_ctx: &BTreeMap<String, serde_json::Value>,
    ) -> Result<Vec<Action>> {
        Ok(vec![Action {
            name: "exploit".into(),
            params: BTreeMap::new(),
            constraints_checked: true,
        }])
    }
}

struct ScenarioExecutor {
    step: usize,
    concurrency: f64,
    emit_numeric_outcome: bool,
}

impl Executor for ScenarioExecutor {
    fn execute(&mut self, _actions: &[Action]) -> Result<Vec<serde_json::Value>> {
        let phase = phase_for_step(self.step);
        let actual_latency = match phase {
            Phase::Healthy | Phase::Recovery => 1.0,
            Phase::SensorFault => 1.05, // real system is fine; only sensor is noisy
            Phase::ModelDrift => {
                // Latency degrades with excess concurrency; tightening concurrency lowers residual.
                1.0 + (self.concurrency - 2.0).max(0.0) * 1.25
            }
        };
        let out = if self.emit_numeric_outcome {
            serde_json::json!({"latency": actual_latency})
        } else {
            serde_json::json!({"status": "ok"})
        };
        Ok(vec![out])
    }
}

#[derive(Default)]
struct ArmSummary {
    mean_reported_error: f64,
    drift_mean_error: f64,
    memory_pollutions_during_drift: u64,
    false_sensor_adaptations: u64,
    model_adaptations: u64,
    final_concurrency: f64,
}

fn run_arm(seed: u64, emit_numeric_outcome: bool, use_gate: bool, use_bridge: bool) -> ArmSummary {
    let horizon = 40usize;
    let mut l0 = L0WorldLayer {
        observer: ScenarioObserver { step: 0, seed },
        predictor: BlindConfidentPredictor,
        decision: StaticDecision,
        executor: ScenarioExecutor {
            step: 0,
            concurrency: 10.0,
            emit_numeric_outcome,
        },
        memory: MemoryFacade::new(),
        learner: Learner::default(),
    };
    let gate = L0GateConfig {
        max_apply_uncertainty: Some(0.50),
        max_apply_error: Some(0.40),
        escalate_error: Some(0.95),
        ..L0GateConfig::default()
    };
    let baseline = PolicySnapshot::new(0, BTreeMap::from([("max_concurrency".into(), 10.0)]))
        .expect("baseline");
    let mut machine = AdaptiveStateMachine::new(
        AdaptiveConfig {
            mode: AdaptiveMode::Active,
            ..AdaptiveConfig::default()
        },
        baseline,
    )
    .expect("machine");
    machine
        .set_parameter_bounds(BTreeMap::from([(
            "max_concurrency".into(),
            ParameterBound::new(2.0, 16.0, Some(2.0)).expect("bound"),
        )]))
        .expect("bounds");
    let mut bridge = L0AdaptiveBridge::active(AttributionTrackerConfig::default(), 0.75);

    let intent = Intent {
        goal: "keep latency bounded".into(),
        priority: 1.0,
        bias_from_memory: BTreeMap::new(),
    };

    let mut total_err = 0.0;
    let mut drift_err = 0.0;
    let mut drift_steps = 0usize;
    let mut pollutions = 0u64;
    let mut false_sensor_adapt = 0u64;
    let mut model_adapt = 0u64;

    for step in 0..horizon {
        l0.observer.step = step;
        l0.executor.step = step;
        let before_cas = l0.memory.cas.total_steps;

        let traj = if use_gate {
            l0.step_with_gate(&intent, &BTreeMap::new(), &gate, false)
                .expect("gated step")
        } else {
            l0.step(&intent, &BTreeMap::new()).expect("step")
        };

        let err = traj.prediction_errors.first().copied().unwrap_or(0.0);
        total_err += err;
        if matches!(phase_for_step(step), Phase::ModelDrift) {
            drift_err += err;
            drift_steps += 1;
            if l0.memory.cas.total_steps > before_cas && err > 0.40 {
                pollutions += 1;
            }
        }

        if use_bridge {
            let out = bridge
                .step_from_trajectory(&mut machine, &traj)
                .expect("bridge step");
            if out.confirmed_policy.is_some() {
                if out.attribution.attribution == ErrorAttribution::Sensor {
                    false_sensor_adapt += 1;
                } else if out.attribution.attribution == ErrorAttribution::Model {
                    model_adapt += 1;
                }
                l0.executor.concurrency = machine.confirmed_policy().params["max_concurrency"];
            }
        }
    }

    ArmSummary {
        mean_reported_error: total_err / horizon as f64,
        drift_mean_error: drift_err / drift_steps.max(1) as f64,
        memory_pollutions_during_drift: pollutions,
        false_sensor_adaptations: false_sensor_adapt,
        model_adaptations: model_adapt,
        final_concurrency: l0.executor.concurrency,
    }
}

fn main() {
    let seeds = [7u64, 19, 42, 101, 2026];
    let configs = [
        (
            "A: Legacy (no numeric residual, no gate)",
            false,
            false,
            false,
        ),
        ("B: Real Residual + Two-Stage Gate", true, true, false),
        (
            "C: Full v1.6.0 (Residual + Gate + AttributionBridge)",
            true,
            true,
            true,
        ),
    ];

    println!("| Arm | Seeds | Mean Error | Drift Mean Error | Drift Memory Pollutions | False Sensor Adaptations | Model Adaptations | Final Concurrency |");
    println!("| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |");

    for (label, numeric, gate, bridge) in configs {
        let mut mean_err = 0.0;
        let mut drift_err = 0.0;
        let mut pollutions = 0u64;
        let mut false_sensor = 0u64;
        let mut model_adapt = 0u64;
        let mut final_conc = 0.0;

        for &seed in &seeds {
            let s = run_arm(seed, numeric, gate, bridge);
            mean_err += s.mean_reported_error;
            drift_err += s.drift_mean_error;
            pollutions += s.memory_pollutions_during_drift;
            false_sensor += s.false_sensor_adaptations;
            model_adapt += s.model_adaptations;
            final_conc += s.final_concurrency;
        }
        let n = seeds.len() as f64;
        println!(
            "| {label} | {} | {:.4} | {:.4} | {} | {} | {} | {:.2} |",
            seeds.len(),
            mean_err / n,
            drift_err / n,
            pollutions,
            false_sensor,
            model_adapt,
            final_conc / n,
        );
    }
}
