//! Alaya macro distillation store (`AnchoredMacro`, `AlayaMacroSnapshot`, `AlayaMacroStore`).

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use super::types::{ActionRiskTier, ComputerAction, ScreenAnchor};
use crate::l0::{HealthRegime, WitnessReceipt};

/// Distilled, structured action macro ("Alaya seed") derived from a verified `ShanAgain` witness.
///
/// Stores only declarative [`ComputerAction`] steps (never arbitrary code) and strictly forbids
/// [`ActionRiskTier::Destructive`] steps so destructive operations can never be auto-replayed.
/// Current schema version for [`AlayaMacroSnapshot`].
pub const ALAYA_MACRO_SNAPSHOT_SCHEMA_VERSION: u32 = 1;

/// Distilled, structured action macro ("Alaya seed") derived from a verified `ShanAgain` witness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchoredMacro {
    /// Stable identifier for this distilled macro.
    pub macro_id: String,
    /// Domain of the [`ScreenAnchor`] where this macro triggers.
    pub domain: String,
    /// Exact [`ScreenAnchor::state_hash`] that activates this macro.
    pub trigger_state_hash: String,
    /// Goal string associated with this macro.
    pub goal: String,
    /// Ordered sequence of verified non-destructive [`ComputerAction`] steps.
    pub steps: Vec<ComputerAction>,
    /// Akashic [`WitnessReceipt::cycle_id`] that produced this seed.
    pub witness_cycle_id: u32,
    /// Number of times this macro has been replayed.
    pub hit_count: u64,
    /// Whether this seed has been revoked due to UI drift or verification failure.
    pub revoked: bool,
    /// Unix epoch timestamp (seconds) when this macro was distilled (`0` if unspecified).
    #[serde(default)]
    pub created_at_epoch_secs: u64,
    /// Unix epoch timestamp (seconds) of the most recent replay hit (`0` if never replayed).
    #[serde(default)]
    pub last_hit_epoch_secs: u64,
    /// Optional time-to-live in seconds from `created_at_epoch_secs`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_secs: Option<u64>,
}

impl AnchoredMacro {
    /// Returns `true` when this macro has a configured `ttl_secs` that has elapsed at `now_epoch_secs`.
    pub fn is_expired(&self, now_epoch_secs: u64) -> bool {
        self.ttl_secs
            .is_some_and(|ttl| now_epoch_secs >= self.created_at_epoch_secs.saturating_add(ttl))
    }
}

/// JSON-serializable persistence envelope for [`AlayaMacroStore`] (`no_std + alloc`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlayaMacroSnapshot {
    /// Schema version (must equal [`ALAYA_MACRO_SNAPSHOT_SCHEMA_VERSION`]).
    pub schema_version: u32,
    /// Persisted macro seeds.
    pub macros: Vec<AnchoredMacro>,
}

/// Evolvable store of distilled [`AnchoredMacro`] seeds (Alaya layer: mutable and revocable).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlayaMacroStore {
    macros: BTreeMap<(String, String, String), AnchoredMacro>,
}

impl AlayaMacroStore {
    /// Creates an empty [`AlayaMacroStore`].
    pub fn new() -> Self {
        Self {
            macros: BTreeMap::new(),
        }
    }

    /// Distills a verified `NotShan -> ShanAgain` recovery sequence into an [`AnchoredMacro`].
    ///
    /// Fails closed if `receipt.phase != HealthRegime::ShanAgain`, `verified_steps` is empty,
    /// or any step has [`ActionRiskTier::Destructive`].
    pub fn distill_from_witness(
        &mut self,
        receipt: &WitnessReceipt,
        domain: &str,
        trigger_state_hash: &str,
        goal: &str,
        verified_steps: Vec<ComputerAction>,
    ) -> Result<AnchoredMacro, &'static str> {
        self.distill_from_witness_with_ttl(
            receipt,
            domain,
            trigger_state_hash,
            goal,
            verified_steps,
            0,
            None,
        )
    }

    /// Distills a verified `NotShan -> ShanAgain` recovery sequence with explicit timestamp and TTL.
    ///
    /// Fails closed if `receipt.phase != HealthRegime::ShanAgain`, `receipt.cycle_id == 0`,
    /// `verified_steps` is empty, or any step has [`ActionRiskTier::Destructive`].
    #[allow(clippy::too_many_arguments)]
    pub fn distill_from_witness_with_ttl(
        &mut self,
        receipt: &WitnessReceipt,
        domain: &str,
        trigger_state_hash: &str,
        goal: &str,
        verified_steps: Vec<ComputerAction>,
        now_epoch_secs: u64,
        ttl_secs: Option<u64>,
    ) -> Result<AnchoredMacro, &'static str> {
        if receipt.phase != HealthRegime::ShanAgain {
            return Err("cannot distill macro from non-ShanAgain witness receipt");
        }
        if receipt.cycle_id == 0 {
            return Err("cannot distill macro without a positive witness cycle_id");
        }
        if verified_steps.is_empty() {
            return Err("cannot distill empty action sequence");
        }
        if verified_steps
            .iter()
            .any(|a| a.risk_tier == ActionRiskTier::Destructive)
        {
            return Err("destructive actions are forbidden in distilled macros");
        }

        let key = (
            domain.to_string(),
            trigger_state_hash.to_string(),
            goal.to_string(),
        );
        let macro_rec = AnchoredMacro {
            macro_id: format!("alaya-c{}-{}", receipt.cycle_id, trigger_state_hash),
            domain: domain.to_string(),
            trigger_state_hash: trigger_state_hash.to_string(),
            goal: goal.to_string(),
            steps: verified_steps,
            witness_cycle_id: receipt.cycle_id,
            hit_count: 0,
            revoked: false,
            created_at_epoch_secs: now_epoch_secs,
            last_hit_epoch_secs: 0,
            ttl_secs,
        };
        self.macros.insert(key, macro_rec.clone());
        Ok(macro_rec)
    }

    /// Looks up a live (non-revoked) [`AnchoredMacro`] matching `anchor` and `goal`.
    pub fn lookup(&self, anchor: &ScreenAnchor, goal: &str) -> Option<&AnchoredMacro> {
        let key = (
            anchor.domain.clone(),
            anchor.state_hash.clone(),
            goal.to_string(),
        );
        self.macros.get(&key).filter(|m| !m.revoked)
    }

    /// Looks up a live (non-revoked, non-expired at `now_epoch_secs`) [`AnchoredMacro`].
    pub fn lookup_at(
        &self,
        anchor: &ScreenAnchor,
        goal: &str,
        now_epoch_secs: u64,
    ) -> Option<&AnchoredMacro> {
        self.lookup(anchor, goal)
            .filter(|m| !m.is_expired(now_epoch_secs))
    }

    /// Increments the replay hit counter for the macro matching `(domain, trigger_state_hash, goal)`.
    pub fn record_hit(&mut self, domain: &str, trigger_state_hash: &str, goal: &str) {
        self.record_hit_at(domain, trigger_state_hash, goal, 0);
    }

    /// Increments the replay hit counter and updates `last_hit_epoch_secs`.
    pub fn record_hit_at(
        &mut self,
        domain: &str,
        trigger_state_hash: &str,
        goal: &str,
        now_epoch_secs: u64,
    ) {
        let key = (
            domain.to_string(),
            trigger_state_hash.to_string(),
            goal.to_string(),
        );
        if let Some(m) = self.macros.get_mut(&key) {
            m.hit_count = m.hit_count.saturating_add(1);
            if now_epoch_secs > 0 {
                m.last_hit_epoch_secs = now_epoch_secs;
            }
        }
    }

    /// Revokes a stale macro after UI drift or post-action verification failure.
    pub fn revoke(&mut self, domain: &str, trigger_state_hash: &str, goal: &str) -> bool {
        let key = (
            domain.to_string(),
            trigger_state_hash.to_string(),
            goal.to_string(),
        );
        if let Some(m) = self.macros.get_mut(&key) {
            m.revoked = true;
            true
        } else {
            false
        }
    }

    /// Removes all revoked or expired macros at `now_epoch_secs`, returning the number pruned.
    pub fn prune_expired(&mut self, now_epoch_secs: u64) -> usize {
        let before = self.macros.len();
        self.macros
            .retain(|_, m| !m.revoked && !m.is_expired(now_epoch_secs));
        before.saturating_sub(self.macros.len())
    }

    /// Returns the number of active (non-revoked) macros currently stored.
    pub fn active_len(&self) -> usize {
        self.macros.values().filter(|m| !m.revoked).count()
    }

    /// Exports a JSON-serializable [`AlayaMacroSnapshot`] of all stored macros.
    pub fn export_snapshot(&self) -> AlayaMacroSnapshot {
        AlayaMacroSnapshot {
            schema_version: ALAYA_MACRO_SNAPSHOT_SCHEMA_VERSION,
            macros: self.macros.values().cloned().collect(),
        }
    }

    /// Reconstructs an [`AlayaMacroStore`] from a persisted [`AlayaMacroSnapshot`].
    ///
    /// Fails closed on unsupported schema versions, empty step sequences, missing witness
    /// cycles (`witness_cycle_id == 0`), or any macro containing [`ActionRiskTier::Destructive`].
    pub fn from_snapshot(snapshot: AlayaMacroSnapshot) -> Result<Self, &'static str> {
        if snapshot.schema_version != ALAYA_MACRO_SNAPSHOT_SCHEMA_VERSION {
            return Err("unsupported alaya macro snapshot schema_version");
        }
        let mut store = Self::new();
        for m in snapshot.macros {
            if m.witness_cycle_id == 0 {
                return Err("persisted macro missing positive witness_cycle_id");
            }
            if m.steps.is_empty() {
                return Err("persisted macro has empty action sequence");
            }
            if m.steps
                .iter()
                .any(|a| a.risk_tier == ActionRiskTier::Destructive)
            {
                return Err("persisted macro contains forbidden destructive action");
            }
            let key = (
                m.domain.clone(),
                m.trigger_state_hash.clone(),
                m.goal.clone(),
            );
            store.macros.insert(key, m);
        }
        Ok(store)
    }
}
