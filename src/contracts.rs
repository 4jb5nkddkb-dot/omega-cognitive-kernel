//! Frozen `v5.0` contract manifest (`no_std + alloc`, `#![forbid(unsafe_code)]`).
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

use serde::{Deserialize, Serialize};

/// Major contract series identifier for the `v5.x` line.
pub const CONTRACT_SERIES: &str = "v5";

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

/// On-disk snapshot schema version anchored by `v5.0` (matches `persist::CURRENT_SCHEMA_VERSION`).
pub const SNAPSHOT_SCHEMA_VERSION: u32 = 7;

/// Serialized weights payload version anchored by `v5.0` (matches `memory::WEIGHTS_VERSION`).
pub const WEIGHTS_PAYLOAD_VERSION: u32 = 2;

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
}
