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
//! - [`reasoning`]: Multi-tier [`reasoning::ReasoningRouter`] (`Fast` / `Planner`
//!   / `Verifier`) with automatic failover and JSON schema validation + repair.
//! - [`plan_store`]: Crash-safe atomic persistence for [`planner::PlanGraph`].
//! - [`executor`]: Autonomous [`executor::PlanExecutor`] wiring policy,
//!   `EntropyWatchdog`, checkpoints, and Verifier-checked local replanning.
//! - [`repo_fix`]: Real Git repository bug-fixing handler & North Star benchmark.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

/// Graded autonomy policy (`L0`–`L4`, default `L2BoundedReversible`) and signed leases.
pub mod autonomy;
/// End-to-end bounded autonomous `PlanGraph` executor with checkpoint rollback & replanning.
pub mod executor;
/// Durable atomic persistence for `PlanGraph` execution and HITL resume.
pub mod plan_store;
/// Durable `GoalSpec`, `PlanGraph` DAG scheduling, and bounded `PlanPatch` replanning.
pub mod planner;
/// Multi-tier `ReasoningRouter` (`Fast`/`Planner`/`Verifier`) with failover and schema repair.
pub mod reasoning;
/// Real Git repository bug-fixing handler (`v6.0` North Star Benchmark).
pub mod repo_fix;

pub use autonomy::{
    ActionRiskTier, AutonomyContext, AutonomyDecision, AutonomyLease, AutonomyPolicy,
};
pub use executor::{
    NodeActionHandler, NodeExecutionResult, PlanExecutionTraceEntry, PlanExecutor, PlanRunOutcome,
    PlanRunReport,
};
pub use omega_core::contracts::{AutonomyLevel, V6ContractManifest};
pub use plan_store::{InMemoryPlanStore, PlanFileStore, PlanStore};
pub use planner::{GoalSpec, PlanGraph, PlanNode, PlanNodeStatus, PlanPatch};
pub use reasoning::{
    ReasoningBackend, ReasoningLedger, ReasoningRequest, ReasoningResponse, ReasoningRole,
    ReasoningRouter, SchemaFieldType, StructuredSchema, VerificationVerdict,
};
pub use repo_fix::{build_repo_bugfix_plan, GitRepoHandler, RepoFixAction};
