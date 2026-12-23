//! `no_std + alloc` Dual-Brain Computer Use routing protocol (`v3.3.0` Phase 1).
//!
//! Coordinates a low-latency local small model ([`FastActor`], System 1) with a
//! high-reasoning planner ([`SlowPlanner`], System 2) behind the deterministic
//! `Shan -> NotShan -> ShanAgain` state machine ([`AttributionTracker`]), a
//! four-tier desktop risk matrix ([`ActionRiskTier`]), post-action state verification,
//! and a fail-closed kill switch.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use crate::introspect::{EntropyReport, EntropyWatchdog};
use crate::l0::{
    AttributionSnapshot, AttributionTracker, AttributionTrackerConfig, HealthRegime, WitnessReceipt,
};

const ENTROPY_WINDOW_CAP: usize = 8;
const ENTROPY_MIN_SAMPLES: usize = 4;

/// Which cognitive tier produced or executed a computer-use step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorTier {
    /// Local lightweight small model (System 1: high-frequency UI/CLI execution).
    Fast,
    /// Frontier reasoning model (System 2: planning, disambiguation, recovery).
    Slow,
}

/// Four-tier risk classification for desktop/browser actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ActionRiskTier {
    /// Pure observation (DOM read, accessibility tree snapshot, screenshot).
    #[default]
    Read,
    /// Reversible navigation, focus, scroll, or safe click.
    ClickSafe,
    /// Text entry or form input into a non-destructive target.
    Input,
    /// Irreversible or high-impact operation (delete, pay, external send, system config).
    /// Always fail-closed: requires an explicit single-use approval token.
    Destructive,
}

impl ActionRiskTier {
    /// Returns `true` when this action is expected to mutate UI or environment state.
    pub const fn is_mutating(self) -> bool {
        !matches!(self, Self::Read)
    }
}

/// Objective screen/environment anchor fingerprint ("the Mountain") before or after an action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenAnchor {
    /// Logical app, window, or browser origin (e.g. `"github.com"`, `"ubuntu-terminal"`).
    pub domain: String,
    /// Deterministic hash of the structured DOM / accessibility tree / workspace state.
    pub state_hash: String,
    /// Compact human-readable state summary.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
}

/// Structured desktop/browser action proposed by either [`FastActor`] or [`SlowPlanner`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ComputerAction {
    /// Canonical action verb (e.g. `"click"`, `"type"`, `"read_dom"`, `"rm_file"`).
    #[serde(default)]
    pub name: String,
    /// Structured target identifier (CSS selector, AT-SPI node path, or CLI command).
    #[serde(default)]
    pub target: String,
    /// Risk tier enforced fail-closed by [`DualBrainRouter`].
    #[serde(default)]
    pub risk_tier: ActionRiskTier,
    /// Optional expected post-action state hash for verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_state_hash: Option<String>,
    /// Single-use HITL approval token required when `risk_tier == ActionRiskTier::Destructive`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_token: Option<String>,
}

/// Detects channel-rewriting / sanitizer corruption or unresolved placeholder tokens
/// inside an action's `name` or `target` (e.g. `[invalid URL]`, `[REDACTED]`, `[TBD]`).
///
/// Returns the matched lowercase marker so [`DualBrainRouter`] and execution targets
/// can fail closed before running a corrupted command, file path, or URL.
pub fn detect_action_corruption(action: &ComputerAction) -> Option<&'static str> {
    const CORRUPTION_MARKERS: &[&str] = &[
        "[invalid url]",
        "[redacted]",
        "[removed]",
        "[insert ",
        "[tbd]",
        "<tbd>",
        "<redacted>",
    ];
    let name_lower = action.name.to_ascii_lowercase();
    let target_lower = action.target.to_ascii_lowercase();
    CORRUPTION_MARKERS
        .iter()
        .copied()
        .find(|marker| name_lower.contains(marker) || target_lower.contains(marker))
}

/// Candidate step produced by a local lightweight [`FastActor`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FastProposal {
    /// Proposed computer action.
    pub action: ComputerAction,
    /// Self-reported grounding/action confidence in `[0.0, 1.0]`.
    pub confidence: f64,
    /// Brief rationale or matched selector note.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rationale: String,
}

/// Recovery or planning directive produced by [`SlowPlanner`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlowPlan {
    /// Planned corrective action.
    pub action: ComputerAction,
    /// Short description of the calibration or disambiguation applied.
    pub calibration_note: String,
    /// Whether the corrective plan has been verified against the anchor/constraints.
    pub verified: bool,
}

/// Post-action observation comparing environment state before and after executing an action.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionVerification {
    /// State hash captured immediately before execution.
    pub before_hash: String,
    /// State hash captured immediately after execution.
    pub after_hash: String,
    /// Whether the observed state changed relative to `before_hash`.
    pub state_changed: bool,
    /// Whether the resulting state satisfied `expected_state_hash` (or had no mismatch).
    pub matched_expected: bool,
    /// Scalar prediction/verification residual (`0.0` = clean match).
    pub error: f64,
    /// Confidence of the observation sensor (`[0.0, 1.0]`).
    pub sensor_confidence: f64,
}

/// Routing verdict emitted by [`DualBrainRouter`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum RouteDecision {
    /// Execute directly via the local [`FastActor`].
    ExecuteFast {
        /// Approved non-destructive or token-authorized action to run on the fast path.
        action: ComputerAction,
        /// Active cognitive regime (`Shan` or `ShanAgain`).
        regime: HealthRegime,
    },
    /// Execute a corrective action planned by [`SlowPlanner`].
    ExecuteSlow {
        /// Corrective action planned by System 2.
        action: ComputerAction,
        /// Active cognitive regime at dispatch time.
        regime: HealthRegime,
    },
    /// Escalate to [`SlowPlanner`] for slow reasoning, disambiguation, or recovery.
    EscalateSlow {
        /// Human-readable reason for escalating to System 2.
        reason: String,
        /// Active cognitive regime when escalation occurred.
        regime: HealthRegime,
        /// Screen anchor snapshot handed to [`SlowPlanner`].
        anchor: ScreenAnchor,
    },
    /// Fail-closed HITL gate: destructive action blocked until an explicit approval token is supplied.
    RequireApproval {
        /// Explanation of why HITL approval is required.
        reason: String,
        /// Blocked destructive action awaiting single-use approval token.
        /// Skipped in serialization to prevent leaking sensitive action details in audit logs.
        #[serde(skip)]
        action: ComputerAction,
    },
    /// Fail-closed kill switch engaged: all execution is frozen.
    Halted {
        /// Reason recorded when the kill switch was engaged.
        reason: String,
    },
}

/// Trait implemented by local lightweight System 1 executors.
pub trait FastActor {
    /// Proposes the next computer action for `goal` given the current [`ScreenAnchor`].
    fn propose(&mut self, anchor: &ScreenAnchor, goal: &str) -> FastProposal;
}

/// Trait implemented by high-reasoning System 2 planners.
pub trait SlowPlanner {
    /// Plans a corrective action when [`DualBrainRouter`] escalates to System 2.
    fn plan_recovery(
        &mut self,
        anchor: &ScreenAnchor,
        goal: &str,
        reason: &str,
        wall_hits: &[String],
    ) -> SlowPlan;
}

/// Configuration for [`DualBrainRouter`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DualBrainConfig {
    /// Minimum [`FastProposal::confidence`] required to execute on the fast path.
    pub fast_confidence_threshold: f64,
    /// Whether mutating actions that produce no state change are treated as a drift wall hit.
    pub require_state_change_for_mutating: bool,
    /// Underlying `Shan -> NotShan -> ShanAgain` attribution tracker configuration.
    pub attribution: AttributionTrackerConfig,
}

impl Default for DualBrainConfig {
    fn default() -> Self {
        Self {
            fast_confidence_threshold: 0.75,
            require_state_change_for_mutating: true,
            attribution: AttributionTrackerConfig::default(),
        }
    }
}

/// Operational counters exported by [`DualBrainRouter`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DualBrainStats {
    /// Current cognitive regime (`Shan`, `NotShan`, or `ShanAgain`).
    pub regime: HealthRegime,
    /// Whether the fail-closed kill switch is currently engaged.
    pub halted: bool,
    /// Total actions dispatched directly on the fast path.
    pub fast_steps: u64,
    /// Total escalations handed off to the slow planner.
    pub slow_escalations: u64,
    /// Total destructive actions blocked for missing HITL approval token.
    pub approvals_blocked: u64,
    /// Total completed `NotShan -> ShanAgain` witness cycles.
    pub witness_cycles: u32,
}

/// Deterministic dual-brain arbitrator gating [`FastActor`] and [`SlowPlanner`].
#[derive(Debug, Clone)]
pub struct DualBrainRouter {
    config: DualBrainConfig,
    tracker: AttributionTracker,
    entropy_watchdog: EntropyWatchdog,
    recent_fast_actions: Vec<String>,
    halted_reason: Option<String>,
    fast_steps: u64,
    slow_escalations: u64,
    approvals_blocked: u64,
    witness_history: Vec<WitnessReceipt>,
}

impl Default for DualBrainRouter {
    fn default() -> Self {
        Self::new(DualBrainConfig::default())
    }
}

impl DualBrainRouter {
    /// Creates a new router starting in [`HealthRegime::Shan`].
    pub fn new(config: DualBrainConfig) -> Self {
        let tracker = AttributionTracker::new(config.attribution.clone());
        Self {
            config,
            tracker,
            entropy_watchdog: EntropyWatchdog::default(),
            recent_fast_actions: Vec::new(),
            halted_reason: None,
            fast_steps: 0,
            slow_escalations: 0,
            approvals_blocked: 0,
            witness_history: Vec::new(),
        }
    }

    /// Engages the fail-closed kill switch, immediately halting all future routing.
    pub fn engage_kill_switch(&mut self, reason: impl Into<String>) {
        self.halted_reason = Some(reason.into());
    }

    /// Clears the kill switch after explicit operator intervention.
    pub fn clear_kill_switch(&mut self) {
        self.halted_reason = None;
    }

    /// Returns `true` if the kill switch is currently engaged.
    pub fn is_halted(&self) -> bool {
        self.halted_reason.is_some()
    }

    /// Returns the active [`HealthRegime`].
    pub fn regime(&self) -> HealthRegime {
        self.tracker.regime()
    }

    /// Returns the append-only [`WitnessReceipt`] history collected across `ShanAgain` cycles.
    pub fn witness_history(&self) -> &[WitnessReceipt] {
        &self.witness_history
    }

    /// Inspects the Shannon entropy of the sliding window of recent fast actions.
    ///
    /// Returns `None` until at least `4` fast actions have been observed.
    pub fn action_entropy_report(&self) -> Option<EntropyReport> {
        if self.recent_fast_actions.len() < ENTROPY_MIN_SAMPLES {
            return None;
        }
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for key in &self.recent_fast_actions {
            *counts.entry(key.as_str()).or_insert(0) += 1;
        }
        let probs: Vec<f64> = counts.values().map(|&c| c as f64).collect();
        Some(self.entropy_watchdog.inspect(&probs))
    }

    fn record_fast_action_key(&mut self, action: &ComputerAction) {
        let key = format!("{}:{}", action.name, action.target);
        if self.recent_fast_actions.len() >= ENTROPY_WINDOW_CAP {
            self.recent_fast_actions.remove(0);
        }
        self.recent_fast_actions.push(key);
    }

    /// Returns current operational counters.
    pub fn stats(&self) -> DualBrainStats {
        DualBrainStats {
            regime: self.tracker.regime(),
            halted: self.is_halted(),
            fast_steps: self.fast_steps,
            slow_escalations: self.slow_escalations,
            approvals_blocked: self.approvals_blocked,
            witness_cycles: self.tracker.witness_cycles(),
        }
    }

    /// Evaluates a [`FastProposal`] against kill switch, risk tier, regime, and confidence bounds.
    pub fn route_fast_proposal(
        &mut self,
        anchor: &ScreenAnchor,
        proposal: FastProposal,
    ) -> RouteDecision {
        if let Some(ref reason) = self.halted_reason {
            return RouteDecision::Halted {
                reason: reason.clone(),
            };
        }

        if let Some(marker) = detect_action_corruption(&proposal.action) {
            self.slow_escalations = self.slow_escalations.saturating_add(1);
            self.tracker.record_wall_hit("corrupted_action_payload");
            self.tracker.observe_metrics(1.0, 1.0, false);
            return RouteDecision::EscalateSlow {
                reason: format!(
                    "fast action payload contains channel-corruption or placeholder marker '{marker}'"
                ),
                regime: self.tracker.regime(),
                anchor: anchor.clone(),
            };
        }

        if self.tracker.regime() == HealthRegime::NotShan {
            self.slow_escalations = self.slow_escalations.saturating_add(1);
            return RouteDecision::EscalateSlow {
                reason: "router in not_shan regime; escalating to slow planner".to_string(),
                regime: HealthRegime::NotShan,
                anchor: anchor.clone(),
            };
        }

        if proposal.action.risk_tier == ActionRiskTier::Destructive
            && proposal
                .action
                .approval_token
                .as_deref()
                .unwrap_or("")
                .trim()
                .is_empty()
        {
            self.approvals_blocked = self.approvals_blocked.saturating_add(1);
            self.tracker
                .record_wall_hit("destructive_requires_approval");
            return RouteDecision::RequireApproval {
                reason: "destructive desktop action requires explicit HITL approval token"
                    .to_string(),
                action: proposal.action,
            };
        }

        if !proposal.confidence.is_finite() {
            self.slow_escalations = self.slow_escalations.saturating_add(1);
            self.tracker.record_wall_hit("non_finite_fast_confidence");
            self.tracker.observe_metrics(1.0, 1.0, false);
            return RouteDecision::EscalateSlow {
                reason: "fast actor emitted non-finite confidence".to_string(),
                regime: self.tracker.regime(),
                anchor: anchor.clone(),
            };
        }

        if proposal.confidence < self.config.fast_confidence_threshold {
            self.slow_escalations = self.slow_escalations.saturating_add(1);
            return RouteDecision::EscalateSlow {
                reason: "fast actor confidence below threshold".to_string(),
                regime: self.tracker.regime(),
                anchor: anchor.clone(),
            };
        }

        self.record_fast_action_key(&proposal.action);
        if let Some(report) = self.action_entropy_report() {
            if report.dead_loop_detected {
                self.slow_escalations = self.slow_escalations.saturating_add(1);
                self.tracker
                    .record_wall_hit("fast_action_entropy_dead_loop");
                return RouteDecision::EscalateSlow {
                    reason: format!(
                        "fast-action entropy dead-loop detected (H={:.3} bits); escalating to slow planner",
                        report.shannon_entropy
                    ),
                    regime: self.tracker.regime(),
                    anchor: anchor.clone(),
                };
            }
        }

        self.fast_steps = self.fast_steps.saturating_add(1);
        RouteDecision::ExecuteFast {
            action: proposal.action,
            regime: self.tracker.regime(),
        }
    }

    /// Evaluates a [`SlowPlan`] (System 2 recovery) while preserving the same fail-closed
    /// kill switch and destructive HITL approval wall.
    pub fn apply_slow_plan(&mut self, plan: SlowPlan) -> RouteDecision {
        if let Some(ref reason) = self.halted_reason {
            return RouteDecision::Halted {
                reason: reason.clone(),
            };
        }

        if let Some(marker) = detect_action_corruption(&plan.action) {
            self.approvals_blocked = self.approvals_blocked.saturating_add(1);
            self.tracker
                .record_wall_hit("corrupted_slow_action_payload");
            return RouteDecision::RequireApproval {
                reason: format!(
                    "slow-planned action contains channel-corruption or placeholder marker '{marker}'"
                ),
                action: plan.action,
            };
        }

        if plan.action.risk_tier == ActionRiskTier::Destructive
            && plan
                .action
                .approval_token
                .as_deref()
                .unwrap_or("")
                .trim()
                .is_empty()
        {
            self.approvals_blocked = self.approvals_blocked.saturating_add(1);
            self.tracker
                .record_wall_hit("destructive_requires_approval");
            return RouteDecision::RequireApproval {
                reason:
                    "destructive slow-planned action still requires explicit HITL approval token"
                        .to_string(),
                action: plan.action,
            };
        }

        self.tracker
            .mark_calibrated(plan.calibration_note, plan.verified);
        self.recent_fast_actions.clear();
        RouteDecision::ExecuteSlow {
            action: plan.action,
            regime: self.tracker.regime(),
        }
    }

    /// Records post-action verification telemetry and advances `Shan -> NotShan -> ShanAgain`.
    pub fn record_verification(
        &mut self,
        action: &ComputerAction,
        ver: &ActionVerification,
    ) -> AttributionSnapshot {
        self.tracker.set_anchor_hash(ver.after_hash.clone());

        let confident_sensor = ver.sensor_confidence.is_finite()
            && ver.sensor_confidence >= self.tracker.config().min_sensor_confidence;
        let drift_detected = confident_sensor
            && (!ver.matched_expected
                || (self.config.require_state_change_for_mutating
                    && action.risk_tier.is_mutating()
                    && !ver.state_changed));

        let effective_error = if drift_detected {
            self.tracker.record_wall_hit("post_action_state_mismatch");
            let threshold_floor = self.tracker.config().healthy_error_threshold + 0.25;
            if ver.error.is_finite() {
                ver.error.max(threshold_floor)
            } else {
                ver.error
            }
        } else {
            ver.error
        };

        let snap = self
            .tracker
            .observe_metrics(effective_error, ver.sensor_confidence, true);
        if let Some(ref receipt) = snap.witness_receipt {
            self.witness_history.push(receipt.clone());
        }
        snap
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_anchor(hash: &str) -> ScreenAnchor {
        ScreenAnchor {
            domain: "github.com".to_string(),
            state_hash: hash.to_string(),
            summary: "PR list page".to_string(),
        }
    }

    fn safe_click(target: &str) -> ComputerAction {
        ComputerAction {
            name: "click".to_string(),
            target: target.to_string(),
            risk_tier: ActionRiskTier::ClickSafe,
            expected_state_hash: None,
            approval_token: None,
        }
    }

    #[test]
    fn fast_actor_runs_directly_in_shan_when_confident_and_safe() {
        let mut router = DualBrainRouter::default();
        let verdict = router.route_fast_proposal(
            &sample_anchor("h1"),
            FastProposal {
                action: safe_click("#next-page"),
                confidence: 0.92,
                rationale: "selector matched".to_string(),
            },
        );
        assert!(matches!(
            verdict,
            RouteDecision::ExecuteFast {
                regime: HealthRegime::Shan,
                ..
            }
        ));
        assert_eq!(router.stats().fast_steps, 1);
        assert_eq!(router.stats().slow_escalations, 0);
    }

    #[test]
    fn destructive_action_is_always_blocked_without_approval_token() {
        let mut router = DualBrainRouter::default();
        let destructive = ComputerAction {
            name: "delete_repo".to_string(),
            target: "omega-cognitive-kernel".to_string(),
            risk_tier: ActionRiskTier::Destructive,
            expected_state_hash: None,
            approval_token: None,
        };

        let fast_verdict = router.route_fast_proposal(
            &sample_anchor("h1"),
            FastProposal {
                action: destructive.clone(),
                confidence: 0.99,
                rationale: "user button".to_string(),
            },
        );
        assert!(matches!(
            fast_verdict,
            RouteDecision::RequireApproval { .. }
        ));

        let slow_verdict = router.apply_slow_plan(SlowPlan {
            action: destructive.clone(),
            calibration_note: "attempted slow bypass".to_string(),
            verified: true,
        });
        assert!(matches!(
            slow_verdict,
            RouteDecision::RequireApproval { .. }
        ));
        let ws_token_action = ComputerAction {
            approval_token: Some("   \t  ".to_string()),
            ..destructive
        };
        let ws_verdict = router.route_fast_proposal(
            &sample_anchor("h1"),
            FastProposal {
                action: ws_token_action,
                confidence: 0.99,
                rationale: "whitespace token must fail closed".to_string(),
            },
        );
        assert!(matches!(ws_verdict, RouteDecision::RequireApproval { .. }));
        assert_eq!(router.stats().approvals_blocked, 3);
    }

    #[test]
    fn kill_switch_halts_all_routing_immediately() {
        let mut router = DualBrainRouter::default();
        router.engage_kill_switch("operator_emergency_stop");
        assert!(router.is_halted());

        let v1 = router.route_fast_proposal(
            &sample_anchor("h1"),
            FastProposal {
                action: safe_click("#ok"),
                confidence: 0.99,
                rationale: String::new(),
            },
        );
        assert!(matches!(v1, RouteDecision::Halted { .. }));

        let v2 = router.apply_slow_plan(SlowPlan {
            action: safe_click("#ok"),
            calibration_note: "recover".to_string(),
            verified: true,
        });
        assert!(matches!(v2, RouteDecision::Halted { .. }));
    }

    #[test]
    fn post_action_drift_escalates_to_not_shan_and_slow_recovery_promotes_shan_again() {
        let mut router = DualBrainRouter::new(DualBrainConfig {
            fast_confidence_threshold: 0.75,
            require_state_change_for_mutating: true,
            attribution: AttributionTrackerConfig {
                enter_not_shan_streak: 2,
                recover_shan_streak: 2,
                ..AttributionTrackerConfig::default()
            },
        });

        let click = safe_click("#submit");
        // Two consecutive no-op clicks (state did not change) trip NotShan
        let drift = ActionVerification {
            before_hash: "h1".to_string(),
            after_hash: "h1".to_string(),
            state_changed: false,
            matched_expected: false,
            error: 0.05,
            sensor_confidence: 0.95,
        };
        router.record_verification(&click, &drift);
        let s2 = router.record_verification(&click, &drift);
        assert_eq!(s2.regime, HealthRegime::NotShan);

        // Next fast proposal must escalate to SlowPlanner
        let esc = router.route_fast_proposal(
            &sample_anchor("h1"),
            FastProposal {
                action: click.clone(),
                confidence: 0.95,
                rationale: "retry".to_string(),
            },
        );
        assert!(matches!(
            esc,
            RouteDecision::EscalateSlow {
                regime: HealthRegime::NotShan,
                ..
            }
        ));

        // SlowPlanner provides verified recovery action
        let slow = router.apply_slow_plan(SlowPlan {
            action: safe_click("#dismiss-modal-then-submit"),
            calibration_note: "dismissed blocking modal".to_string(),
            verified: true,
        });
        assert!(matches!(slow, RouteDecision::ExecuteSlow { .. }));

        // Two clean verified steps promote to ShanAgain and emit WitnessReceipt
        let clean = ActionVerification {
            before_hash: "h1".to_string(),
            after_hash: "h2".to_string(),
            state_changed: true,
            matched_expected: true,
            error: 0.05,
            sensor_confidence: 0.95,
        };
        router.record_verification(&click, &clean);
        let promoted = router.record_verification(&click, &clean);
        assert_eq!(promoted.regime, HealthRegime::ShanAgain);
        assert_eq!(router.witness_history().len(), 1);
        assert_eq!(router.witness_history()[0].anchor_hash, "h2");
        assert!(router.witness_history()[0]
            .wall_hits
            .contains(&"post_action_state_mismatch".to_string()));
    }

    #[test]
    fn sensor_noise_does_not_forge_shan_again() {
        let mut router = DualBrainRouter::new(DualBrainConfig {
            attribution: AttributionTrackerConfig {
                enter_not_shan_streak: 2,
                recover_shan_streak: 2,
                ..AttributionTrackerConfig::default()
            },
            ..DualBrainConfig::default()
        });
        let click = safe_click("#btn");
        let noisy = ActionVerification {
            before_hash: "h1".to_string(),
            after_hash: "h1".to_string(),
            state_changed: false,
            matched_expected: false,
            error: 0.80,
            sensor_confidence: 0.10,
        };
        router.record_verification(&click, &noisy);
        router.record_verification(&click, &noisy);
        assert_eq!(router.regime(), HealthRegime::NotShan);

        router.apply_slow_plan(SlowPlan {
            action: click.clone(),
            calibration_note: "sensor_glitch".to_string(),
            verified: true,
        });
        let clean = ActionVerification {
            before_hash: "h1".to_string(),
            after_hash: "h2".to_string(),
            state_changed: true,
            matched_expected: true,
            error: 0.05,
            sensor_confidence: 0.95,
        };
        router.record_verification(&click, &clean);
        let recovered = router.record_verification(&click, &clean);
        assert_eq!(recovered.regime, HealthRegime::Shan);
        assert!(router.witness_history().is_empty());
    }

    #[test]
    fn alaya_macro_store_refuses_destructive_or_non_shan_again_distillation() {
        let mut store = AlayaMacroStore::new();
        let bad_receipt = WitnessReceipt {
            cycle_id: 1,
            anchor_hash: "h2".to_string(),
            wall_hits: vec![],
            attributions: vec![],
            calibration_note: "not ready".to_string(),
            phase: HealthRegime::NotShan,
        };
        assert!(store
            .distill_from_witness(&bad_receipt, "app", "h1", "g", vec![safe_click("#a")])
            .is_err());

        let good_receipt = WitnessReceipt {
            phase: HealthRegime::ShanAgain,
            ..bad_receipt
        };
        let destructive = ComputerAction {
            name: "rm".to_string(),
            target: "/tmp/x".to_string(),
            risk_tier: ActionRiskTier::Destructive,
            expected_state_hash: None,
            approval_token: Some("tok-1".to_string()),
        };
        assert!(store
            .distill_from_witness(&good_receipt, "app", "h1", "g", vec![destructive])
            .is_err());
        assert_eq!(store.active_len(), 0);
    }

    #[test]
    fn alaya_macro_snapshot_roundtrip_ttl_and_tamper_fail_closed() {
        let receipt = WitnessReceipt {
            cycle_id: 2,
            anchor_hash: "h-snap".to_string(),
            wall_hits: vec!["modal".to_string()],
            attributions: Vec::new(),
            calibration_note: "dismiss".to_string(),
            phase: HealthRegime::ShanAgain,
        };
        let mut store = AlayaMacroStore::new();
        store
            .distill_from_witness_with_ttl(
                &receipt,
                "github.com",
                "h-snap",
                "merge pr",
                vec![ComputerAction {
                    name: "click".to_string(),
                    target: "#dismiss".to_string(),
                    risk_tier: ActionRiskTier::ClickSafe,
                    expected_state_hash: None,
                    approval_token: None,
                }],
                1_000,
                Some(60),
            )
            .expect("distill with ttl");

        let anchor = sample_anchor("h-snap");
        assert!(store.lookup_at(&anchor, "merge pr", 1_059).is_some());
        assert!(store.lookup_at(&anchor, "merge pr", 1_060).is_none());

        let snap = store.export_snapshot();
        let reloaded = AlayaMacroStore::from_snapshot(snap.clone()).expect("reload clean snapshot");
        assert_eq!(reloaded.active_len(), 1);
        assert!(reloaded.lookup_at(&anchor, "merge pr", 1_050).is_some());

        // Tampering a persisted macro to inject a Destructive step must fail closed.
        let mut tampered = snap;
        tampered.macros[0].steps[0].risk_tier = ActionRiskTier::Destructive;
        let err = AlayaMacroStore::from_snapshot(tampered).expect_err("tampered destructive macro");
        assert!(err.contains("destructive"));

        // Pruning at expiry removes stale seed.
        let mut prunable = reloaded;
        assert_eq!(prunable.prune_expired(1_060), 1);
        assert_eq!(prunable.active_len(), 0);
    }

    #[test]
    fn channel_corruption_guard_escalates_fast_and_blocks_slow() {
        let mut router = DualBrainRouter::default();
        let anchor = sample_anchor("h-corrupt");
        let corrupted = ComputerAction {
            name: "cli".to_string(),
            target: "python3 scripts/[invalid URL]".to_string(),
            risk_tier: ActionRiskTier::ClickSafe,
            expected_state_hash: None,
            approval_token: None,
        };
        assert_eq!(detect_action_corruption(&corrupted), Some("[invalid url]"));

        let fast_decision = router.route_fast_proposal(
            &anchor,
            FastProposal {
                action: corrupted.clone(),
                confidence: 0.99,
                rationale: "run panel".to_string(),
            },
        );
        assert!(matches!(
            fast_decision,
            RouteDecision::EscalateSlow { ref reason, .. } if reason.contains("[invalid url]")
        ));

        let slow_decision = router.apply_slow_plan(SlowPlan {
            action: corrupted,
            calibration_note: "still corrupted".to_string(),
            verified: true,
        });
        assert!(matches!(
            slow_decision,
            RouteDecision::RequireApproval { ref reason, .. } if reason.contains("[invalid url]")
        ));

        let clean = ComputerAction {
            name: "cli".to_string(),
            target: "python3 scripts/omega-control-panel.py".to_string(),
            risk_tier: ActionRiskTier::ClickSafe,
            expected_state_hash: None,
            approval_token: None,
        };
        assert_eq!(detect_action_corruption(&clean), None);
    }

    #[test]
    fn entropy_watchdog_escalates_repetitive_fast_action_dead_loop() {
        let mut router = DualBrainRouter::default();
        let anchor = ScreenAnchor {
            domain: "demo.local".to_string(),
            state_hash: "state-1".to_string(),
            summary: "loop page".to_string(),
        };
        let repeated = || FastProposal {
            action: ComputerAction {
                name: "click".to_string(),
                target: "#stuck-btn".to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            },
            confidence: 0.95,
            rationale: "retry click".to_string(),
        };

        for _ in 0..3 {
            let decision = router.route_fast_proposal(&anchor, repeated());
            assert!(matches!(decision, RouteDecision::ExecuteFast { .. }));
        }

        let fourth = router.route_fast_proposal(&anchor, repeated());
        assert!(matches!(
            fourth,
            RouteDecision::EscalateSlow { ref reason, .. } if reason.contains("entropy dead-loop")
        ));
        let report = router
            .action_entropy_report()
            .expect("entropy report present");
        assert!(report.dead_loop_detected);
        assert!(!report.write_authorized);

        // Slow recovery clears the dead-loop sliding window.
        let slow = router.apply_slow_plan(SlowPlan {
            action: ComputerAction {
                name: "navigate".to_string(),
                target: "https://demo.local/reset".to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            },
            calibration_note: "break click loop".to_string(),
            verified: true,
        });
        assert!(matches!(slow, RouteDecision::ExecuteSlow { .. }));
        assert!(router.action_entropy_report().is_none());
    }
}
