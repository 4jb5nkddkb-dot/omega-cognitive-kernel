//! Bounded Autonomous Agent Engine (`v6.0`) built on top of [`omega_core`].
//!
//! Provides the core `std` runtime building blocks for long-horizon autonomous
//! execution under deterministic safety gates:
//! - [`autonomy`]: Five-level autonomy policy (defaulting to
//!   [`omega_core::AutonomyLevel::L2BoundedReversible`]) and HMAC-signed
//!   [`autonomy::AutonomyLease`] enforcement with automatic downgrade on budget,
//!   TTL, or drift violations.
//! - [`planner`]: Durable [`planner::GoalSpec`], acyclic [`planner::PlanGraph`]
//!   scheduling, fail-closed downstream freezing on node failure, and bounded
//!   local [`planner::PlanPatch`] replanning.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

/// Graded autonomy policy (`L0`–`L4`, default `L2BoundedReversible`) and signed leases.
pub mod autonomy;
/// Durable `GoalSpec`, `PlanGraph` DAG scheduling, and bounded `PlanPatch` replanning.
pub mod planner;

pub use autonomy::{
    ActionRiskTier, AutonomyContext, AutonomyDecision, AutonomyLease, AutonomyPolicy,
};
pub use omega_core::contracts::{AutonomyLevel, V6ContractManifest};
pub use planner::{GoalSpec, PlanGraph, PlanNode, PlanNodeStatus, PlanPatch};
