//! Frozen `v5.0` and `v6.0` contract manifests (`no_std + alloc`, `#![forbid(unsafe_code)]`).
//!
//! Defines the four long-term compatibility surfaces frozen for the `v5.x` major
//! release line (see `docs/CONTRACTS_v5.0.md` and `docs/ROADMAP_v5.0.md`):
//!
//! 1. **Policy v5** (`POLICY_CONTRACT_VERSION`) — declarative allowlists, four-tier
//!    risk matrix, budget ceilings, sandbox quotas, and HITL approval thresholds.
//! 2. **MCP + Sandbox Gateway v5** (`MCP_SANDBOX_GATEWAY_VERSION`) — single
//!    model-neutral MCP entrypoint with hard-isolated container execution and zero
//!    host-credential leakage.
//! 3. **Akashic Ledger & Alaya Macro v5** (`AKASHIC_LEDGER_VERSION`,
//!    `ALAYA_MACRO_CONTRACT_VERSION`) — append-only hash-chained audit schema and
//!    durable, revocable skill-macro persistence.
//! 4. **Minimal Core Surface v5** (`CORE_SURFACE_VERSION`) — `#![forbid(unsafe_code)]`,
//!    `no_std + alloc`, `wasm32`, and Python SDK stability guarantees.
//!
//! Additionally defines the `v6.0` Bounded Autonomous Agent contract surface
//! (`V6ContractManifest` and [`AutonomyLevel`], defaulting to
//! [`AutonomyLevel::L2BoundedReversible`]; see `docs/CONTRACTS_v6.0.md` and
//! `docs/ROADMAP_v6.0.md`).

use core::fmt;
use serde::{Deserialize, Serialize};

/// Major contract series identifier for the `v5.x` line.
pub const CONTRACT_SERIES: &str = "v5";

/// Major contract series identifier for the `v6.x` Bounded Autonomous Agent line.
pub const V6_CONTRACT_SERIES: &str = "v6";

/// Frozen Policy v5 contract version.
pub const POLICY_CONTRACT_VERSION: u32 = 5;

/// Frozen MCP + Sandbox Gateway v5 contract version.
pub const MCP_SANDBOX_GATEWAY_VERSION: u32 = 5;

/// Frozen Akashic audit ledger contract version.
pub const AKASHIC_LEDGER_VERSION: u32 = 5;

/// Frozen Alaya durable macro contract version.
pub const ALAYA_MACRO_CONTRACT_VERSION: u32 = 5;

/// Frozen minimal core API surface contract version.
pub const CORE_SURFACE_VERSION: u32 = 5;

/// Frozen `v6.0` Autonomy Ladder & Lease contract version.
pub const AUTONOMY_CONTRACT_VERSION: u32 = 6;

/// Frozen `v6.0` PlanGraph & dynamic replanning contract version.
pub const PLAN_GRAPH_CONTRACT_VERSION: u32 = 1;

/// Frozen `v6.0` multi-tier ReasoningRouter contract version.
pub const REASONING_ROUTER_CONTRACT_VERSION: u32 = 1;

/// Frozen `v6.0` WorldState & StateDelta contract version.
pub const WORLD_STATE_CONTRACT_VERSION: u32 = 1;

/// Frozen `v6.0` Alaya ParameterizedSkill & NegativeConstraint schema version.
pub const SKILL_SCHEMA_VERSION: u32 = 1;

/// Frozen `v6.0` active ToolOrchestrator contract version.
pub const TOOL_ORCHESTRATOR_CONTRACT_VERSION: u32 = 1;

/// Frozen `v6.0` Cargo Workspace layout contract version.
pub const WORKSPACE_LAYOUT_VERSION: u32 = 1;

/// On-disk snapshot schema version anchored by `v5.0` (matches `persist::CURRENT_SCHEMA_VERSION`).
pub const SNAPSHOT_SCHEMA_VERSION: u32 = 7;

/// Serialized weights payload version anchored by `v5.0` (matches `memory::WEIGHTS_VERSION`).
pub const WEIGHTS_PAYLOAD_VERSION: u32 = 2;

/// Five-level bounded autonomy ladder for `v6.0` agent execution (`no_std + alloc`).
///
/// Defaults to [`AutonomyLevel::L2BoundedReversible`]: read-only actions,
/// click-safe interactions, and checkpoint-backed reversible writes run
/// autonomously with bounded local self-correction, while destructive or
/// irreversible actions always remain fail-closed behind HITL approval and
/// `KillSwitch`.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum AutonomyLevel {
    /// Observe state, update world model, and plan without executing writes (`Keep`).
    L0Observe,
    /// Propose actions and dry-run plans; require explicit approval for mutations (`Shadow`).
    L1Suggest,
    /// Execute reads, click-safe actions, and checkpointed reversible writes autonomously
    /// with bounded local self-correction; destructive actions remain fail-closed behind HITL.
    #[default]
    L2BoundedReversible,
    /// Run multi-step plans autonomously within a signed, time- and budget-bounded
    /// `AutonomyLease`; destructive actions remain fail-closed behind HITL.
    L3ScopedAutonomous,
    /// Unattended trial-and-error and skill synthesis strictly inside a hard-isolated,
    /// zero-credential container sandbox; never permitted directly on the host.
    L4SandboxUnattended,
}

impl AutonomyLevel {
    /// Canonical `snake_case` wire identifier for this autonomy level.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::L0Observe => "l0_observe",
            Self::L1Suggest => "l1_suggest",
            Self::L2BoundedReversible => "l2_bounded_reversible",
            Self::L3ScopedAutonomous => "l3_scoped_autonomous",
            Self::L4SandboxUnattended => "l4_sandbox_unattended",
        }
    }

    /// Returns `true` when checkpoint-backed reversible writes may run without
    /// prompting for per-step human approval.
    pub const fn allows_reversible_writes(&self) -> bool {
        matches!(
            self,
            Self::L2BoundedReversible | Self::L3ScopedAutonomous | Self::L4SandboxUnattended
        )
    }

    /// Returns `true` when execution at this level requires a valid signed `AutonomyLease`.
    pub const fn requires_lease(&self) -> bool {
        matches!(self, Self::L3ScopedAutonomous | Self::L4SandboxUnattended)
    }

    /// Returns `true` when execution at this level is strictly confined to a hard-isolated
    /// zero-credential sandbox container.
    pub const fn requires_hard_sandbox(&self) -> bool {
        matches!(self, Self::L4SandboxUnattended)
    }

    /// Contract invariant: no autonomy level may bypass single-use HITL approval
    /// or `KillSwitch` for destructive / irreversible host or external mutations.
    pub const fn allows_destructive_without_hitl(&self) -> bool {
        false
    }
}

impl fmt::Display for AutonomyLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Machine-readable snapshot of the four frozen `v5.0` compatibility contracts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct V5ContractManifest {
    /// Contract series identifier (`"v5"`).
    pub series: alloc::string::String,
    /// Declarative policy contract version.
    pub policy_version: u32,
    /// Unified MCP + hard-isolated sandbox gateway contract version.
    pub mcp_sandbox_gateway_version: u32,
    /// Append-only Akashic audit ledger contract version.
    pub akashic_ledger_version: u32,
    /// Durable Alaya macro store contract version.
    pub alaya_macro_version: u32,
    /// Minimal embeddable core API surface version.
    pub core_surface_version: u32,
    /// Anchored kernel snapshot schema version.
    pub snapshot_schema_version: u32,
    /// Anchored strategy-weights binary payload version.
    pub weights_payload_version: u32,
}

impl Default for V5ContractManifest {
    fn default() -> Self {
        Self::current()
    }
}

impl V5ContractManifest {
    /// Returns the active frozen `v5.0` contract manifest.
    pub fn current() -> Self {
        Self {
            series: alloc::string::String::from(CONTRACT_SERIES),
            policy_version: POLICY_CONTRACT_VERSION,
            mcp_sandbox_gateway_version: MCP_SANDBOX_GATEWAY_VERSION,
            akashic_ledger_version: AKASHIC_LEDGER_VERSION,
            alaya_macro_version: ALAYA_MACRO_CONTRACT_VERSION,
            core_surface_version: CORE_SURFACE_VERSION,
            snapshot_schema_version: SNAPSHOT_SCHEMA_VERSION,
            weights_payload_version: WEIGHTS_PAYLOAD_VERSION,
        }
    }

    /// Fail-closed compatibility check against a peer or persisted contract manifest.
    ///
    /// Returns `true` only when the major series and all four frozen contract
    /// versions match, and the peer's on-disk schema versions do not exceed this
    /// build's supported versions.
    pub fn is_compatible_with(&self, peer: &Self) -> bool {
        self.series == peer.series
            && self.policy_version == peer.policy_version
            && self.mcp_sandbox_gateway_version == peer.mcp_sandbox_gateway_version
            && self.akashic_ledger_version == peer.akashic_ledger_version
            && self.alaya_macro_version == peer.alaya_macro_version
            && self.core_surface_version == peer.core_surface_version
            && peer.snapshot_schema_version <= self.snapshot_schema_version
            && peer.weights_payload_version <= self.weights_payload_version
    }
}

/// Machine-readable snapshot of the `v6.0` Bounded Autonomous Agent contracts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct V6ContractManifest {
    /// Contract series identifier (`"v6"`).
    pub series: alloc::string::String,
    /// Inherited declarative policy contract version.
    pub policy_version: u32,
    /// Inherited MCP + hard-isolated sandbox gateway contract version.
    pub mcp_sandbox_gateway_version: u32,
    /// Inherited append-only Akashic audit ledger contract version.
    pub akashic_ledger_version: u32,
    /// Inherited embeddable `no_std` core surface version.
    pub core_surface_version: u32,
    /// Graded autonomy ladder and `AutonomyLease` contract version.
    pub autonomy_contract_version: u32,
    /// Default autonomy posture (`AutonomyLevel::L2BoundedReversible`).
    pub default_autonomy_level: AutonomyLevel,
    /// Durable `PlanGraph` & `PlanPatch` replanning contract version.
    pub plan_graph_contract_version: u32,
    /// Multi-tier `ReasoningRouter` contract version.
    pub reasoning_router_version: u32,
    /// Incremental `WorldState` & `StateDelta` contract version.
    pub world_state_contract_version: u32,
    /// Parameterized Alaya v6 skill & `NegativeConstraint` schema version.
    pub skill_schema_version: u32,
    /// Active `ToolOrchestrator` & sandbox skill synthesis contract version.
    pub tool_orchestrator_version: u32,
    /// Cargo Workspace crate-boundary layout contract version.
    pub workspace_layout_version: u32,
    /// Supported kernel snapshot schema version (anchored to the compiled store).
    pub snapshot_schema_version: u32,
    /// Supported strategy-weights binary payload version.
    pub weights_payload_version: u32,
}

impl Default for V6ContractManifest {
    fn default() -> Self {
        Self::current()
    }
}

impl V6ContractManifest {
    /// Returns the active `v6.0` contract manifest.
    pub fn current() -> Self {
        Self {
            series: alloc::string::String::from(V6_CONTRACT_SERIES),
            policy_version: POLICY_CONTRACT_VERSION,
            mcp_sandbox_gateway_version: MCP_SANDBOX_GATEWAY_VERSION,
            akashic_ledger_version: AKASHIC_LEDGER_VERSION,
            core_surface_version: CORE_SURFACE_VERSION,
            autonomy_contract_version: AUTONOMY_CONTRACT_VERSION,
            default_autonomy_level: AutonomyLevel::default(),
            plan_graph_contract_version: PLAN_GRAPH_CONTRACT_VERSION,
            reasoning_router_version: REASONING_ROUTER_CONTRACT_VERSION,
            world_state_contract_version: WORLD_STATE_CONTRACT_VERSION,
            skill_schema_version: SKILL_SCHEMA_VERSION,
            tool_orchestrator_version: TOOL_ORCHESTRATOR_CONTRACT_VERSION,
            workspace_layout_version: WORKSPACE_LAYOUT_VERSION,
            snapshot_schema_version: SNAPSHOT_SCHEMA_VERSION,
            weights_payload_version: WEIGHTS_PAYLOAD_VERSION,
        }
    }

    /// Fail-closed compatibility check against a peer or persisted `v6.0` manifest.
    ///
    /// Returns `true` only when the major series and all contract versions match,
    /// and the peer's on-disk schema versions do not exceed this build's supported
    /// versions. Operator-chosen `default_autonomy_level` posture does not break
    /// wire compatibility.
    pub fn is_compatible_with(&self, peer: &Self) -> bool {
        self.series == peer.series
            && self.policy_version == peer.policy_version
            && self.mcp_sandbox_gateway_version == peer.mcp_sandbox_gateway_version
            && self.akashic_ledger_version == peer.akashic_ledger_version
            && self.core_surface_version == peer.core_surface_version
            && self.autonomy_contract_version == peer.autonomy_contract_version
            && self.plan_graph_contract_version == peer.plan_graph_contract_version
            && self.reasoning_router_version == peer.reasoning_router_version
            && self.world_state_contract_version == peer.world_state_contract_version
            && self.skill_schema_version == peer.skill_schema_version
            && self.tool_orchestrator_version == peer.tool_orchestrator_version
            && self.workspace_layout_version == peer.workspace_layout_version
            && peer.snapshot_schema_version <= self.snapshot_schema_version
            && peer.weights_payload_version <= self.weights_payload_version
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_manifest_roundtrips_json_and_matches_self() {
        let manifest = V5ContractManifest::current();
        assert_eq!(manifest.series, "v5");
        assert!(manifest.is_compatible_with(&manifest));

        let json = serde_json::to_string(&manifest).expect("serialize manifest");
        let parsed: V5ContractManifest = serde_json::from_str(&json).expect("deserialize manifest");
        assert_eq!(parsed, manifest);
    }

    #[test]
    fn compatibility_fails_closed_on_series_or_future_schema() {
        let current = V5ContractManifest::current();

        let mut wrong_series = current.clone();
        wrong_series.series = alloc::string::String::from("v6");
        assert!(!current.is_compatible_with(&wrong_series));

        let mut future_snapshot = current.clone();
        future_snapshot.snapshot_schema_version = SNAPSHOT_SCHEMA_VERSION + 1;
        assert!(!current.is_compatible_with(&future_snapshot));

        let mut older_snapshot = current.clone();
        older_snapshot.snapshot_schema_version = SNAPSHOT_SCHEMA_VERSION - 1;
        assert!(current.is_compatible_with(&older_snapshot));
    }

    #[test]
    fn autonomy_level_defaults_to_l2_and_enforces_invariants() {
        assert_eq!(AutonomyLevel::default(), AutonomyLevel::L2BoundedReversible);
        assert_eq!(
            AutonomyLevel::L2BoundedReversible.as_str(),
            "l2_bounded_reversible"
        );
        assert!(AutonomyLevel::L0Observe < AutonomyLevel::L1Suggest);
        assert!(AutonomyLevel::L1Suggest < AutonomyLevel::L2BoundedReversible);
        assert!(AutonomyLevel::L2BoundedReversible < AutonomyLevel::L3ScopedAutonomous);
        assert!(AutonomyLevel::L3ScopedAutonomous < AutonomyLevel::L4SandboxUnattended);

        assert!(!AutonomyLevel::L0Observe.allows_reversible_writes());
        assert!(!AutonomyLevel::L1Suggest.allows_reversible_writes());
        assert!(AutonomyLevel::L2BoundedReversible.allows_reversible_writes());
        assert!(AutonomyLevel::L3ScopedAutonomous.allows_reversible_writes());
        assert!(AutonomyLevel::L4SandboxUnattended.allows_reversible_writes());

        assert!(!AutonomyLevel::L2BoundedReversible.requires_lease());
        assert!(AutonomyLevel::L3ScopedAutonomous.requires_lease());
        assert!(AutonomyLevel::L4SandboxUnattended.requires_lease());

        assert!(!AutonomyLevel::L3ScopedAutonomous.requires_hard_sandbox());
        assert!(AutonomyLevel::L4SandboxUnattended.requires_hard_sandbox());

        for level in [
            AutonomyLevel::L0Observe,
            AutonomyLevel::L1Suggest,
            AutonomyLevel::L2BoundedReversible,
            AutonomyLevel::L3ScopedAutonomous,
            AutonomyLevel::L4SandboxUnattended,
        ] {
            assert!(!level.allows_destructive_without_hitl());
            let json = serde_json::to_string(&level).expect("serialize autonomy level");
            let parsed: AutonomyLevel =
                serde_json::from_str(&json).expect("deserialize autonomy level");
            assert_eq!(parsed, level);
        }
    }

    #[test]
    fn v6_manifest_roundtrips_and_fails_closed_on_version_mismatch() {
        let current = V6ContractManifest::current();
        assert_eq!(current.series, "v6");
        assert_eq!(
            current.default_autonomy_level,
            AutonomyLevel::L2BoundedReversible
        );
        assert!(current.is_compatible_with(&current));

        let json = serde_json::to_string(&current).expect("serialize v6 manifest");
        let parsed: V6ContractManifest =
            serde_json::from_str(&json).expect("deserialize v6 manifest");
        assert_eq!(parsed, current);

        let mut stricter_posture = current.clone();
        stricter_posture.default_autonomy_level = AutonomyLevel::L1Suggest;
        assert!(current.is_compatible_with(&stricter_posture));

        let mut wrong_series = current.clone();
        wrong_series.series = alloc::string::String::from("v5");
        assert!(!current.is_compatible_with(&wrong_series));

        let mut future_plan_graph = current.clone();
        future_plan_graph.plan_graph_contract_version += 1;
        assert!(!current.is_compatible_with(&future_plan_graph));

        let mut future_snapshot = current.clone();
        future_snapshot.snapshot_schema_version = SNAPSHOT_SCHEMA_VERSION + 1;
        assert!(!current.is_compatible_with(&future_snapshot));

        let mut older_snapshot = current.clone();
        older_snapshot.snapshot_schema_version = SNAPSHOT_SCHEMA_VERSION - 1;
        assert!(current.is_compatible_with(&older_snapshot));
    }
}
