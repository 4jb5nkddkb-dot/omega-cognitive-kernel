#[allow(unused_imports)]
use crate::prelude::*;

/// Deterministic error attribution (`Sensor`/`Model`/`Input`) and `Shan`/`NotShan` streak tracker.
pub mod attribution;
pub mod bandit_decision;
/// Decision-maker traits and policies for selecting actions.
pub mod decision;
/// Action-execution traits and synchronous or asynchronous adapters.
pub mod executor;
/// Two-stage stop-loss error and uncertainty gate (`Apply` / `Hold` / `Escalate`).
pub mod gate;
/// Predictors that combine model-based and lightweight learned dynamics.
pub mod hybrid_predictor;
/// Observation traits and adapters for files, directories, and HTTP sources.
pub mod observer;
/// Prediction traits and model implementations for world state.
pub mod predictor;

// Re-export async traits and adapters when async feature is enabled
#[cfg(feature = "async")]
#[cfg_attr(docsrs, doc(cfg(feature = "async")))]
pub use observer::{
    AsyncDirSnapshotObserver, AsyncFileObserver, AsyncHttpObserver, AsyncObserver,
    AsyncObserverAdapter,
};

#[cfg(feature = "async")]
#[cfg_attr(docsrs, doc(cfg(feature = "async")))]
pub use executor::{AsyncExecutor, AsyncExecutorAdapter, AsyncLoggingExecutor};

pub use attribution::{
    AttributionSnapshot, AttributionTracker, AttributionTrackerConfig, ErrorAttribution,
    HealthRegime, WitnessReceipt,
};
pub use gate::{L0GateConfig, L0GateDecision};
pub use hybrid_predictor::{HybridWorldModel, HybridWorldPredictor, TinyAttentionPredictor};

use crate::error::Result;
use crate::l1::learner::Learner;
use crate::memory::MemoryFacade;
use crate::types::*;
use alloc::collections::BTreeMap;
use serde::{Deserialize, Serialize};

/// Real prediction-vs-observation residual metrics computed across matched numeric dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PredictionResidual {
    /// Root mean squared error across matched finite numeric dimensions.
    pub rmse: f64,
    /// Mean absolute error across matched finite numeric dimensions.
    pub mae: f64,
    /// Number of matched finite numeric dimensions compared.
    pub matched_dims: usize,
}

impl PredictionResidual {
    /// Smoothly normalizes `rmse` into `[0.0, 1.0)` via `rmse / (1.0 + rmse)`.
    pub fn normalized(&self) -> f64 {
        if !self.rmse.is_finite() || self.rmse <= 0.0 {
            0.0
        } else {
            self.rmse / (1.0 + self.rmse)
        }
    }
}

/// Computes numeric residual metrics between a predicted JSON value and an observed/outcome value.
///
/// Supports matching JSON scalars, numeric arrays, and JSON objects with shared finite numeric keys.
/// Returns `None` when no comparable finite numeric dimensions exist.
pub fn compute_prediction_residual(
    expected: &serde_json::Value,
    observed: &serde_json::Value,
) -> Option<PredictionResidual> {
    let mut sum_abs = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    let mut matched_dims = 0_usize;

    let mut accumulate = |pred: f64, actual: f64| {
        if pred.is_finite() && actual.is_finite() {
            let diff = libm::fabs(actual - pred);
            if diff.is_finite() {
                sum_abs += diff;
                sum_sq += diff * diff;
                matched_dims += 1;
            }
        }
    };

    match (expected, observed) {
        (serde_json::Value::Number(p), serde_json::Value::Number(a)) => {
            if let (Some(pv), Some(av)) = (p.as_f64(), a.as_f64()) {
                accumulate(pv, av);
            }
        }
        (serde_json::Value::Array(pa), serde_json::Value::Array(aa)) => {
            for (p, a) in pa.iter().zip(aa.iter()) {
                if let (Some(pv), Some(av)) = (p.as_f64(), a.as_f64()) {
                    accumulate(pv, av);
                }
            }
        }
        (serde_json::Value::Object(pm), serde_json::Value::Object(am)) => {
            for (k, pv_val) in pm {
                if let (Some(pv), Some(av)) = (
                    pv_val.as_f64(),
                    am.get(k).and_then(serde_json::Value::as_f64),
                ) {
                    accumulate(pv, av);
                }
            }
        }
        _ => {}
    }

    if matched_dims == 0 {
        return None;
    }
    let n = matched_dims as f64;
    let mae = sum_abs / n;
    let rmse = libm::sqrt(sum_sq / n);
    if !mae.is_finite() || !rmse.is_finite() {
        return None;
    }
    Some(PredictionResidual {
        rmse,
        mae,
        matched_dims,
    })
}

/// Data structure representing L0 world layer.
pub struct L0WorldLayer<O, P, D, E>
where
    O: observer::Observer,
    P: predictor::Predictor,
    D: decision::DecisionMaker,
    E: executor::Executor,
{
    /// Observer for this value.
    pub observer: O,
    /// Predictor for this value.
    pub predictor: P,
    /// Decision for this value.
    pub decision: D,
    /// Executor for this value.
    pub executor: E,
    /// Memory for this value.
    pub memory: MemoryFacade,
    /// Post-step learning (case/strategy/CAS + idle decay).
    pub learner: Learner,
}

impl<O, P, D, E> L0WorldLayer<O, P, D, E>
where
    O: observer::Observer,
    P: predictor::Predictor,
    D: decision::DecisionMaker,
    E: executor::Executor,
{
    /// Performs one L0 step, computing prediction errors from execution outcomes when comparable
    /// numeric fields exist (falling back to predictor uncertainty otherwise).
    pub fn step(
        &mut self,
        intent: &Intent,
        constraints: &BTreeMap<String, f64>,
    ) -> Result<Trajectory> {
        self.step_with_executor_hooks(intent, constraints, || Ok(()), || Ok(()))
    }

    /// Performs one L0 step and runs a post-execution `observer.observe()` pass so prediction
    /// errors reflect actual post-action observations before falling back to execution outcomes
    /// or predictor uncertainty.
    pub fn step_with_post_observe(
        &mut self,
        intent: &Intent,
        constraints: &BTreeMap<String, f64>,
    ) -> Result<Trajectory> {
        self.step_internal(intent, constraints, || Ok(()), || Ok(()), true, None)
    }

    /// Performs one L0 step guarded by a two-stage [`L0GateConfig`] (`Apply` / `Hold` / `Escalate`).
    ///
    /// - **Pre-execute gate:** If prediction uncertainty breaches `max_apply_uncertainty` or
    ///   `escalate_uncertainty` (or is non-finite), execution hooks, `executor.execute`, and
    ///   `Learner::update` are all skipped.
    /// - **Post-execute gate:** If computed `prediction_errors` breach `max_apply_error` or
    ///   `escalate_error`, `Learner::update` is skipped so anomalous spikes do not pollute
    ///   case memory or strategy weights.
    pub fn step_with_gate(
        &mut self,
        intent: &Intent,
        constraints: &BTreeMap<String, f64>,
        gate: &L0GateConfig,
        post_observe: bool,
    ) -> Result<Trajectory> {
        self.step_internal(
            intent,
            constraints,
            || Ok(()),
            || Ok(()),
            post_observe,
            Some(gate),
        )
    }

    pub(crate) fn step_with_executor_hooks<Before, After>(
        &mut self,
        intent: &Intent,
        constraints: &BTreeMap<String, f64>,
        before_executor: Before,
        after_executor_success: After,
    ) -> Result<Trajectory>
    where
        Before: FnMut() -> Result<()>,
        After: FnMut() -> Result<()>,
    {
        self.step_internal(
            intent,
            constraints,
            before_executor,
            after_executor_success,
            false,
            None,
        )
    }

    fn step_internal<Before, After>(
        &mut self,
        intent: &Intent,
        constraints: &BTreeMap<String, f64>,
        mut before_executor: Before,
        mut after_executor_success: After,
        post_observe: bool,
        gate: Option<&L0GateConfig>,
    ) -> Result<Trajectory>
    where
        Before: FnMut() -> Result<()>,
        After: FnMut() -> Result<()>,
    {
        let observations = self.observer.observe()?;
        let mem_ctx = self.memory.retrieve(&intent.goal, 5)?;
        let predictions = self.predictor.predict(&observations, &mem_ctx)?;
        let actions = self
            .decision
            .decide(intent, &predictions, constraints, &mem_ctx)?;

        let pre_decision = gate
            .map(|cfg| cfg.evaluate_pre_execute(&predictions))
            .unwrap_or(L0GateDecision::Apply);

        let (outcomes, post_observations) = if pre_decision == L0GateDecision::Apply {
            before_executor()?;
            let out = self.executor.execute(&actions)?;
            after_executor_success()?;
            let post_obs = if post_observe {
                self.observer.observe()?
            } else {
                Vec::new()
            };
            (out, post_obs)
        } else {
            (Vec::new(), Vec::new())
        };

        let (errors, residual_summary) =
            self.compute_errors(&predictions, &actions, &outcomes, &post_observations);

        let (final_decision, gate_stage) = if pre_decision != L0GateDecision::Apply {
            (pre_decision, Some("pre_execute"))
        } else if let Some(cfg) = gate {
            let post_dec = cfg.evaluate_post_execute(&errors);
            let stage = if post_dec != L0GateDecision::Apply {
                Some("post_execute")
            } else {
                None
            };
            (post_dec, stage)
        } else {
            (L0GateDecision::Apply, None)
        };

        let learner_updated = final_decision == L0GateDecision::Apply;

        let mut meta = BTreeMap::new();
        meta.insert(
            "goal".into(),
            serde_json::Value::String(intent.goal.clone()),
        );
        meta.insert(
            "damping".into(),
            serde_json::json!(self.memory.cognitive_effect.error_damping),
        );
        if let Some(a) = actions.first() {
            meta.insert("chosen_action".into(), serde_json::json!(a.name));
        }
        if let Some((res, source)) = residual_summary {
            meta.insert("residual_rmse".into(), serde_json::json!(res.rmse));
            meta.insert("residual_mae".into(), serde_json::json!(res.mae));
            meta.insert(
                "residual_matched_dims".into(),
                serde_json::json!(res.matched_dims),
            );
            meta.insert("residual_source".into(), serde_json::json!(source));
        }
        if gate.is_some() {
            meta.insert(
                "gate_decision".into(),
                serde_json::json!(final_decision.as_str()),
            );
            meta.insert("learner_updated".into(), serde_json::json!(learner_updated));
            if let Some(stage) = gate_stage {
                meta.insert("gate_stage".into(), serde_json::json!(stage));
            }
        }

        let traj = Trajectory {
            observations,
            predictions,
            actions,
            outcomes,
            prediction_errors: errors,
            meta,
        };

        if learner_updated {
            // Learning path owned by Learner (update + idle strategy decay).
            self.learner.update(&mut self.memory, &traj)?;
        } else if gate.is_some_and(|cfg| cfg.decay_on_hold) {
            self.learner.decay_only(&mut self.memory);
        }
        Ok(traj)
    }

    /// Computes per-prediction errors by fusing real prediction-vs-observation/outcome residuals
    /// with predictor uncertainty when comparable numeric values are present, and smoothly
    /// falling back to `p.uncertainty + action_penalty` when no numeric comparison is possible.
    fn compute_errors(
        &self,
        preds: &[Prediction],
        actions: &[Action],
        outcomes: &[serde_json::Value],
        post_observations: &[Observation],
    ) -> (Vec<f64>, Option<(PredictionResidual, &'static str)>) {
        let action_penalty = match actions.first().map(|a| a.name.as_str()) {
            Some("stabilize") => -0.05,
            Some("exploit") => -0.02,
            Some("explore") => 0.03,
            _ => 0.0,
        };

        let mut sum_mae = 0.0_f64;
        let mut sum_sq_rmse = 0.0_f64;
        let mut total_dims = 0_usize;
        let mut residual_count = 0_usize;
        let mut primary_source: Option<&'static str> = None;

        let errors = preds
            .iter()
            .enumerate()
            .map(|(idx, p)| {
                let post_res = post_observations
                    .get(idx)
                    .or_else(|| post_observations.first())
                    .and_then(|obs| compute_prediction_residual(&p.expected, &obs.content))
                    .map(|r| (r, "post_observation"));
                let outcome_res = if post_res.is_none() {
                    outcomes
                        .get(idx)
                        .or_else(|| outcomes.first())
                        .and_then(|out| compute_prediction_residual(&p.expected, out))
                        .map(|r| (r, "outcome"))
                } else {
                    None
                };

                if let Some((res, source)) = post_res.or(outcome_res) {
                    sum_mae += res.mae;
                    sum_sq_rmse += res.rmse * res.rmse;
                    total_dims += res.matched_dims;
                    residual_count += 1;
                    if primary_source.is_none() {
                        primary_source = Some(source);
                    }
                    let normalized = res.normalized();
                    (0.7 * normalized + 0.3 * p.uncertainty + action_penalty).clamp(0.05, 1.0)
                } else {
                    (p.uncertainty + action_penalty).clamp(0.05, 1.0)
                }
            })
            .collect();

        let summary = if residual_count > 0 {
            let n = residual_count as f64;
            Some((
                PredictionResidual {
                    rmse: libm::sqrt(sum_sq_rmse / n),
                    mae: sum_mae / n,
                    matched_dims: total_dims,
                },
                primary_source.unwrap_or("outcome"),
            ))
        } else {
            None
        };

        (errors, summary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::l0::decision::DecisionMaker;
    use crate::l0::executor::Executor;
    use crate::l0::observer::Observer;
    use crate::l0::predictor::Predictor;
    use crate::types::{Modality, UtcTimestamp};

    struct SequenceObserver {
        readings: Vec<serde_json::Value>,
        cursor: usize,
    }

    impl Observer for SequenceObserver {
        fn observe(&mut self) -> Result<Vec<Observation>> {
            let content = self
                .readings
                .get(self.cursor)
                .or_else(|| self.readings.last())
                .cloned()
                .unwrap_or(serde_json::json!({}));
            self.cursor = self.cursor.saturating_add(1);
            Ok(vec![Observation {
                timestamp: UtcTimestamp::from_rfc3339("2026-01-01T00:00:00Z")
                    .expect("valid timestamp"),
                modality: Modality::Structured,
                content,
                confidence: 0.95,
                source: "seq".into(),
            }])
        }
    }

    struct FixedPredictor {
        expected: serde_json::Value,
        uncertainty: f64,
    }

    impl Predictor for FixedPredictor {
        fn predict(
            &self,
            _observations: &[Observation],
            _memory_ctx: &BTreeMap<String, serde_json::Value>,
        ) -> Result<Vec<Prediction>> {
            Ok(vec![Prediction {
                expected: self.expected.clone(),
                uncertainty: self.uncertainty,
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

    struct FixedExecutor {
        outcome: serde_json::Value,
    }

    impl Executor for FixedExecutor {
        fn execute(&mut self, _actions: &[Action]) -> Result<Vec<serde_json::Value>> {
            Ok(vec![self.outcome.clone()])
        }
    }

    #[test]
    fn compute_prediction_residual_handles_scalars_arrays_and_objects() {
        let scalar = compute_prediction_residual(&serde_json::json!(1.0), &serde_json::json!(2.5))
            .expect("scalar residual");
        assert_eq!(scalar.matched_dims, 1);
        assert!((scalar.mae - 1.5).abs() < 1e-9);
        assert!((scalar.rmse - 1.5).abs() < 1e-9);

        let arr = compute_prediction_residual(
            &serde_json::json!([0.0, 0.0]),
            &serde_json::json!([3.0, 4.0]),
        )
        .expect("array residual");
        assert_eq!(arr.matched_dims, 2);
        assert!((arr.mae - 3.5).abs() < 1e-9);
        assert!((arr.rmse - libm::sqrt(12.5)).abs() < 1e-9);

        let obj = compute_prediction_residual(
            &serde_json::json!({"latency_ms": 10.0, "status": "ok"}),
            &serde_json::json!({"latency_ms": 14.0, "status": "err"}),
        )
        .expect("object residual");
        assert_eq!(obj.matched_dims, 1);
        assert!((obj.rmse - 4.0).abs() < 1e-9);

        // Non-overlapping keys fall back cleanly to None
        assert!(compute_prediction_residual(
            &serde_json::json!({"next": "stable"}),
            &serde_json::json!({"action": "exploit", "status": "ok"})
        )
        .is_none());
    }

    #[test]
    fn blindly_confident_predictor_yields_high_error_when_outcome_diverges() {
        let mut l0 = L0WorldLayer {
            observer: SequenceObserver {
                readings: vec![serde_json::json!({"latency": 1.0})],
                cursor: 0,
            },
            predictor: FixedPredictor {
                expected: serde_json::json!({"latency": 1.0}),
                uncertainty: 0.05, // blindly confident
            },
            decision: StaticDecision,
            executor: FixedExecutor {
                outcome: serde_json::json!({"latency": 11.0}), // huge divergence (rmse = 10.0)
            },
            memory: MemoryFacade::new(),
            learner: Learner::default(),
        };
        let intent = Intent {
            goal: "keep latency low".into(),
            priority: 1.0,
            bias_from_memory: BTreeMap::new(),
        };
        let traj = l0.step(&intent, &BTreeMap::new()).expect("step");
        // Previously this would have clamped at 0.05 due to blind confidence;
        // real residual (rmse=10.0 -> normalized=10/11=0.909) pushes error well above 0.6.
        assert!(traj.prediction_errors[0] > 0.60);
        assert_eq!(traj.meta["residual_source"], serde_json::json!("outcome"));
        assert!((traj.meta["residual_rmse"].as_f64().unwrap() - 10.0).abs() < 1e-9);
    }

    #[test]
    fn step_with_post_observe_uses_post_execution_observation_residual() {
        let mut l0 = L0WorldLayer {
            observer: SequenceObserver {
                readings: vec![
                    serde_json::json!({"temp": 20.0}),
                    serde_json::json!({"temp": 24.0}),
                ],
                cursor: 0,
            },
            predictor: FixedPredictor {
                expected: serde_json::json!({"temp": 20.0}),
                uncertainty: 0.1,
            },
            decision: StaticDecision,
            executor: FixedExecutor {
                outcome: serde_json::json!({"status": "executed"}),
            },
            memory: MemoryFacade::new(),
            learner: Learner::default(),
        };
        let intent = Intent {
            goal: "hold temperature".into(),
            priority: 1.0,
            bias_from_memory: BTreeMap::new(),
        };
        let traj = l0
            .step_with_post_observe(&intent, &BTreeMap::new())
            .expect("step_with_post_observe");
        assert_eq!(
            traj.meta["residual_source"],
            serde_json::json!("post_observation")
        );
        assert!((traj.meta["residual_rmse"].as_f64().unwrap() - 4.0).abs() < 1e-9);
        assert!(traj.prediction_errors[0] > 0.55);
    }

    #[test]
    fn legacy_non_numeric_outcomes_preserve_uncertainty_fallback() {
        let mut l0 = L0WorldLayer {
            observer: SequenceObserver {
                readings: vec![serde_json::json!({"status": "idle"})],
                cursor: 0,
            },
            predictor: FixedPredictor {
                expected: serde_json::json!({"next": "stable"}),
                uncertainty: 0.40,
            },
            decision: StaticDecision,
            executor: FixedExecutor {
                outcome: serde_json::json!({"action": "exploit", "ok": true}),
            },
            memory: MemoryFacade::new(),
            learner: Learner::default(),
        };
        let intent = Intent {
            goal: "stay stable".into(),
            priority: 1.0,
            bias_from_memory: BTreeMap::new(),
        };
        let traj = l0.step(&intent, &BTreeMap::new()).expect("step");
        // 0.40 + (-0.02 for exploit) = 0.38
        assert!((traj.prediction_errors[0] - 0.38).abs() < 1e-9);
        assert!(!traj.meta.contains_key("residual_source"));
    }

    struct CountingExecutor {
        calls: usize,
        outcome: serde_json::Value,
    }

    impl Executor for CountingExecutor {
        fn execute(&mut self, _actions: &[Action]) -> Result<Vec<serde_json::Value>> {
            self.calls += 1;
            Ok(vec![self.outcome.clone()])
        }
    }

    #[test]
    fn pre_execute_gate_holds_and_escalates_without_running_executor_or_learner() {
        let mut l0 = L0WorldLayer {
            observer: SequenceObserver {
                readings: vec![serde_json::json!({"latency": 1.0})],
                cursor: 0,
            },
            predictor: FixedPredictor {
                expected: serde_json::json!({"latency": 1.0}),
                uncertainty: 0.75,
            },
            decision: StaticDecision,
            executor: CountingExecutor {
                calls: 0,
                outcome: serde_json::json!({"latency": 1.0}),
            },
            memory: MemoryFacade::new(),
            learner: Learner::default(),
        };
        let intent = Intent {
            goal: "guard high uncertainty".into(),
            priority: 1.0,
            bias_from_memory: BTreeMap::new(),
        };
        let gate = L0GateConfig {
            max_apply_uncertainty: Some(0.50),
            escalate_uncertainty: Some(0.90),
            ..L0GateConfig::default()
        };

        let mut before_called = false;
        let mut after_called = false;
        let traj = l0
            .step_internal(
                &intent,
                &BTreeMap::new(),
                || {
                    before_called = true;
                    Ok(())
                },
                || {
                    after_called = true;
                    Ok(())
                },
                false,
                Some(&gate),
            )
            .expect("gated hold step");

        assert_eq!(l0.executor.calls, 0);
        assert!(!before_called);
        assert!(!after_called);
        assert!(traj.outcomes.is_empty());
        assert_eq!(traj.meta["gate_decision"], serde_json::json!("hold"));
        assert_eq!(traj.meta["gate_stage"], serde_json::json!("pre_execute"));
        assert_eq!(traj.meta["learner_updated"], serde_json::json!(false));
        assert_eq!(l0.memory.cas.total_steps, 0);

        // Escalate on non-finite uncertainty
        l0.predictor.uncertainty = f64::NAN;
        let esc = l0
            .step_with_gate(&intent, &BTreeMap::new(), &gate, false)
            .expect("escalate step");
        assert_eq!(l0.executor.calls, 0);
        assert_eq!(esc.meta["gate_decision"], serde_json::json!("escalate"));
        assert_eq!(l0.memory.cas.total_steps, 0);
    }

    #[test]
    fn post_execute_gate_skips_learner_when_real_residual_exceeds_threshold() {
        let mut l0 = L0WorldLayer {
            observer: SequenceObserver {
                readings: vec![serde_json::json!({"latency": 1.0})],
                cursor: 0,
            },
            predictor: FixedPredictor {
                expected: serde_json::json!({"latency": 1.0}),
                uncertainty: 0.10,
            },
            decision: StaticDecision,
            executor: CountingExecutor {
                calls: 0,
                outcome: serde_json::json!({"latency": 15.0}), // high real residual
            },
            memory: MemoryFacade::new(),
            learner: Learner::default(),
        };
        let intent = Intent {
            goal: "stop-loss on error spike".into(),
            priority: 1.0,
            bias_from_memory: BTreeMap::new(),
        };
        let gate = L0GateConfig {
            max_apply_uncertainty: Some(0.50),
            max_apply_error: Some(0.40),
            escalate_error: Some(0.95),
            ..L0GateConfig::default()
        };

        let traj = l0
            .step_with_gate(&intent, &BTreeMap::new(), &gate, false)
            .expect("post-execute hold");

        assert_eq!(l0.executor.calls, 1);
        assert_eq!(traj.meta["gate_decision"], serde_json::json!("hold"));
        assert_eq!(traj.meta["gate_stage"], serde_json::json!("post_execute"));
        assert_eq!(traj.meta["learner_updated"], serde_json::json!(false));
        assert_eq!(l0.memory.cas.total_steps, 0);

        // When outcome matches prediction, Apply executes AND updates learner
        l0.executor.outcome = serde_json::json!({"latency": 1.0});
        let ok_traj = l0
            .step_with_gate(&intent, &BTreeMap::new(), &gate, false)
            .expect("apply step");
        assert_eq!(l0.executor.calls, 2);
        assert_eq!(ok_traj.meta["gate_decision"], serde_json::json!("apply"));
        assert_eq!(ok_traj.meta["learner_updated"], serde_json::json!(true));
        assert_eq!(l0.memory.cas.total_steps, 1);
    }
}
