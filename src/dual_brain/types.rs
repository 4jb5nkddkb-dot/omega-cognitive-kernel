//! Core `no_std + alloc` Dual-Brain types, corruption detector, and actor/planner traits.

use alloc::string::String;
use serde::{Deserialize, Serialize};

use crate::l0::HealthRegime;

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
    /// Risk tier enforced fail-closed by [`super::DualBrainRouter`].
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
/// Returns the matched lowercase marker so [`super::DualBrainRouter`] and execution targets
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

/// Routing verdict emitted by [`super::DualBrainRouter`].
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
    /// Plans a corrective action when [`super::DualBrainRouter`] escalates to System 2.
    fn plan_recovery(
        &mut self,
        anchor: &ScreenAnchor,
        goal: &str,
        reason: &str,
        wall_hits: &[String],
    ) -> SlowPlan;
}
