//! Core execution outcome, handler trait, trace, and run-report types for [`super::PlanExecutor`].

use crate::autonomy::ActionRiskTier;
use crate::planner::{PlanGraph, PlanNode};
use crate::reasoning::ReasoningLedger;
use omega_core::{AutonomyLevel, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Outcome of executing one [`PlanNode`] via a [`NodeActionHandler`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeExecutionResult {
    /// Whether the underlying action ran without a hard execution error.
    pub succeeded: bool,
    /// Whether the node's `expected_postcondition` passed external verification.
    pub postcondition_passed: bool,
    /// Concise structured output or command summary.
    pub summary: String,
    /// Optional diagnostic error message when `succeeded == false` or `!postcondition_passed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Execution cost in micro-USD attributed to this node.
    #[serde(default)]
    pub cost_micros: u64,
}

impl NodeExecutionResult {
    /// Helper for a succeeded node whose postcondition passed.
    pub fn verified(summary: impl Into<String>) -> Self {
        Self {
            succeeded: true,
            postcondition_passed: true,
            summary: summary.into(),
            error: None,
            cost_micros: 0,
        }
    }

    /// Helper for a failed execution or failed postcondition check.
    pub fn failed(summary: impl Into<String>, error: impl Into<String>) -> Self {
        Self {
            succeeded: false,
            postcondition_passed: false,
            summary: summary.into(),
            error: Some(error.into()),
            cost_micros: 0,
        }
    }
}

/// Domain adapter executing individual [`PlanNode`] steps and managing rollback checkpoints.
pub trait NodeActionHandler: Send + Sync {
    /// Returns the effective [`ActionRiskTier`] for `node`, failing closed if the node's
    /// declared `risk_tier` understates the underlying action's actual risk.
    fn effective_risk_tier(&self, node: &PlanNode) -> Result<ActionRiskTier> {
        Ok(node.risk_tier)
    }

    /// Scope string evaluated by [`crate::autonomy::AutonomyPolicy`] for `node` (e.g., `"repo/src/lib.rs"`).
    fn scope_for_node(&self, node: &PlanNode) -> String;

    /// Captures a rollback checkpoint prior to executing a [`ActionRiskTier::ReversibleWrite`] node.
    fn capture_checkpoint(&self, node: &PlanNode) -> Result<Uuid>;

    /// Executes `node` and validates its postcondition against external state.
    fn execute_node(&self, node: &PlanNode) -> Result<NodeExecutionResult>;

    /// Rolls back workspace/external state to a previously captured checkpoint.
    fn rollback_checkpoint(&self, checkpoint_id: Uuid) -> Result<()>;

    /// Returns `true` when execution occurs inside a hard-isolated zero-credential sandbox.
    fn in_hard_sandbox(&self) -> bool {
        false
    }
}

/// Structured audit record emitted for every step, rollback, replan, or HITL pause.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanExecutionTraceEntry {
    /// Node identifier associated with this event.
    pub node_id: String,
    /// Event kind (`verified`, `failed`, `rolled_back`, `replanned`, `world_drift`, `sensor_degraded`, `paused_hitl`, `halted`).
    pub event: String,
    /// Human-readable diagnostic detail.
    pub detail: String,
}

/// Thread-safe live progress callback invoked as [`super::PlanExecutor`] and runner stages emit events.
pub type ProgressCallback = std::sync::Arc<dyn Fn(&PlanExecutionTraceEntry) + Send + Sync>;

/// Terminal or paused outcome of [`super::PlanExecutor::run`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum PlanRunOutcome {
    /// All non-replanned nodes in the [`PlanGraph`] reached [`crate::planner::PlanNodeStatus::Verified`].
    Completed,
    /// Execution paused fail-closed waiting for a single-use HITL approval token.
    PausedForHitl {
        /// Node awaiting human approval.
        node_id: String,
        /// Policy reason explaining why HITL is required.
        reason: String,
    },
    /// Execution halted by policy (`KillSwitch`, `L0Observe`, or sandbox boundary violation).
    Halted {
        /// Node that triggered the halt.
        node_id: String,
        /// Policy denial reason.
        reason: String,
    },
    /// Execution stopped because a node failed and could not be replanned within bounds.
    Failed {
        /// Failing node identifier.
        node_id: String,
        /// Failure diagnostic.
        reason: String,
    },
}

/// Complete report returned by [`super::PlanExecutor::run`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanRunReport {
    /// Terminal or paused run outcome.
    pub outcome: PlanRunOutcome,
    /// Final persisted [`PlanGraph`] state.
    pub graph: PlanGraph,
    /// Number of node executions attempted in this run.
    pub steps_executed: u64,
    /// Number of rollback checkpoints restored during self-correction.
    pub rollbacks_performed: u32,
    /// Number of bounded local [`crate::planner::PlanPatch`] replans applied.
    pub replans_applied: u32,
    /// Effective [`AutonomyLevel`] at the end of the run.
    pub final_autonomy_level: AutonomyLevel,
    /// Reasoning router cost & failover telemetry.
    pub reasoning_ledger: ReasoningLedger,
    /// Latest [`crate::world::WorldState`] revision observed during this run (`0` if no perception attached).
    #[serde(default)]
    pub world_state_revision: u64,
    /// Latest SHA-256 fingerprint of [`crate::world::WorldState`].
    #[serde(default)]
    pub world_state_fingerprint: String,
    /// Number of world-state drift / tampering / sensor-degradation events detected.
    #[serde(default)]
    pub world_drift_events: u32,
    /// Ordered trace of execution events.
    pub trace: Vec<PlanExecutionTraceEntry>,
}
