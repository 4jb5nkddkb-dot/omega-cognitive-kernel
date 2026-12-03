//! Decoupled `no_std + alloc` bridge connecting L0 trajectories and error attribution
//! to [`AdaptiveStateMachine`] without coupling `AdaptiveStateMachine` into `L0WorldLayer`.
//!
//! Preserves all Adaptive Kernel Protocol v1 invariants:
//! - Defaults to [`AdaptiveMode::Shadow`] (non-mutating unless explicitly opened in `Active`).
//! - Settles any pending active proposal with observed consequence feedback before issuing
//!   a new proposal.
//! - Only proposes bounded parameter adjustments when attribution points to [`ErrorAttribution::Model`],
//!   ignoring `Sensor` and `Input` faults so bad sensors never corrupt policy parameters.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use serde::{Deserialize, Serialize};

use crate::adaptive::state::AdaptiveStateMachine;
use crate::adaptive::types::{
    AdaptiveError, AdaptiveMode, ExecutionReceipt, FeedbackOutcome, FeedbackReceipt,
    FeedbackRequest, PolicySnapshot, ProposalDecision, ProposalRequest, ProposalResponse,
};
use crate::l0::attribution::{
    AttributionSnapshot, AttributionTracker, AttributionTrackerConfig, ErrorAttribution,
    HealthRegime,
};
use crate::types::Trajectory;

/// Outcome returned by [`L0AdaptiveBridge::step_from_trajectory`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BridgeStepOutcome {
    /// Attribution and `Shan` / `NotShan` regime snapshot for this trajectory.
    pub attribution: AttributionSnapshot,
    /// Feedback receipt if a previously pending active proposal was settled on this step.
    pub settled_feedback: Option<FeedbackReceipt>,
    /// Proposal response if a model-attributed adaptation proposal was submitted.
    pub proposal: Option<ProposalResponse>,
    /// Newly confirmed policy snapshot when running in `Active` mode and a proposal applied.
    pub confirmed_policy: Option<PolicySnapshot>,
}

/// Decoupled bridge translating L0 trajectories + error attribution into bounded
/// [`AdaptiveStateMachine`] proposals and feedback settlements.
#[derive(Debug, Clone)]
pub struct L0AdaptiveBridge {
    tracker: AttributionTracker,
    mode: AdaptiveMode,
    tighten_factor: f64,
    next_seq: u64,
    pending_active: Option<(String, String, f64)>, // (proposal_id, execution_id, prev_error)
}

impl L0AdaptiveBridge {
    /// Creates a bridge in safe [`AdaptiveMode::Shadow`] mode with default attribution thresholds.
    pub fn shadow(config: AttributionTrackerConfig) -> Self {
        Self::new(AdaptiveMode::Shadow, config, 0.85)
    }

    /// Creates a bridge in explicit [`AdaptiveMode::Active`] mode.
    pub fn active(config: AttributionTrackerConfig, tighten_factor: f64) -> Self {
        Self::new(AdaptiveMode::Active, config, tighten_factor)
    }

    /// Creates a bridge in the requested `mode` with bounded `tighten_factor` in `(0.1, 1.0)`.
    pub fn new(mode: AdaptiveMode, config: AttributionTrackerConfig, tighten_factor: f64) -> Self {
        let safe_factor = if tighten_factor.is_finite() {
            tighten_factor.clamp(0.1, 0.99)
        } else {
            0.85
        };
        Self {
            tracker: AttributionTracker::new(config),
            mode,
            tighten_factor: safe_factor,
            next_seq: 1,
            pending_active: None,
        }
    }

    /// Returns a read-only reference to the underlying [`AttributionTracker`].
    pub fn tracker(&self) -> &AttributionTracker {
        &self.tracker
    }

    /// Processes one L0 [`Trajectory`], settles any pending active proposal, and submits a
    /// bounded proposal to `machine` only when `Model` attribution in `NotShan` warrants it.
    pub fn step_from_trajectory(
        &mut self,
        machine: &mut AdaptiveStateMachine,
        traj: &Trajectory,
    ) -> Result<BridgeStepOutcome, AdaptiveError> {
        let attribution = self.tracker.observe_trajectory(traj);

        // 1. Settle any previously applied active proposal before issuing a new one.
        let mut settled_feedback = None;
        if let Some((pid, exec_id, prev_error)) = self.pending_active.take() {
            let error_delta = attribution.max_error - prev_error;
            let reward = (1.0 - attribution.max_error).clamp(-1.0, 1.0);
            let risk_delta = if attribution.regime == HealthRegime::NotShan {
                0.1
            } else {
                0.0
            };
            let seq = self.next_seq;
            self.next_seq = self.next_seq.saturating_add(1);
            let receipt = machine.feedback(FeedbackRequest {
                feedback_id: format!("bridge-fb-{seq}"),
                proposal_id: pid,
                execution_id: exec_id,
                outcome: FeedbackOutcome::Completed {
                    reward,
                    error_delta,
                    risk_delta,
                },
            })?;
            settled_feedback = Some(receipt);
        }

        // 2. Only adapt parameters when attribution is Model AND regime is NotShan.
        // Sensor or Input faults must NOT mutate model parameters.
        if self.mode == AdaptiveMode::Keep
            || attribution.attribution != ErrorAttribution::Model
            || attribution.regime != HealthRegime::NotShan
        {
            return Ok(BridgeStepOutcome {
                attribution,
                settled_feedback,
                proposal: None,
                confirmed_policy: None,
            });
        }

        // 3. Construct bounded candidate parameters by tightening confirmed params safely.
        let current = &machine.confirmed_policy().params;
        let bounds = machine.parameter_bounds();
        let mut candidate = BTreeMap::new();
        for (name, &val) in current {
            let proposed = val * self.tighten_factor;
            let clamped = match bounds.get(name) {
                Some(bound) => bound.clamp(Some(val), proposed)?,
                None => proposed,
            };
            candidate.insert(name.clone(), clamped);
        }

        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let resp = machine.propose(ProposalRequest {
            request_id: format!("bridge-req-{seq}"),
            proposal_id: format!("bridge-prop-{seq}"),
            request_digest: format!("bridge-digest-{seq}"),
            requested_mode: self.mode,
            candidate_params: Some(candidate),
        })?;

        let mut confirmed_policy = None;
        if self.mode == AdaptiveMode::Active && resp.decision == ProposalDecision::ActiveProposal {
            if let (Some(pid), Some(snapshot)) =
                (resp.proposal_id.as_ref(), resp.candidate_snapshot.as_ref())
            {
                let exec_id = format!("bridge-exec-{seq}");
                let confirmed = machine.acknowledge_applied(ExecutionReceipt {
                    proposal_id: pid.clone(),
                    execution_id: exec_id.clone(),
                    applied_params: snapshot.params.clone(),
                })?;
                self.pending_active = Some((pid.clone(), exec_id, attribution.max_error));
                confirmed_policy = Some(confirmed);
            }
        }

        Ok(BridgeStepOutcome {
            attribution,
            settled_feedback,
            proposal: Some(resp),
            confirmed_policy,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adaptive::types::{AdaptiveConfig, ParameterBound};
    use crate::l0::decision::DecisionMaker;
    use crate::l0::executor::Executor;
    use crate::l0::gate::L0GateConfig;
    use crate::l0::observer::Observer;
    use crate::l0::predictor::Predictor;
    use crate::l0::L0WorldLayer;
    use crate::l1::learner::Learner;
    use crate::memory::MemoryFacade;
    use crate::types::{Action, Intent, Modality, Observation, Prediction, UtcTimestamp};

    struct FixedObs {
        confidence: f64,
    }
    impl Observer for FixedObs {
        fn observe(&mut self) -> crate::error::Result<alloc::vec::Vec<Observation>> {
            Ok(alloc::vec![Observation {
                timestamp: UtcTimestamp::from_rfc3339("2026-01-01T00:00:00Z").expect("ts"),
                modality: Modality::Structured,
                content: serde_json::json!({"latency": 1.0}),
                confidence: self.confidence,
                source: "obs".into(),
            }])
        }
    }

    struct FixedPred;
    impl Predictor for FixedPred {
        fn predict(
            &self,
            _observations: &[Observation],
            _memory_ctx: &BTreeMap<String, serde_json::Value>,
        ) -> crate::error::Result<alloc::vec::Vec<Prediction>> {
            Ok(alloc::vec![Prediction {
                expected: serde_json::json!({"latency": 1.0}),
                uncertainty: 0.10,
                horizon_secs: 1.0,
            }])
        }
    }

    struct FixedDec;
    impl DecisionMaker for FixedDec {
        fn decide(
            &mut self,
            _intent: &Intent,
            _predictions: &[Prediction],
            _constraints: &BTreeMap<String, f64>,
            _memory_ctx: &BTreeMap<String, serde_json::Value>,
        ) -> crate::error::Result<alloc::vec::Vec<Action>> {
            Ok(alloc::vec![Action {
                name: "exploit".into(),
                params: BTreeMap::new(),
                constraints_checked: true,
            }])
        }
    }

    struct FixedExec {
        latency: f64,
    }
    impl Executor for FixedExec {
        fn execute(
            &mut self,
            _actions: &[Action],
        ) -> crate::error::Result<alloc::vec::Vec<serde_json::Value>> {
            Ok(alloc::vec![serde_json::json!({"latency": self.latency})])
        }
    }

    #[test]
    fn bridge_ignores_sensor_faults_and_adapts_bounded_params_on_model_drift() {
        let baseline = PolicySnapshot::new(0, BTreeMap::from([("max_concurrency".into(), 10.0)]))
            .expect("baseline");
        let mut machine = AdaptiveStateMachine::new(
            AdaptiveConfig {
                mode: AdaptiveMode::Active,
                ..AdaptiveConfig::default()
            },
            baseline,
        )
        .expect("active machine");
        machine
            .set_parameter_bounds(BTreeMap::from([(
                "max_concurrency".into(),
                ParameterBound::new(2.0, 16.0, Some(2.0)).expect("bound"),
            )]))
            .expect("set bounds");

        let mut bridge = L0AdaptiveBridge::active(AttributionTrackerConfig::default(), 0.70);
        let mut l0 = L0WorldLayer {
            observer: FixedObs { confidence: 0.20 }, // degraded sensor
            predictor: FixedPred,
            decision: FixedDec,
            executor: FixedExec { latency: 15.0 },
            memory: MemoryFacade::new(),
            learner: Learner::default(),
        };
        let intent = Intent {
            goal: "keep latency low".into(),
            priority: 1.0,
            bias_from_memory: BTreeMap::new(),
        };
        let gate = L0GateConfig {
            max_apply_error: Some(0.50),
            ..L0GateConfig::default()
        };

        // Two sensor-fault steps enter NotShan, but must NOT mutate model parameters
        for _ in 0..2 {
            let traj = l0
                .step_with_gate(&intent, &BTreeMap::new(), &gate, false)
                .expect("step");
            let out = bridge
                .step_from_trajectory(&mut machine, &traj)
                .expect("bridge");
            assert_eq!(out.attribution.attribution, ErrorAttribution::Sensor);
            assert!(out.proposal.is_none());
            assert_eq!(machine.confirmed_policy().params["max_concurrency"], 10.0);
        }

        // Now sensor is trustworthy (0.95) while real residual is high -> Model attribution adapts!
        l0.observer.confidence = 0.95;
        let traj_drift = l0
            .step_with_gate(&intent, &BTreeMap::new(), &gate, false)
            .expect("drift step");
        let out_adapt = bridge
            .step_from_trajectory(&mut machine, &traj_drift)
            .expect("adapt");
        assert_eq!(out_adapt.attribution.attribution, ErrorAttribution::Model);
        assert!(out_adapt.confirmed_policy.is_some());
        // 10.0 * 0.70 = 7.0, clamped by max_step_delta = 2.0 -> 8.0
        assert_eq!(machine.confirmed_policy().params["max_concurrency"], 8.0);

        // Next healthy step settles the pending active proposal cleanly
        l0.executor.latency = 1.0;
        let traj_ok = l0
            .step_with_gate(&intent, &BTreeMap::new(), &gate, false)
            .expect("ok step");
        let out_settle = bridge
            .step_from_trajectory(&mut machine, &traj_ok)
            .expect("settle");
        assert!(out_settle.settled_feedback.is_some());
        assert!(out_settle.proposal.is_none());
    }

    #[test]
    fn bridge_shadow_mode_never_mutates_confirmed_policy() {
        let baseline = PolicySnapshot::new(0, BTreeMap::from([("max_concurrency".into(), 10.0)]))
            .expect("baseline");
        let mut machine = AdaptiveStateMachine::new(
            AdaptiveConfig {
                mode: AdaptiveMode::Shadow,
                ..AdaptiveConfig::default()
            },
            baseline,
        )
        .expect("shadow machine");
        let mut bridge = L0AdaptiveBridge::shadow(AttributionTrackerConfig {
            enter_not_shan_streak: 1,
            ..AttributionTrackerConfig::default()
        });
        let mut l0 = L0WorldLayer {
            observer: FixedObs { confidence: 0.95 },
            predictor: FixedPred,
            decision: FixedDec,
            executor: FixedExec { latency: 12.0 },
            memory: MemoryFacade::new(),
            learner: Learner::default(),
        };
        let intent = Intent {
            goal: "shadow observe".into(),
            priority: 1.0,
            bias_from_memory: BTreeMap::new(),
        };
        let traj = l0.step(&intent, &BTreeMap::new()).expect("step");
        let out = bridge
            .step_from_trajectory(&mut machine, &traj)
            .expect("shadow bridge");
        assert_eq!(
            out.proposal.as_ref().map(|p| p.decision),
            Some(ProposalDecision::ShadowProposal)
        );
        assert!(out.confirmed_policy.is_none());
        assert_eq!(machine.confirmed_policy().params["max_concurrency"], 10.0);
    }
}
