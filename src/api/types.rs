//! Public status and run-report types exposed by [`super::Kernel`].

#[allow(unused_imports)]
use crate::prelude::*;

use alloc::collections::BTreeMap;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[non_exhaustive]
/// Snapshot of the kernel's current operational status and L0/L2 metrics.
pub struct KernelStatus {
    /// Version of the serialized kernel-state schema.
    pub schema_version: u32,
    /// Total number of kernel steps completed.
    pub total_steps: u64,
    /// Average prediction error recorded by the kernel.
    pub avg_prediction_error: f64,
    /// Current score summarizing the kernel's adaptation.
    pub adaptation_score: f64,
    /// Factor applied to reduce prediction error.
    pub error_damping: f64,
    /// Score adjustment that favors exploration over exploitation.
    pub explore_bonus: f64,
    /// Risk threshold used when choosing actions.
    pub risk_tolerance: f64,
    /// Number of active cognitive modules.
    pub active_modules: usize,
    /// Number of stored strategies.
    pub strategy_count: usize,
    /// Number of remembered cases.
    pub case_count: usize,
    /// Path to the persisted kernel state.
    pub state_path: String,
    /// Number of available checkpoints.
    pub checkpoint_count: usize,
    /// Whether L2 is currently in a fixed-point regime.
    pub in_fixed_point: bool,
    /// Number of steps spent in the current regime or arm.
    pub dwell_steps: u64,
    /// Most recent L2 alignment score.
    pub last_alignment_score: f64,
    /// Maximum risk permitted by the active policy.
    pub max_risk: f64,
    /// Whether L1 self-modification is enabled.
    pub self_modify_enabled: bool,
    /// Whether the L2 meta-controller is enabled.
    pub l2_enabled: bool,
    /// Steps remaining before another L2 policy commit is allowed.
    pub l2_commit_cooldown: u64,
    /// Most recent consequence score observed by L2.
    pub last_l2_consequence_score: f64,
    /// Whether L2 is operating in defensive mode.
    pub l2_defensive_mode: bool,
    /// Number of consecutive negative consequences observed by L2.
    pub l2_negative_consequence_streak: u32,
    /// Most recent L2 decision, if one has been recorded.
    pub last_l2_decision: Option<crate::types::L2DecisionRecord>,
    /// Current L2 gate state.
    pub l2_gate_state: crate::l2::control::L2GateState,
    /// L2 policy learning-rate parameter.
    pub l2_alpha: f64,
    /// Current weights assigned to L2 experts.
    pub l2_expert_weights: BTreeMap<String, f64>,
    /// L2 policy regularization parameter.
    pub l2_beta: f64,
    /// Current Lyapunov stability potential.
    pub l2_lyapunov_potential: f64,
    /// Whether the stability monitor vetoed an L2 change.
    pub l2_lyapunov_veto: bool,
    /// Whether the most recent L2 lookup hit the meta-cache.
    pub l2_meta_cache_hit: bool,
    /// Residual used by the L2 Dayan stability calculation.
    pub l2_dayan_residual: f64,
    /// L2 policy currently applied at the control boundary.
    pub l2_applied_policy: crate::types::L2Policy,
    /// L2 policy proposed but not yet applied.
    pub l2_pending_policy: crate::types::L2Policy,
    /// Number of entries currently held by the L2 meta-cache.
    pub l2_meta_cache_entries: usize,
    /// Reason the most recent L2 policy proposal was rejected, if any.
    pub l2_last_rejection_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[non_exhaustive]
/// Summary of the steps, accepted patches, and prediction-error change from a run.
pub struct RunReport {
    /// Number of steps completed by the run.
    pub steps: u64,
    /// Number of patches accepted during the run.
    pub patches_accepted: u64,
    /// Average prediction error during the early part of the run.
    pub early_avg_err: f64,
    /// Average prediction error at the end of the run.
    pub final_avg_err: f64,
    /// Prediction-error damping factor at the end of the run.
    pub final_damping: f64,
    /// Whether average prediction error fell during the run.
    pub error_decreased: bool,
    /// Actions selected during the latest steps of the run.
    pub last_actions: Vec<String>,
}

pub(super) fn default_allowed_actions() -> Vec<String> {
    vec![
        "noop".into(),
        "observe".into(),
        "explore".into(),
        "exploit".into(),
        "stabilize".into(),
    ]
}
