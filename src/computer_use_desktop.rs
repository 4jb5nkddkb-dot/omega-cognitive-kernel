//! Ubuntu AT-SPI accessibility tree and bounded window-region visual fallback
//! adapter for [`crate::computer_use::StructuredTarget`] (`v3.4.0` Phase 2).
//!
//! Enforces structured-first execution:
//! 1. Reads window and widget state from the Ubuntu AT-SPI semantic tree first.
//! 2. Falls back to window-scoped local region capture **only** when the AT-SPI
//!    tree exposes no actionable semantic nodes (e.g. custom canvas), and
//!    **fail-closed rejects** any out-of-window or unbounded fullscreen scan.
//! 3. Captures a mandatory post-action [`ScreenAnchor`] diff so repeated no-op
//!    actions are attributed as model drift (`NotShan`) by [`crate::dual_brain::DualBrainRouter`].

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::computer_use::{fingerprint_hex, StructuredTarget};
use crate::dual_brain::{ActionVerification, ComputerAction, ScreenAnchor};

/// Axis-aligned pixel region within a desktop window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowRegion {
    /// Horizontal origin in pixels.
    pub x: u32,
    /// Vertical origin in pixels.
    pub y: u32,
    /// Region width in pixels.
    pub width: u32,
    /// Region height in pixels.
    pub height: u32,
}

impl WindowRegion {
    /// Creates a new [`WindowRegion`].
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Returns `true` when both `width` and `height` are strictly positive.
    pub const fn is_non_empty(&self) -> bool {
        self.width > 0 && self.height > 0
    }

    /// Returns `true` when this region is non-empty and lies completely inside `window`.
    ///
    /// Uses checked arithmetic to prevent overflow bypasses.
    pub fn is_within(&self, window: &WindowRegion) -> bool {
        if !self.is_non_empty() || !window.is_non_empty() {
            return false;
        }
        let Some(self_right) = self.x.checked_add(self.width) else {
            return false;
        };
        let Some(self_bottom) = self.y.checked_add(self.height) else {
            return false;
        };
        let Some(win_right) = window.x.checked_add(window.width) else {
            return false;
        };
        let Some(win_bottom) = window.y.checked_add(window.height) else {
            return false;
        };
        self.x >= window.x
            && self.y >= window.y
            && self_right <= win_right
            && self_bottom <= win_bottom
    }
}

/// Single accessible widget node retrieved from Ubuntu AT-SPI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtSpiNode {
    /// Stable AT-SPI node path or identifier (e.g. `"btn:archive"`).
    pub node_id: String,
    /// Accessibility role (e.g. `"push-button"`, `"text"`, `"menu-item"`).
    pub role: String,
    /// Human-readable accessible label.
    pub name: String,
    /// Bounding rectangle within the owning window.
    pub bounds: WindowRegion,
    /// Whether the control is enabled for interaction.
    pub enabled: bool,
    /// Whether the control currently holds focus.
    pub focused: bool,
    /// Optional textual value (for editable inputs/labels).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

/// Snapshot of an active Ubuntu desktop window's AT-SPI accessibility tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtSpiWindowTree {
    /// Window identifier (X11/Wayland/AT-SPI frame ID).
    pub window_id: String,
    /// Owning application name (e.g. `"org.gnome.Nautilus"`, `"libreoffice-writer"`).
    pub app_name: String,
    /// Window title.
    pub window_title: String,
    /// Outer window bounds used to enforce bounded local vision fallback.
    pub window_bounds: WindowRegion,
    /// Accessible semantic nodes exposed by AT-SPI.
    pub nodes: Vec<AtSpiNode>,
}

impl AtSpiWindowTree {
    /// Returns `true` when AT-SPI exposed no semantic nodes (e.g. custom canvas).
    pub fn is_semantic_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Computes a deterministic fingerprint over the window metadata and AT-SPI nodes.
    pub fn semantic_hash(&self) -> String {
        let mut repr = format!(
            "atspi|{}|{}|{}|{},{},{}x{}",
            self.window_id,
            self.app_name,
            self.window_title,
            self.window_bounds.x,
            self.window_bounds.y,
            self.window_bounds.width,
            self.window_bounds.height,
        );
        for node in &self.nodes {
            repr.push('|');
            repr.push_str(&format!(
                "{}:{}:{}:{}:{}:{:?}",
                node.node_id, node.role, node.name, node.enabled, node.focused, node.value
            ));
        }
        fingerprint_hex(repr.as_bytes())
    }
}

/// Bounded local vision fallback invoked only when AT-SPI semantic nodes are absent.
pub trait LocalVisionFallback {
    /// Captures a deterministic visual hash strictly within `region` of `window_id`.
    fn capture_window_region(
        &self,
        window_id: &str,
        region: &WindowRegion,
    ) -> Result<String, String>;
}

/// Deterministic in-memory window-region vision fallback for tests and reproducible benchmarks.
#[derive(Debug, Clone, Default)]
pub struct InMemoryVisionFallback {
    /// Optional per-window visual revision salt updated when canvas actions mutate pixels.
    pub canvas_revision: u64,
}

impl LocalVisionFallback for InMemoryVisionFallback {
    fn capture_window_region(
        &self,
        window_id: &str,
        region: &WindowRegion,
    ) -> Result<String, String> {
        let repr = format!(
            "vision_region|{}|{},{},{}x{}|rev={}",
            window_id, region.x, region.y, region.width, region.height, self.canvas_revision
        );
        Ok(fingerprint_hex(repr.as_bytes()))
    }
}

/// Backend trait abstracting Ubuntu AT-SPI inspection and action dispatch.
pub trait UbuntuDesktopBackend {
    /// Reads the active window's AT-SPI semantic tree.
    fn snapshot_tree(&self) -> Result<AtSpiWindowTree, String>;

    /// Executes an action targeted at an AT-SPI semantic node.
    fn perform_semantic_action(&mut self, action: &ComputerAction) -> Result<(), String>;

    /// Executes an action targeted at a validated window-local region.
    fn perform_region_action(
        &mut self,
        region: &WindowRegion,
        action: &ComputerAction,
    ) -> Result<(), String>;
}

/// Deterministic in-memory Ubuntu AT-SPI backend for unit tests, CI, and benchmarks.
#[derive(Debug, Clone)]
pub struct InMemoryAtSpiBackend {
    tree: AtSpiWindowTree,
    button_transitions: BTreeMap<String, String>,
    canvas_revision: u64,
    stalled_mode: bool,
}

impl InMemoryAtSpiBackend {
    /// Creates an in-memory AT-SPI backend for a single desktop window.
    pub fn new(tree: AtSpiWindowTree) -> Self {
        Self {
            tree,
            button_transitions: BTreeMap::new(),
            canvas_revision: 0,
            stalled_mode: false,
        }
    }

    /// Registers a semantic node click transition updating `window_title` when `node_id` is clicked.
    pub fn add_button_transition(
        &mut self,
        node_id: impl Into<String>,
        next_title: impl Into<String>,
    ) {
        self.button_transitions
            .insert(node_id.into(), next_title.into());
    }

    /// Enables or disables stalled mode (mutating actions become no-ops to test drift detection).
    pub fn set_stalled_mode(&mut self, stalled: bool) {
        self.stalled_mode = stalled;
    }

    /// Returns the current canvas visual revision counter.
    pub fn canvas_revision(&self) -> u64 {
        self.canvas_revision
    }
}

impl UbuntuDesktopBackend for InMemoryAtSpiBackend {
    fn snapshot_tree(&self) -> Result<AtSpiWindowTree, String> {
        Ok(self.tree.clone())
    }

    fn perform_semantic_action(&mut self, action: &ComputerAction) -> Result<(), String> {
        if self.stalled_mode {
            return Ok(());
        }
        match action.name.as_str() {
            "read_atspi" => Ok(()),
            "click" => {
                let exists = self
                    .tree
                    .nodes
                    .iter()
                    .any(|n| n.node_id == action.target && n.enabled);
                if exists {
                    for node in &mut self.tree.nodes {
                        node.focused = node.node_id == action.target;
                    }
                    if let Some(next_title) = self.button_transitions.get(&action.target) {
                        self.tree.window_title = next_title.clone();
                    }
                }
                Ok(())
            }
            "type" => {
                if let Some((node_id, text)) = action.target.split_once('=') {
                    if let Some(node) = self
                        .tree
                        .nodes
                        .iter_mut()
                        .find(|n| n.node_id == node_id && n.enabled)
                    {
                        node.value = Some(text.to_string());
                        node.focused = true;
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn perform_region_action(
        &mut self,
        _region: &WindowRegion,
        _action: &ComputerAction,
    ) -> Result<(), String> {
        if self.stalled_mode {
            return Ok(());
        }
        self.canvas_revision = self.canvas_revision.saturating_add(1);
        self.tree.window_title = format!("{}#rev{}", self.tree.window_title, self.canvas_revision);
        Ok(())
    }
}

/// Structured Ubuntu desktop target preferring AT-SPI semantics with bounded
/// window-region visual fallback.
pub struct UbuntuDesktopTarget<B: UbuntuDesktopBackend, V: LocalVisionFallback> {
    backend: B,
    vision: V,
    fallback_region: Option<WindowRegion>,
    vision_fallback_calls: AtomicU64,
    atspi_snapshots: AtomicU64,
    action_count: u64,
}

impl<B: UbuntuDesktopBackend, V: LocalVisionFallback> UbuntuDesktopTarget<B, V> {
    /// Creates a new Ubuntu desktop target with optional bounded `fallback_region`.
    pub fn new(backend: B, vision: V, fallback_region: Option<WindowRegion>) -> Self {
        Self {
            backend,
            vision,
            fallback_region,
            vision_fallback_calls: AtomicU64::new(0),
            atspi_snapshots: AtomicU64::new(0),
            action_count: 0,
        }
    }

    /// Returns how many times bounded window-region visual fallback was invoked.
    pub fn vision_fallback_calls(&self) -> u64 {
        self.vision_fallback_calls.load(Ordering::Relaxed)
    }

    /// Returns how many times the AT-SPI semantic tree satisfied the snapshot directly.
    pub fn atspi_snapshots(&self) -> u64 {
        self.atspi_snapshots.load(Ordering::Relaxed)
    }

    /// Returns the total executed action count.
    pub fn action_count(&self) -> u64 {
        self.action_count
    }

    /// Borrows the underlying backend.
    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// Mutably borrows the underlying backend.
    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    /// Validates a requested `region` against the active window bounds.
    ///
    /// Rejects unbounded fullscreen scans fail-closed.
    pub fn validate_region(&self, region: &WindowRegion) -> Result<AtSpiWindowTree, String> {
        let tree = self.backend.snapshot_tree()?;
        if !region.is_within(&tree.window_bounds) {
            return Err(format!(
                "region_out_of_window_bounds: requested ({},{},{}x{}) exceeds window ({},{},{}x{}); fullscreen blind scan is forbidden",
                region.x,
                region.y,
                region.width,
                region.height,
                tree.window_bounds.x,
                tree.window_bounds.y,
                tree.window_bounds.width,
                tree.window_bounds.height,
            ));
        }
        Ok(tree)
    }

    fn parse_region_target(target: &str) -> Option<WindowRegion> {
        let coords = target.strip_prefix("region:")?;
        let parts: Vec<&str> = coords.split(',').collect();
        if parts.len() != 4 {
            return None;
        }
        Some(WindowRegion::new(
            parts[0].trim().parse().ok()?,
            parts[1].trim().parse().ok()?,
            parts[2].trim().parse().ok()?,
            parts[3].trim().parse().ok()?,
        ))
    }

    fn snapshot_anchor_checked(&self) -> Result<ScreenAnchor, String> {
        let tree = self.backend.snapshot_tree()?;
        if !tree.is_semantic_empty() {
            self.atspi_snapshots.fetch_add(1, Ordering::Relaxed);
            return Ok(ScreenAnchor {
                domain: format!("ubuntu-atspi:{}", tree.app_name),
                state_hash: tree.semantic_hash(),
                summary: format!(
                    "mode=at_spi window={} title={} nodes={}",
                    tree.window_id,
                    tree.window_title,
                    tree.nodes.len()
                ),
            });
        }

        // Semantic tree is empty (e.g. custom canvas) -> bounded window-region fallback ONLY.
        let region = self.fallback_region.ok_or_else(|| {
            "atspi_tree_empty_without_bounded_region: fullscreen blind scan is forbidden"
                .to_string()
        })?;
        if !region.is_within(&tree.window_bounds) {
            return Err(format!(
                "region_out_of_window_bounds: fallback ({},{},{}x{}) exceeds window ({},{},{}x{}); fullscreen blind scan is forbidden",
                region.x,
                region.y,
                region.width,
                region.height,
                tree.window_bounds.x,
                tree.window_bounds.y,
                tree.window_bounds.width,
                tree.window_bounds.height,
            ));
        }

        let region_hash = self
            .vision
            .capture_window_region(&tree.window_id, &region)?;
        self.vision_fallback_calls.fetch_add(1, Ordering::Relaxed);
        let combined = format!("{}|{}|{}", tree.window_title, tree.window_id, region_hash);
        Ok(ScreenAnchor {
            domain: format!("ubuntu-atspi:{}", tree.app_name),
            state_hash: fingerprint_hex(combined.as_bytes()),
            summary: format!(
                "mode=window_region_fallback window={} title={} region={},{},{}x{}",
                tree.window_id, tree.window_title, region.x, region.y, region.width, region.height,
            ),
        })
    }
}

impl<B: UbuntuDesktopBackend, V: LocalVisionFallback> StructuredTarget
    for UbuntuDesktopTarget<B, V>
{
    fn snapshot_anchor(&self) -> ScreenAnchor {
        match self.snapshot_anchor_checked() {
            Ok(anchor) => anchor,
            Err(err) => ScreenAnchor {
                domain: "ubuntu-atspi:blocked".to_string(),
                state_hash: fingerprint_hex(err.as_bytes()),
                summary: format!("mode=blocked error={err}"),
            },
        }
    }

    fn execute(&mut self, action: &ComputerAction) -> Result<ActionVerification, String> {
        let before = self.snapshot_anchor_checked()?.state_hash;
        self.action_count = self.action_count.saturating_add(1);

        if action.name == "region_click" || action.target.starts_with("region:") {
            let region = Self::parse_region_target(&action.target)
                .ok_or_else(|| format!("invalid region target '{}'", action.target))?;
            self.validate_region(&region)?;
            self.backend.perform_region_action(&region, action)?;
        } else {
            self.backend.perform_semantic_action(action)?;
        }

        let after = self.snapshot_anchor_checked()?.state_hash;
        let state_changed = after != before;
        let is_read = !action.risk_tier.is_mutating();
        let matched_expected = match &action.expected_state_hash {
            Some(exp) => &after == exp,
            None => is_read || state_changed,
        };
        let error = if matched_expected { 0.05 } else { 0.80 };

        Ok(ActionVerification {
            before_hash: before,
            after_hash: after,
            state_changed,
            matched_expected,
            error,
            sensor_confidence: 0.97,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::computer_use::{DualBrainRunner, FileKillSwitch};
    use crate::dual_brain::{
        ActionRiskTier, DualBrainConfig, DualBrainRouter, FastActor, FastProposal, RouteDecision,
        SlowPlan, SlowPlanner,
    };
    use crate::l0::{AttributionTrackerConfig, HealthRegime};

    fn sample_window_with_nodes() -> AtSpiWindowTree {
        AtSpiWindowTree {
            window_id: "win-42".to_string(),
            app_name: "org.gnome.Nautilus".to_string(),
            window_title: "Documents".to_string(),
            window_bounds: WindowRegion::new(100, 100, 800, 600),
            nodes: vec![
                AtSpiNode {
                    node_id: "btn:archive".to_string(),
                    role: "push-button".to_string(),
                    name: "Archive".to_string(),
                    bounds: WindowRegion::new(120, 140, 90, 32),
                    enabled: true,
                    focused: false,
                    value: None,
                },
                AtSpiNode {
                    node_id: "input:folder".to_string(),
                    role: "text".to_string(),
                    name: "Folder Name".to_string(),
                    bounds: WindowRegion::new(220, 140, 200, 32),
                    enabled: true,
                    focused: false,
                    value: Some(String::new()),
                },
            ],
        }
    }

    #[test]
    fn atspi_semantic_tree_executes_without_vision_fallback() {
        let mut backend = InMemoryAtSpiBackend::new(sample_window_with_nodes());
        backend.add_button_transition("btn:archive", "Documents - Archived");
        let mut target = UbuntuDesktopTarget::new(
            backend,
            InMemoryVisionFallback::default(),
            Some(WindowRegion::new(120, 140, 200, 200)),
        );

        let anchor = target.snapshot_anchor();
        assert!(anchor.summary.contains("mode=at_spi"));
        assert_eq!(target.vision_fallback_calls(), 0);
        assert_eq!(target.atspi_snapshots(), 1);

        let ver = target
            .execute(&ComputerAction {
                name: "click".to_string(),
                target: "btn:archive".to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            })
            .expect("semantic click");
        assert!(ver.state_changed);
        assert!(ver.matched_expected);
        assert_eq!(target.vision_fallback_calls(), 0);
    }

    #[test]
    fn empty_atspi_tree_uses_bounded_window_region_fallback() {
        let canvas_window = AtSpiWindowTree {
            window_id: "win-canvas".to_string(),
            app_name: "org.inkscape.Inkscape".to_string(),
            window_title: "Canvas".to_string(),
            window_bounds: WindowRegion::new(50, 50, 1000, 700),
            nodes: Vec::new(),
        };
        let mut target = UbuntuDesktopTarget::new(
            InMemoryAtSpiBackend::new(canvas_window),
            InMemoryVisionFallback::default(),
            Some(WindowRegion::new(100, 100, 300, 200)),
        );

        let anchor = target.snapshot_anchor();
        assert!(anchor.summary.contains("mode=window_region_fallback"));
        assert_eq!(target.vision_fallback_calls(), 1);

        let ver = target
            .execute(&ComputerAction {
                name: "region_click".to_string(),
                target: "region:150,150,40,40".to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            })
            .expect("bounded region click");
        assert!(ver.state_changed);
        assert!(ver.matched_expected);
    }

    #[test]
    fn out_of_window_or_fullscreen_region_scan_is_rejected_fail_closed() {
        let canvas_window = AtSpiWindowTree {
            window_id: "win-canvas".to_string(),
            app_name: "org.inkscape.Inkscape".to_string(),
            window_title: "Canvas".to_string(),
            window_bounds: WindowRegion::new(100, 100, 640, 480),
            nodes: Vec::new(),
        };
        // Fullscreen region (0, 0, 1920, 1080) exceeds window bounds (100, 100, 640, 480).
        let mut target = UbuntuDesktopTarget::new(
            InMemoryAtSpiBackend::new(canvas_window),
            InMemoryVisionFallback::default(),
            Some(WindowRegion::new(0, 0, 1920, 1080)),
        );

        let anchor = target.snapshot_anchor();
        assert!(anchor.summary.contains("mode=blocked"));
        assert_eq!(target.vision_fallback_calls(), 0);

        let err = target
            .execute(&ComputerAction {
                name: "region_click".to_string(),
                target: "region:0,0,1920,1080".to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            })
            .expect_err("fullscreen blind scan must fail closed");
        assert!(err.contains("fullscreen blind scan is forbidden"));
    }

    struct StalledFastActor;
    impl FastActor for StalledFastActor {
        fn propose(&mut self, _anchor: &ScreenAnchor, _goal: &str) -> FastProposal {
            FastProposal {
                action: ComputerAction {
                    name: "click".to_string(),
                    target: "btn:archive".to_string(),
                    risk_tier: ActionRiskTier::ClickSafe,
                    expected_state_hash: None,
                    approval_token: None,
                },
                confidence: 0.92,
                rationale: "click archive button".to_string(),
            }
        }
    }

    struct RecoverySlowPlanner;
    impl SlowPlanner for RecoverySlowPlanner {
        fn plan_recovery(
            &mut self,
            _anchor: &ScreenAnchor,
            _goal: &str,
            _reason: &str,
            _wall_hits: &[String],
        ) -> SlowPlan {
            SlowPlan {
                action: ComputerAction {
                    name: "read_atspi".to_string(),
                    target: "win-42".to_string(),
                    risk_tier: ActionRiskTier::Read,
                    expected_state_hash: None,
                    approval_token: None,
                },
                calibration_note: "re-read accessibility tree after stall".to_string(),
                verified: true,
            }
        }
    }

    #[test]
    fn repeated_noop_atspi_actions_trigger_not_shan_and_slow_escalation() {
        let mut backend = InMemoryAtSpiBackend::new(sample_window_with_nodes());
        backend.set_stalled_mode(true);
        let target = UbuntuDesktopTarget::new(backend, InMemoryVisionFallback::default(), None);

        let cfg = DualBrainConfig {
            fast_confidence_threshold: 0.75,
            require_state_change_for_mutating: true,
            attribution: AttributionTrackerConfig {
                enter_not_shan_streak: 2,
                ..AttributionTrackerConfig::default()
            },
        };
        let mut runner = DualBrainRunner::new(
            DualBrainRouter::new(cfg),
            StalledFastActor,
            RecoverySlowPlanner,
            target,
            FileKillSwitch::default(),
            None,
        )
        .expect("runner");

        // Two consecutive no-op mutating steps push the router into NotShan.
        let _ = runner.step("archive document");
        let _ = runner.step("archive document");
        assert_eq!(runner.router().regime(), HealthRegime::NotShan);

        // Next step escalates to SlowPlanner and completes recovery.
        let third = runner.step("archive document");
        assert!(matches!(third.decision, RouteDecision::ExecuteSlow { .. }));
        assert_eq!(runner.router().stats().slow_escalations, 1);
    }
}
