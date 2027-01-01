//! Portable `no_std + alloc` deterministic core for Omega Cognitive Kernel.
//!
//! Houses the zero-OS-dependency primitives shared across embedded (`thumbv7em`),
//! `wasm32`, the root `omega-cognitive-kernel` facade, and `omega-agent`:
//! - Frozen `v5.0` and `v6.0` compatibility contracts and [`contracts::AutonomyLevel`]
//! - Public [`error::OmegaError`] and [`error::Result`]
//! - Shannon-entropy loop watchdog ([`introspect::EntropyWatchdog`])
//! - Pure-Rust cryptographic primitives and single-use HITL [`safety::TokenBook`]

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

#[doc(hidden)]
pub mod prelude {
    pub use alloc::{
        boxed::Box,
        format,
        string::{String, ToString},
        vec,
        vec::Vec,
    };
}

/// Frozen `v5.0` and `v6.0` compatibility contract manifests (`no_std + alloc`).
pub mod contracts;
/// Kernel error types and result alias (`no_std + alloc`).
pub mod error;
/// Shannon-entropy dead-loop and attractor watchdog.
pub mod introspect;
/// Portable authorization, action-boundary, and cryptographic primitives.
pub mod safety;

pub use contracts::{
    AutonomyLevel, V5ContractManifest, V6ContractManifest, AKASHIC_LEDGER_VERSION,
    ALAYA_MACRO_CONTRACT_VERSION, AUTONOMY_CONTRACT_VERSION, CONTRACT_SERIES, CORE_SURFACE_VERSION,
    MCP_SANDBOX_GATEWAY_VERSION, PLAN_GRAPH_CONTRACT_VERSION, POLICY_CONTRACT_VERSION,
    REASONING_ROUTER_CONTRACT_VERSION, SKILL_SCHEMA_VERSION, SNAPSHOT_SCHEMA_VERSION,
    TOOL_ORCHESTRATOR_CONTRACT_VERSION, V6_CONTRACT_SERIES, WEIGHTS_PAYLOAD_VERSION,
    WORKSPACE_LAYOUT_VERSION, WORLD_STATE_CONTRACT_VERSION,
};
pub use error::{OmegaError, Result};
pub use introspect::{EntropyReport, EntropyWatchdog};
pub use safety::{parse_risk_tier, ActionBoundary, AuthorizationToken, RiskTier, TokenBook};
