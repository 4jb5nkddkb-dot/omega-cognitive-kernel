//! Canonical risk-tier taxonomy shared by the root runtime, the Dual-Brain
//! computer-use router, and the `omega-agent` autonomy policy.
//!
//! This module is the single authoritative definition (evaluation P2:
//! "same-class risk judgments have only one authoritative implementation").
//! The three domain enums keep their historical names and wire formats via
//! type aliases and conversion traits, but the tier *semantics* — ordering,
//! labels, and cross-domain mapping — live here exactly once.

use serde::{Deserialize, Serialize};

/// Canonical four-level risk ordering used across all Omega subsystems.
///
/// The ordering is load-bearing: higher is riskier, and every subsystem maps
/// its domain-specific tiers onto this scale before comparing or escalating.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum RiskTier {
    /// Pure observation; no state mutation (file read, DOM snapshot, query).
    #[default]
    Read,
    /// Non-mutating interaction or a trivially reversible navigation/focus step.
    ClickSafe,
    /// Mutating action that can be rolled back (checkpoint-backed write,
    /// reversible form input, reversible tool call).
    ReversibleWrite,
    /// Irreversible or high-blast-radius action; always fail-closed and
    /// requires an explicit single-use approval.
    Destructive,
}

impl RiskTier {
    /// Canonical `snake_case` wire identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::ClickSafe => "click_safe",
            Self::ReversibleWrite => "reversible_write",
            Self::Destructive => "destructive",
        }
    }

    /// Returns `true` when the action is expected to mutate state.
    #[must_use]
    pub const fn is_mutating(self) -> bool {
        !matches!(self, Self::Read)
    }

    /// Returns `true` only for the irreversible, approval-gated tier.
    #[must_use]
    pub const fn is_destructive(self) -> bool {
        matches!(self, Self::Destructive)
    }
}

impl core::fmt::Display for RiskTier {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Parses a canonical tier label (`read`, `click_safe`, `reversible_write`,
/// `destructive`, case-insensitive, surrounding whitespace ignored).
///
/// # Errors
/// Returns `Err(label)` with the offending input when it is not a known tier.
pub fn parse_risk_tier(label: &str) -> Result<RiskTier, alloc::string::String> {
    match label.trim().to_ascii_lowercase().as_str() {
        "read" => Ok(RiskTier::Read),
        "click_safe" | "clicksafe" => Ok(RiskTier::ClickSafe),
        "reversible_write" | "reversiblewrite" => Ok(RiskTier::ReversibleWrite),
        // Historical desktop label: form/text entry is a reversible mutation.
        // Accepted on read for backwards compatibility with persisted macros;
        // new data is written as `reversible_write`.
        "input" => Ok(RiskTier::ReversibleWrite),
        "destructive" => Ok(RiskTier::Destructive),
        other => Err(alloc::format!(
            "unknown risk tier '{other}'; expected one of: read, click_safe, reversible_write, destructive"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordering_is_read_click_reversible_destructive() {
        assert!(RiskTier::Read < RiskTier::ClickSafe);
        assert!(RiskTier::ClickSafe < RiskTier::ReversibleWrite);
        assert!(RiskTier::ReversibleWrite < RiskTier::Destructive);
        assert_eq!(RiskTier::default(), RiskTier::Read);
    }

    #[test]
    fn labels_round_trip_through_parse() {
        for tier in [
            RiskTier::Read,
            RiskTier::ClickSafe,
            RiskTier::ReversibleWrite,
            RiskTier::Destructive,
        ] {
            assert_eq!(parse_risk_tier(tier.as_str()).expect("known label"), tier);
            assert_eq!(tier.to_string(), tier.as_str());
        }
        assert_eq!(
            parse_risk_tier(" Destructive ").expect("trimmed label"),
            RiskTier::Destructive
        );
        assert!(parse_risk_tier("bogus").is_err());
    }

    #[test]
    fn mutation_and_destructive_predicates() {
        assert!(!RiskTier::Read.is_mutating());
        assert!(RiskTier::ClickSafe.is_mutating());
        assert!(RiskTier::Destructive.is_mutating());
        assert!(RiskTier::Destructive.is_destructive());
        assert!(!RiskTier::ReversibleWrite.is_destructive());
    }
}
