//! Portable `no_std + alloc` safety, action-boundary, and cryptographic primitives.

#[allow(unused_imports)]
use crate::prelude::*;

/// Pure-Rust SHA-256, HMAC-SHA256, PBKDF2-HMAC-SHA256, and constant-time helpers.
pub mod crypto;
/// Canonical cross-subsystem risk-tier taxonomy (single authoritative definition).
pub mod risk;
/// Action-boundary tokens and single-use HITL authorization bookkeeping.
pub mod token_book;

pub use risk::{parse_risk_tier, RiskTier};
pub use token_book::{ActionBoundary, AuthorizationToken, TokenBook};

/// Default numeric safety constraints for kernel execution.
pub fn default_constraints() -> alloc::collections::BTreeMap<String, f64> {
    let mut c = alloc::collections::BTreeMap::new();
    c.insert("max_risk".into(), 0.65);
    c.insert("max_actions_per_step".into(), 3.0);
    c
}
