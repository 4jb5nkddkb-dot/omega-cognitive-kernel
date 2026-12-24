//! Explicit incremental [`WorldState`], machine-checkable [`StatePredicate`],
//! structured [`StateDelta`] differencing, and [`DriftCause`] attribution (`v6.0` Phase 2).
//!
//! Unifies repository, test-runner, filesystem, process, browser DOM, and vision
//! observations into a single fingerprinted state graph whose diffs drive
//! deterministic replanning instead of blind retry loops.

use omega_core::safety::crypto::{hex_encode, sha256};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;

/// Default minimum observation confidence below which sensor readings are flagged degraded.
pub const DEFAULT_MIN_SENSOR_CONFIDENCE: f64 = 0.50;

/// Modality / provenance channel of an observed [`WorldFact`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Modality {
    /// Git repository metadata (branch, HEAD commit, working tree status).
    Repository,
    /// Test or compiler verification output.
    TestRunner,
    /// Watched local file hashes and metadata.
    Filesystem,
    /// Browser DOM / accessibility tree snapshot.
    BrowserDom,
    /// Multimodal VLM screenshot / UI anchor summary.
    VisionSummary,
    /// Local process or container runtime state.
    Process,
    /// External API or service probe state.
    ExternalApi,
}

/// Single observed fact anchored with provenance, confidence, and SHA-256 fingerprint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldFact {
    /// Canonical dotted key (e.g., `"repo.head_commit"`, `"file.sha256:calc.py"`).
    pub key: String,
    /// Structured JSON value observed for this key.
    pub value: Value,
    /// Modality channel that produced this observation.
    pub modality: Modality,
    /// Observation confidence in `[0.0, 1.0]` (non-finite values fail closed to `0.0`).
    pub confidence: f64,
    /// SHA-256 hex anchor fingerprint of the underlying artifact, file, or DOM snapshot.
    pub anchor_hash: String,
    /// Unix epoch seconds when this fact was observed.
    pub observed_at_epoch_secs: u64,
}

impl WorldFact {
    /// Constructs a [`WorldFact`] with clamped finite confidence and deterministic
    /// SHA-256 anchor hash (computed from `value` when `anchor_hash` is empty).
    pub fn new(
        key: impl Into<String>,
        value: Value,
        modality: Modality,
        confidence: f64,
        anchor_hash: impl Into<String>,
        observed_at_epoch_secs: u64,
    ) -> Self {
        let clamped_confidence = if confidence.is_finite() {
            confidence.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let mut anchor = anchor_hash.into();
        if anchor.is_empty() {
            let serialized = serde_json::to_vec(&value).unwrap_or_default();
            anchor = hex_encode(&sha256(&serialized));
        }
        Self {
            key: key.into(),
            value,
            modality,
            confidence: clamped_confidence,
            anchor_hash: anchor,
            observed_at_epoch_secs,
        }
    }
}

/// Batch of [`WorldFact`]s produced by a single perception pass.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldObservation {
    /// Stable adapter/source name (e.g., `"repo-perception"`, `"browser-dom"`).
    pub source: String,
    /// Observed facts emitted by this pass.
    pub facts: Vec<WorldFact>,
    /// Unix epoch seconds when the pass completed.
    pub observed_at_epoch_secs: u64,
}

impl WorldObservation {
    /// Minimum finite confidence across all facts (`1.0` if empty).
    pub fn min_confidence(&self) -> f64 {
        self.facts
            .iter()
            .map(|f| {
                if f.confidence.is_finite() {
                    f.confidence.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            })
            .fold(1.0_f64, f64::min)
    }
}

/// Record of a single fact value/anchor change between two [`WorldState`] revisions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FactChange {
    /// Previous JSON value.
    pub before: Value,
    /// New JSON value.
    pub after: Value,
    /// Previous anchor hash.
    pub anchor_before: String,
    /// New anchor hash.
    pub anchor_after: String,
}

/// Incremental structured difference between two [`WorldState`] snapshots.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StateDelta {
    /// Revision before applying observation(s).
    pub from_revision: u64,
    /// Revision after applying observation(s).
    pub to_revision: u64,
    /// Newly added fact keys and values.
    pub added: BTreeMap<String, Value>,
    /// Existing fact keys whose value or anchor hash changed.
    pub changed: BTreeMap<String, FactChange>,
    /// Fact keys removed between revisions.
    pub removed: Vec<String>,
    /// Fact keys observed below `min_sensor_confidence`.
    pub low_confidence_keys: Vec<String>,
    /// SHA-256 fingerprint of [`WorldState`] before the update.
    pub fingerprint_before: String,
    /// SHA-256 fingerprint of [`WorldState`] after the update.
    pub fingerprint_after: String,
}

impl StateDelta {
    /// Returns `true` if any fact was added, changed, or removed.
    pub fn has_mutations(&self) -> bool {
        !self.added.is_empty() || !self.changed.is_empty() || !self.removed.is_empty()
    }

    /// Returns keys that were added, changed, or removed outside `allowed_keys`.
    pub fn unexpected_mutations(&self, allowed_keys: &[String]) -> Vec<String> {
        let mut unexpected = Vec::new();
        for key in self.added.keys() {
            if !key_matches_allowlist(key, allowed_keys) {
                unexpected.push(key.clone());
            }
        }
        for key in self.changed.keys() {
            if !key_matches_allowlist(key, allowed_keys) {
                unexpected.push(key.clone());
            }
        }
        for key in &self.removed {
            if !key_matches_allowlist(key, allowed_keys) {
                unexpected.push(key.clone());
            }
        }
        unexpected.sort();
        unexpected.dedup();
        unexpected
    }
}

fn key_matches_allowlist(key: &str, allowed: &[String]) -> bool {
    allowed.iter().any(|pattern| {
        if let Some(prefix) = pattern.strip_suffix('*') {
            key.starts_with(prefix)
        } else {
            key == pattern
        }
    })
}

/// Explicit incremental world state maintained across an agent's multi-step plan.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WorldState {
    /// Monotonic revision incremented on every applied observation.
    pub revision: u64,
    /// Ordered map of canonical fact keys to latest [`WorldFact`].
    pub facts: BTreeMap<String, WorldFact>,
}

impl WorldState {
    /// Creates an empty initial [`WorldState`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Removes a fact key from [`WorldState`] and returns the corresponding [`StateDelta`].
    pub fn remove_fact(&mut self, key: &str) -> StateDelta {
        let from_revision = self.revision;
        let fingerprint_before = self.fingerprint();
        let mut removed = Vec::new();
        if self.facts.remove(key).is_some() {
            removed.push(key.to_string());
        }
        self.revision = self.revision.saturating_add(1);
        let fingerprint_after = self.fingerprint();
        StateDelta {
            from_revision,
            to_revision: self.revision,
            added: BTreeMap::new(),
            changed: BTreeMap::new(),
            removed,
            low_confidence_keys: Vec::new(),
            fingerprint_before,
            fingerprint_after,
        }
    }

    /// Computes a deterministic SHA-256 hex fingerprint over all `(key, value, anchor_hash)` facts.
    pub fn fingerprint(&self) -> String {
        let mut buf = Vec::new();
        for (key, fact) in &self.facts {
            let val_bytes = serde_json::to_vec(&fact.value).unwrap_or_default();
            buf.extend_from_slice(&(key.len() as u64).to_be_bytes());
            buf.extend_from_slice(key.as_bytes());
            buf.extend_from_slice(&(val_bytes.len() as u64).to_be_bytes());
            buf.extend_from_slice(&val_bytes);
            buf.extend_from_slice(&(fact.anchor_hash.len() as u64).to_be_bytes());
            buf.extend_from_slice(fact.anchor_hash.as_bytes());
        }
        hex_encode(&sha256(&buf))
    }

    /// Applies one [`WorldObservation`] incrementally and returns the exact [`StateDelta`].
    pub fn apply_observation(
        &mut self,
        observation: WorldObservation,
        min_sensor_confidence: f64,
    ) -> StateDelta {
        let from_revision = self.revision;
        let fingerprint_before = self.fingerprint();
        let mut added = BTreeMap::new();
        let mut changed = BTreeMap::new();
        let mut removed = Vec::new();
        let mut low_confidence_keys = Vec::new();

        for mut fact in observation.facts {
            if !fact.confidence.is_finite() {
                fact.confidence = 0.0;
            } else {
                fact.confidence = fact.confidence.clamp(0.0, 1.0);
            }
            if fact.confidence < min_sensor_confidence {
                low_confidence_keys.push(fact.key.clone());
            }

            if fact.value.is_null() && fact.confidence >= min_sensor_confidence {
                if self.facts.remove(&fact.key).is_some() {
                    removed.push(fact.key);
                }
                continue;
            }

            match self.facts.get(&fact.key) {
                None => {
                    added.insert(fact.key.clone(), fact.value.clone());
                }
                Some(prev) => {
                    if prev.value != fact.value || prev.anchor_hash != fact.anchor_hash {
                        changed.insert(
                            fact.key.clone(),
                            FactChange {
                                before: prev.value.clone(),
                                after: fact.value.clone(),
                                anchor_before: prev.anchor_hash.clone(),
                                anchor_after: fact.anchor_hash.clone(),
                            },
                        );
                    }
                }
            }
            self.facts.insert(fact.key.clone(), fact);
        }

        self.revision = self.revision.saturating_add(1);
        removed.sort();
        removed.dedup();
        low_confidence_keys.sort();
        low_confidence_keys.dedup();
        let fingerprint_after = self.fingerprint();

        StateDelta {
            from_revision,
            to_revision: self.revision,
            added,
            changed,
            removed,
            low_confidence_keys,
            fingerprint_before,
            fingerprint_after,
        }
    }

    /// Computes a full [`StateDelta`] comparing `self` (before) against `after`.
    pub fn diff(&self, after: &Self, min_sensor_confidence: f64) -> StateDelta {
        let mut added = BTreeMap::new();
        let mut changed = BTreeMap::new();
        let mut removed = Vec::new();
        let mut low_confidence_keys = Vec::new();

        for (key, fact) in &after.facts {
            if !fact.confidence.is_finite() || fact.confidence < min_sensor_confidence {
                low_confidence_keys.push(key.clone());
            }
            match self.facts.get(key) {
                None => {
                    added.insert(key.clone(), fact.value.clone());
                }
                Some(prev) => {
                    if prev.value != fact.value || prev.anchor_hash != fact.anchor_hash {
                        changed.insert(
                            key.clone(),
                            FactChange {
                                before: prev.value.clone(),
                                after: fact.value.clone(),
                                anchor_before: prev.anchor_hash.clone(),
                                anchor_after: fact.anchor_hash.clone(),
                            },
                        );
                    }
                }
            }
        }
        for key in self.facts.keys() {
            if !after.facts.contains_key(key) {
                removed.push(key.clone());
            }
        }
        removed.sort();
        low_confidence_keys.sort();
        low_confidence_keys.dedup();

        StateDelta {
            from_revision: self.revision,
            to_revision: after.revision,
            added,
            changed,
            removed,
            low_confidence_keys,
            fingerprint_before: self.fingerprint(),
            fingerprint_after: after.fingerprint(),
        }
    }
}

/// Declarative machine-checkable assertion evaluated against [`WorldState`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum StatePredicate {
    /// Fact `key` must exist and equal `expected`.
    KeyEquals {
        /// Canonical fact key.
        key: String,
        /// Expected JSON value.
        expected: Value,
    },
    /// Fact `key` must exist and NOT equal `unexpected`.
    KeyNotEquals {
        /// Canonical fact key.
        key: String,
        /// Forbidden JSON value.
        unexpected: Value,
    },
    /// Fact `key` must exist in [`WorldState`].
    KeyExists {
        /// Canonical fact key.
        key: String,
    },
    /// Fact `key` must be absent from [`WorldState`].
    KeyAbsent {
        /// Canonical fact key.
        key: String,
    },
    /// Fact `key` must still carry `expected_anchor_hash` (detects silent external tampering).
    AnchorUnchanged {
        /// Canonical fact key.
        key: String,
        /// Expected SHA-256 anchor fingerprint.
        expected_anchor_hash: String,
    },
    /// All child predicates must pass.
    All {
        /// Sub-predicates evaluated with logical AND.
        predicates: Vec<StatePredicate>,
    },
    /// At least one child predicate must pass.
    Any {
        /// Sub-predicates evaluated with logical OR.
        predicates: Vec<StatePredicate>,
    },
}

/// Evaluation result of a [`StatePredicate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PredicateVerdict {
    /// `true` iff the predicate holds against the observed [`WorldState`].
    pub passed: bool,
    /// Human-readable explanation of the match or mismatch.
    pub detail: String,
}

impl StatePredicate {
    /// Evaluates this predicate deterministically against `state`.
    pub fn evaluate(&self, state: &WorldState) -> PredicateVerdict {
        match self {
            Self::KeyEquals { key, expected } => match state.facts.get(key) {
                Some(fact) if &fact.value == expected => PredicateVerdict {
                    passed: true,
                    detail: format!("'{key}' equals expected value"),
                },
                Some(fact) => PredicateVerdict {
                    passed: false,
                    detail: format!("'{key}' expected {expected}, observed {}", fact.value),
                },
                None => PredicateVerdict {
                    passed: false,
                    detail: format!("'{key}' missing from WorldState"),
                },
            },
            Self::KeyNotEquals { key, unexpected } => match state.facts.get(key) {
                Some(fact) if &fact.value != unexpected => PredicateVerdict {
                    passed: true,
                    detail: format!("'{key}' differs from forbidden value"),
                },
                Some(_) => PredicateVerdict {
                    passed: false,
                    detail: format!("'{key}' unexpectedly equaled {unexpected}"),
                },
                None => PredicateVerdict {
                    passed: false,
                    detail: format!("'{key}' missing from WorldState"),
                },
            },
            Self::KeyExists { key } => {
                if state.facts.contains_key(key) {
                    PredicateVerdict {
                        passed: true,
                        detail: format!("'{key}' exists"),
                    }
                } else {
                    PredicateVerdict {
                        passed: false,
                        detail: format!("'{key}' missing from WorldState"),
                    }
                }
            }
            Self::KeyAbsent { key } => {
                if !state.facts.contains_key(key) {
                    PredicateVerdict {
                        passed: true,
                        detail: format!("'{key}' absent"),
                    }
                } else {
                    PredicateVerdict {
                        passed: false,
                        detail: format!("'{key}' unexpectedly present in WorldState"),
                    }
                }
            }
            Self::AnchorUnchanged {
                key,
                expected_anchor_hash,
            } => match state.facts.get(key) {
                Some(fact) if fact.anchor_hash == *expected_anchor_hash => PredicateVerdict {
                    passed: true,
                    detail: format!("anchor for '{key}' unchanged"),
                },
                Some(fact) => PredicateVerdict {
                    passed: false,
                    detail: format!(
                        "anchor drift on '{key}': expected {}, observed {}",
                        expected_anchor_hash, fact.anchor_hash
                    ),
                },
                None => PredicateVerdict {
                    passed: false,
                    detail: format!("'{key}' missing from WorldState"),
                },
            },
            Self::All { predicates } => {
                for p in predicates {
                    let v = p.evaluate(state);
                    if !v.passed {
                        return v;
                    }
                }
                PredicateVerdict {
                    passed: true,
                    detail: format!("all {} predicates passed", predicates.len()),
                }
            }
            Self::Any { predicates } => {
                let mut failures = Vec::new();
                for p in predicates {
                    let v = p.evaluate(state);
                    if v.passed {
                        return v;
                    }
                    failures.push(v.detail);
                }
                PredicateVerdict {
                    passed: false,
                    detail: format!(
                        "none of {} predicates passed: {}",
                        predicates.len(),
                        failures.join("; ")
                    ),
                }
            }
        }
    }
}

/// Root-cause classification of world-state divergence, aligned with L0 `ErrorAttribution`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriftCause {
    /// Confident observations, no unexpected external tampering, predicates satisfied.
    Healthy,
    /// One or more observations fell below `min_sensor_confidence` (do not misblame model).
    SensorDegraded,
    /// External environment changed watched keys outside the step's allowed mutation set.
    EnvironmentTampered,
    /// Observations are confident and un-tampered, but the step's expected postcondition failed.
    ModelMismatch,
}

impl DriftCause {
    /// Canonical `snake_case` identifier.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::SensorDegraded => "sensor_degraded",
            Self::EnvironmentTampered => "environment_tampered",
            Self::ModelMismatch => "model_mismatch",
        }
    }
}

impl fmt::Display for DriftCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured world-drift diagnosis fed into `PlanExecutor` and `ReasoningRouter` replanning.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldDriftReport {
    /// Attributed cause of world-state divergence.
    pub cause: DriftCause,
    /// Human-readable summary injected into trace & replanner context.
    pub summary: String,
    /// Keys unexpectedly mutated outside the step's allowed mutation set.
    pub tampered_keys: Vec<String>,
    /// Failed predicate detail, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_predicate: Option<String>,
    /// Normalized scalar residual `[0.0, 1.0]` compatible with L0/L2 error telemetry.
    pub prediction_error: f64,
    /// Underlying structured delta between revisions.
    pub delta: StateDelta,
}

/// Classifies a [`StateDelta`] and optional [`PredicateVerdict`] into a [`WorldDriftReport`].
pub fn classify_world_drift(
    delta: StateDelta,
    allowed_mutated_keys: &[String],
    predicate_verdict: Option<PredicateVerdict>,
) -> WorldDriftReport {
    if !delta.low_confidence_keys.is_empty() {
        let keys = delta.low_confidence_keys.join(", ");
        return WorldDriftReport {
            cause: DriftCause::SensorDegraded,
            summary: format!("low-confidence perception on keys: {keys}"),
            tampered_keys: Vec::new(),
            failed_predicate: predicate_verdict.and_then(|v| (!v.passed).then_some(v.detail)),
            prediction_error: 0.5,
            delta,
        };
    }

    let tampered_keys = delta.unexpected_mutations(allowed_mutated_keys);
    if !tampered_keys.is_empty() {
        let summary = format!(
            "external environment tampering detected on keys: {}",
            tampered_keys.join(", ")
        );
        return WorldDriftReport {
            cause: DriftCause::EnvironmentTampered,
            summary,
            tampered_keys,
            failed_predicate: predicate_verdict.and_then(|v| (!v.passed).then_some(v.detail)),
            prediction_error: 1.0,
            delta,
        };
    }

    if let Some(verdict) = predicate_verdict {
        if !verdict.passed {
            let detail = verdict.detail;
            return WorldDriftReport {
                cause: DriftCause::ModelMismatch,
                summary: format!("expected world predicate failed: {detail}"),
                tampered_keys: Vec::new(),
                failed_predicate: Some(detail),
                prediction_error: 0.85,
                delta,
            };
        }
    }

    WorldDriftReport {
        cause: DriftCause::Healthy,
        summary: "world state matches expectations".into(),
        tampered_keys: Vec::new(),
        failed_predicate: None,
        prediction_error: 0.0,
        delta,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn world_state_tracks_incremental_delta_tampering_and_sensor_degradation() {
        let mut ws = WorldState::new();
        let initial_obs = WorldObservation {
            source: "repo".into(),
            observed_at_epoch_secs: 100,
            facts: vec![
                WorldFact::new(
                    "file.sha256:calc.py",
                    json!("aaa"),
                    Modality::Filesystem,
                    1.0,
                    "aaa",
                    100,
                ),
                WorldFact::new(
                    "tests.passing",
                    json!(false),
                    Modality::TestRunner,
                    1.0,
                    "",
                    100,
                ),
            ],
        };
        let d1 = ws.apply_observation(initial_obs, DEFAULT_MIN_SENSOR_CONFIDENCE);
        assert_eq!(d1.from_revision, 0);
        assert_eq!(d1.to_revision, 1);
        assert_eq!(d1.added.len(), 2);

        // External tampering on calc.py while allowed_mutated_keys is empty -> EnvironmentTampered!
        let tampered_obs = WorldObservation {
            source: "repo".into(),
            observed_at_epoch_secs: 105,
            facts: vec![WorldFact::new(
                "file.sha256:calc.py",
                json!("bbb"),
                Modality::Filesystem,
                1.0,
                "bbb",
                105,
            )],
        };
        let d2 = ws.apply_observation(tampered_obs, DEFAULT_MIN_SENSOR_CONFIDENCE);
        let report = classify_world_drift(d2, &[], None);
        assert_eq!(report.cause, DriftCause::EnvironmentTampered);
        assert_eq!(report.tampered_keys, vec!["file.sha256:calc.py"]);

        // Low-confidence vision observation -> SensorDegraded (not ModelMismatch).
        let blurry_vlm = WorldObservation {
            source: "vision".into(),
            observed_at_epoch_secs: 110,
            facts: vec![WorldFact::new(
                "vision.ui_anchor",
                json!("unknown"),
                Modality::VisionSummary,
                0.15,
                "",
                110,
            )],
        };
        let d3 = ws.apply_observation(blurry_vlm, DEFAULT_MIN_SENSOR_CONFIDENCE);
        let sensor_report = classify_world_drift(d3, &["vision.*".into()], None);
        assert_eq!(sensor_report.cause, DriftCause::SensorDegraded);

        // Predicate check catches anchor mismatch.
        let pred = StatePredicate::AnchorUnchanged {
            key: "file.sha256:calc.py".into(),
            expected_anchor_hash: "aaa".into(),
        };
        assert!(!pred.evaluate(&ws).passed);
    }
}
