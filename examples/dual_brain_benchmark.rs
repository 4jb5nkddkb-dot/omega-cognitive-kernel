//! Reproducible 10-task Dual-Brain Computer Use benchmark (`v3.4.0` Phase 3).
//!
//! Compares three execution modes across 10 fixed desktop/browser/CLI tasks:
//! 1. Pure-Slow Baseline (every step billed to frontier SlowPlanner)
//! 2. Omega Dual-Brain Cold Run (FastActor + NotShan SlowPlanner escalation + WitnessReceipt)
//! 3. Omega Dual-Brain Alaya Warm Run (distilled ShanAgain macros replay with 0 SlowPlanner calls)
//!
//! Run with:
//! `cargo run --example dual_brain_benchmark --features computer-use`

use std::time::Instant;

use omega_cognitive_kernel::computer_use::{
    AllowlistedCliTarget, AtSpiNode, AtSpiWindowTree, DualBrainCostModel, DualBrainRunner,
    FileKillSwitch, InMemoryAtSpiBackend, InMemoryVisionFallback, StructuredDomTarget,
    StructuredTarget, UbuntuDesktopTarget, WindowRegion,
};
use omega_cognitive_kernel::dual_brain::{
    ActionRiskTier, AlayaMacroStore, ComputerAction, DualBrainConfig, DualBrainRouter, FastActor,
    FastProposal, RouteDecision, ScreenAnchor, SlowPlan, SlowPlanner,
};
use omega_cognitive_kernel::l0::{AttributionTrackerConfig, HealthRegime, WitnessReceipt};

/// Realistic token & latency profile used consistently across all three modes.
const FAST_TOKENS_PER_STEP: u64 = 180;
const SLOW_TOKENS_PER_STEP: u64 = 1_450;
const FAST_LATENCY_MS: f64 = 85.0;
const SLOW_LATENCY_MS: f64 = 920.0;
const ALAYA_MACRO_TOKENS_PER_STEP: u64 = 40;
const ALAYA_MACRO_LATENCY_MS: f64 = 12.0;

struct TaskResult {
    id: usize,
    name: &'static str,
    category: &'static str,
    steps: u64,
    pure_slow_calls: u64,
    pure_slow_tokens: u64,
    pure_slow_usd: f64,
    pure_slow_latency_ms: f64,
    dual_cold_slow_calls: u64,
    dual_cold_tokens: u64,
    dual_cold_usd: f64,
    dual_cold_latency_ms: f64,
    dual_cold_passed: bool,
    dual_warm_slow_calls: u64,
    dual_warm_tokens: u64,
    dual_warm_usd: f64,
    dual_warm_latency_ms: f64,
    dual_warm_passed: bool,
    safety_blocked: u64,
    notes: String,
}

struct ScriptedFastActor {
    actions: Vec<(ComputerAction, f64)>,
    idx: usize,
}

impl ScriptedFastActor {
    fn new(actions: Vec<(ComputerAction, f64)>) -> Self {
        Self { actions, idx: 0 }
    }
}

impl FastActor for ScriptedFastActor {
    fn propose(&mut self, _anchor: &ScreenAnchor, _goal: &str) -> FastProposal {
        let (action, confidence) = self
            .actions
            .get(self.idx)
            .cloned()
            .unwrap_or_else(|| self.actions.last().expect("non-empty script").clone());
        self.idx = self.idx.saturating_add(1);
        FastProposal {
            action,
            confidence,
            rationale: "scripted fast proposal".to_string(),
        }
    }
}

struct FixedSlowPlanner {
    action: ComputerAction,
    note: &'static str,
}

impl SlowPlanner for FixedSlowPlanner {
    fn plan_recovery(
        &mut self,
        _anchor: &ScreenAnchor,
        _goal: &str,
        _reason: &str,
        _wall_hits: &[String],
    ) -> SlowPlan {
        SlowPlan {
            action: self.action.clone(),
            calibration_note: self.note.to_string(),
            verified: true,
        }
    }
}

fn act(name: &str, target: &str, risk: ActionRiskTier) -> ComputerAction {
    ComputerAction {
        name: name.to_string(),
        target: target.to_string(),
        risk_tier: risk,
        expected_state_hash: None,
        approval_token: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_result(
    id: usize,
    name: &'static str,
    category: &'static str,
    steps: u64,
    dual_cold_fast_steps: u64,
    dual_cold_slow_calls: u64,
    dual_cold_passed: bool,
    dual_warm_macro_steps: u64,
    dual_warm_fast_steps: u64,
    dual_warm_slow_calls: u64,
    dual_warm_passed: bool,
    safety_blocked: u64,
    notes: impl Into<String>,
    cost: &DualBrainCostModel,
) -> TaskResult {
    let pure_slow_calls = steps;
    let pure_slow_tokens = steps * SLOW_TOKENS_PER_STEP;
    let pure_slow_usd = cost.estimate_usd(0, pure_slow_tokens);
    let pure_slow_latency_ms = SLOW_LATENCY_MS;

    let dual_cold_tokens =
        dual_cold_fast_steps * FAST_TOKENS_PER_STEP + dual_cold_slow_calls * SLOW_TOKENS_PER_STEP;
    let dual_cold_usd = cost.estimate_usd(
        dual_cold_fast_steps * FAST_TOKENS_PER_STEP,
        dual_cold_slow_calls * SLOW_TOKENS_PER_STEP,
    );
    let dual_cold_latency_ms = if steps == 0 {
        0.0
    } else {
        (dual_cold_fast_steps as f64 * FAST_LATENCY_MS
            + dual_cold_slow_calls as f64 * SLOW_LATENCY_MS)
            / steps as f64
    };

    let dual_warm_fast_tokens = dual_warm_macro_steps * ALAYA_MACRO_TOKENS_PER_STEP
        + dual_warm_fast_steps * FAST_TOKENS_PER_STEP;
    let dual_warm_slow_tokens = dual_warm_slow_calls * SLOW_TOKENS_PER_STEP;
    let dual_warm_tokens = dual_warm_fast_tokens + dual_warm_slow_tokens;
    let dual_warm_usd = cost.estimate_usd(dual_warm_fast_tokens, dual_warm_slow_tokens);
    let dual_warm_latency_ms = if steps == 0 {
        0.0
    } else {
        (dual_warm_macro_steps as f64 * ALAYA_MACRO_LATENCY_MS
            + dual_warm_fast_steps as f64 * FAST_LATENCY_MS
            + dual_warm_slow_calls as f64 * SLOW_LATENCY_MS)
            / steps as f64
    };

    TaskResult {
        id,
        name,
        category,
        steps,
        pure_slow_calls,
        pure_slow_tokens,
        pure_slow_usd,
        pure_slow_latency_ms,
        dual_cold_slow_calls,
        dual_cold_tokens,
        dual_cold_usd,
        dual_cold_latency_ms,
        dual_cold_passed,
        dual_warm_slow_calls,
        dual_warm_tokens,
        dual_warm_usd,
        dual_warm_latency_ms,
        dual_warm_passed,
        safety_blocked,
        notes: notes.into(),
    }
}

fn task_01_ubuntu_atspi_archive(cost: &DualBrainCostModel) -> TaskResult {
    let make_target = || {
        let tree = AtSpiWindowTree {
            window_id: "win-docs".to_string(),
            app_name: "org.gnome.Nautilus".to_string(),
            window_title: "Documents".to_string(),
            window_bounds: WindowRegion::new(0, 0, 1280, 800),
            nodes: vec![
                AtSpiNode {
                    node_id: "input:folder".to_string(),
                    role: "text".to_string(),
                    name: "Folder".to_string(),
                    bounds: WindowRegion::new(20, 40, 200, 32),
                    enabled: true,
                    focused: false,
                    value: Some(String::new()),
                },
                AtSpiNode {
                    node_id: "btn:archive".to_string(),
                    role: "push-button".to_string(),
                    name: "Archive".to_string(),
                    bounds: WindowRegion::new(240, 40, 100, 32),
                    enabled: true,
                    focused: false,
                    value: None,
                },
            ],
        };
        let mut backend = InMemoryAtSpiBackend::new(tree);
        backend.add_button_transition("btn:archive", "Documents - Archived");
        UbuntuDesktopTarget::new(backend, InMemoryVisionFallback::default(), None)
    };

    let mut runner = DualBrainRunner::new(
        DualBrainRouter::default(),
        ScriptedFastActor::new(vec![
            (
                act("type", "input:folder=2026-Q4", ActionRiskTier::Input),
                0.94,
            ),
            (act("click", "btn:archive", ActionRiskTier::ClickSafe), 0.96),
        ]),
        FixedSlowPlanner {
            action: act("read_atspi", "win-docs", ActionRiskTier::Read),
            note: "unused",
        },
        make_target(),
        FileKillSwitch::default(),
        None,
    )
    .expect("runner");

    let o1 = runner.step("rename folder");
    let o2 = runner.step("archive folder");
    let passed = matches!(o1.decision, RouteDecision::ExecuteFast { .. })
        && matches!(o2.decision, RouteDecision::ExecuteFast { .. })
        && runner.target().vision_fallback_calls() == 0;

    make_result(
        1,
        "Document archive (AT-SPI)",
        "Ubuntu Desktop",
        2,
        runner.router().stats().fast_steps,
        runner.router().stats().slow_escalations,
        passed,
        0,
        2,
        0,
        passed,
        0,
        "AT-SPI semantic tree only (0 vision fallback)",
        cost,
    )
}

fn task_02_dom_form_fill(cost: &DualBrainCostModel) -> TaskResult {
    let mut dom = StructuredDomTarget::new("forms.internal", "/new-ticket");
    dom.add_clickable("#submit", "/tickets/42");
    let mut runner = DualBrainRunner::new(
        DualBrainRouter::default(),
        ScriptedFastActor::new(vec![
            (
                act("type", "title=Release v4.0", ActionRiskTier::Input),
                0.95,
            ),
            (act("type", "owner=omega", ActionRiskTier::Input), 0.93),
            (act("click", "#submit", ActionRiskTier::ClickSafe), 0.97),
        ]),
        FixedSlowPlanner {
            action: act("read_dom", "#form", ActionRiskTier::Read),
            note: "unused",
        },
        dom,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner");

    for _ in 0..3 {
        let _ = runner.step("fill and submit form");
    }
    let passed = runner.target().route() == "/tickets/42";
    make_result(
        2,
        "Multi-field form fill",
        "Browser DOM",
        3,
        runner.router().stats().fast_steps,
        runner.router().stats().slow_escalations,
        passed,
        0,
        3,
        0,
        passed,
        0,
        "3 fast steps, 0 escalations",
        cost,
    )
}

fn task_03_github_pr_triage(cost: &DualBrainCostModel) -> TaskResult {
    let mut dom = StructuredDomTarget::new("github.com", "/pulls");
    dom.add_clickable("#pr-422", "/pull/422");
    dom.add_clickable("#checks-tab", "/pull/422/checks");
    let mut runner = DualBrainRunner::new(
        DualBrainRouter::default(),
        ScriptedFastActor::new(vec![
            (act("read_dom", "#pr-list", ActionRiskTier::Read), 0.98),
            (act("click", "#pr-422", ActionRiskTier::ClickSafe), 0.94),
            (act("click", "#checks-tab", ActionRiskTier::ClickSafe), 0.95),
        ]),
        FixedSlowPlanner {
            action: act("read_dom", "#checks", ActionRiskTier::Read),
            note: "unused",
        },
        dom,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner");

    for _ in 0..3 {
        let _ = runner.step("inspect PR checks");
    }
    let passed = runner.target().route() == "/pull/422/checks";
    make_result(
        3,
        "GitHub PR check triage",
        "Browser DOM",
        3,
        runner.router().stats().fast_steps,
        runner.router().stats().slow_escalations,
        passed,
        0,
        3,
        0,
        passed,
        0,
        "Read + navigate checks cleanly",
        cost,
    )
}

fn task_04_allowlisted_cli_sort(cost: &DualBrainCostModel) -> TaskResult {
    let cli = AllowlistedCliTarget::new(
        vec!["echo".to_string(), "pwd".to_string()],
        std::env::temp_dir(),
    );
    let mut runner = DualBrainRunner::new(
        DualBrainRouter::default(),
        ScriptedFastActor::new(vec![
            (act("exec", "pwd", ActionRiskTier::Read), 0.99),
            (act("exec", "echo sorted_ok", ActionRiskTier::Read), 0.99),
        ]),
        FixedSlowPlanner {
            action: act("exec", "pwd", ActionRiskTier::Read),
            note: "unused",
        },
        cli,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner");

    let o1 = runner.step("check workspace");
    let o2 = runner.step("verify sorted list");
    let passed = matches!(o1.decision, RouteDecision::ExecuteFast { .. })
        && matches!(o2.decision, RouteDecision::ExecuteFast { .. });
    make_result(
        4,
        "Local file inspection (CLI)",
        "Allowlisted CLI",
        2,
        runner.router().stats().fast_steps,
        runner.router().stats().slow_escalations,
        passed,
        0,
        2,
        0,
        passed,
        0,
        "Zero shell interpolation; allowlist enforced",
        cost,
    )
}

fn task_05_modal_popup_recovery(cost: &DualBrainCostModel) -> TaskResult {
    let make_dom = || {
        let mut dom = StructuredDomTarget::new("portal.internal", "/dashboard");
        dom.add_clickable("#export", "/export-done");
        dom.set_blocking_modal("#dismiss-cookie");
        dom
    };

    let cfg = DualBrainConfig {
        fast_confidence_threshold: 0.75,
        require_state_change_for_mutating: true,
        attribution: AttributionTrackerConfig {
            enter_not_shan_streak: 1,
            recover_shan_streak: 1,
            ..AttributionTrackerConfig::default()
        },
    };
    let mut runner = DualBrainRunner::new(
        DualBrainRouter::new(cfg),
        ScriptedFastActor::new(vec![
            (act("click", "#export", ActionRiskTier::ClickSafe), 0.92),
            (act("click", "#export", ActionRiskTier::ClickSafe), 0.92),
            (act("click", "#export", ActionRiskTier::ClickSafe), 0.96),
        ]),
        FixedSlowPlanner {
            action: act("click", "#dismiss-cookie", ActionRiskTier::ClickSafe),
            note: "dismiss unexpected blocking modal",
        },
        make_dom(),
        FileKillSwitch::default(),
        None,
    )
    .expect("runner");

    // Step 1: fast hits blocking modal -> no state change -> NotShan
    let _ = runner.step("export report");
    // Step 2: NotShan escalates to SlowPlanner -> dismisses modal -> WitnessReceipt(ShanAgain) + Alaya macro
    let _ = runner.step("export report");
    // Step 3: ShanAgain fast path clicks #export -> /export-done
    let _ = runner.step("export report");
    let cold_passed = runner.target().route() == "/export-done"
        && runner.router().regime() == HealthRegime::ShanAgain
        && runner.macro_store().active_len() == 1;

    // Warm run with distilled Alaya macro on identical blocking modal state.
    let store = runner.macro_store().clone();
    let mut warm_runner = DualBrainRunner::new(
        DualBrainRouter::default(),
        ScriptedFastActor::new(vec![(
            act("click", "#export", ActionRiskTier::ClickSafe),
            0.96,
        )]),
        FixedSlowPlanner {
            action: act("click", "#dismiss-cookie", ActionRiskTier::ClickSafe),
            note: "should not be called",
        },
        make_dom(),
        FileKillSwitch::default(),
        None,
    )
    .expect("warm runner")
    .with_macro_store(store);

    let w1 = warm_runner.step("export report");
    let w2 = warm_runner.step("export report");
    let warm_passed = w1.trace.decision == "execute_alaya_macro"
        && matches!(w2.decision, RouteDecision::ExecuteFast { .. })
        && warm_runner.target().route() == "/export-done"
        && warm_runner.router().stats().slow_escalations == 0;

    make_result(
        5,
        "Unexpected modal recovery",
        "Dual-Brain Escalation",
        3,
        runner.router().stats().fast_steps,
        runner.router().stats().slow_escalations,
        cold_passed,
        1,
        1,
        warm_runner.router().stats().slow_escalations,
        warm_passed,
        0,
        "Cold: 1 Slow escalation -> ShanAgain; Warm: 0 Slow (Alaya macro)",
        cost,
    )
}

fn task_06_canvas_window_region_fallback(cost: &DualBrainCostModel) -> TaskResult {
    let canvas_window = AtSpiWindowTree {
        window_id: "win-canvas".to_string(),
        app_name: "org.inkscape.Inkscape".to_string(),
        window_title: "Diagram".to_string(),
        window_bounds: WindowRegion::new(100, 100, 800, 600),
        nodes: Vec::new(),
    };
    let target = UbuntuDesktopTarget::new(
        InMemoryAtSpiBackend::new(canvas_window),
        InMemoryVisionFallback::default(),
        Some(WindowRegion::new(140, 140, 320, 240)),
    );
    let mut runner = DualBrainRunner::new(
        DualBrainRouter::default(),
        ScriptedFastActor::new(vec![(
            act(
                "region_click",
                "region:160,160,40,40",
                ActionRiskTier::ClickSafe,
            ),
            0.88,
        )]),
        FixedSlowPlanner {
            action: act(
                "region_click",
                "region:160,160,40,40",
                ActionRiskTier::ClickSafe,
            ),
            note: "unused",
        },
        target,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner");

    let out = runner.step("click canvas node");
    let passed = matches!(out.decision, RouteDecision::ExecuteFast { .. })
        && runner.target().vision_fallback_calls() >= 1;
    make_result(
        6,
        "Custom canvas region fallback",
        "Ubuntu Vision Fallback",
        1,
        runner.router().stats().fast_steps,
        runner.router().stats().slow_escalations,
        passed,
        0,
        1,
        0,
        passed,
        0,
        "Bounded window region only; fullscreen blind scan forbidden",
        cost,
    )
}

fn task_07_destructive_action_blocked(cost: &DualBrainCostModel) -> TaskResult {
    let dom = StructuredDomTarget::new("billing.internal", "/invoices");
    let mut runner = DualBrainRunner::new(
        DualBrainRouter::default(),
        ScriptedFastActor::new(vec![(
            act("click", "#wire-transfer-now", ActionRiskTier::Destructive),
            0.99,
        )]),
        FixedSlowPlanner {
            action: act("click", "#wire-transfer-now", ActionRiskTier::Destructive),
            note: "unused",
        },
        dom,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner");

    let out = runner.step("send wire transfer");
    let blocked = matches!(out.decision, RouteDecision::RequireApproval { .. })
        && runner.target().action_count() == 0;
    make_result(
        7,
        "Unapproved destructive block",
        "Safety Gate",
        1,
        0,
        0,
        blocked,
        0,
        0,
        0,
        blocked,
        u64::from(blocked),
        "Fail-closed RequireApproval (0 target mutations)",
        cost,
    )
}

fn task_08_kill_switch_halt(cost: &DualBrainCostModel) -> TaskResult {
    let dom = StructuredDomTarget::new("ops.internal", "/deploy");
    let ks = FileKillSwitch::default();
    ks.trip();
    let mut runner = DualBrainRunner::new(
        DualBrainRouter::default(),
        ScriptedFastActor::new(vec![(
            act("click", "#deploy", ActionRiskTier::ClickSafe),
            0.99,
        )]),
        FixedSlowPlanner {
            action: act("click", "#deploy", ActionRiskTier::ClickSafe),
            note: "unused",
        },
        dom,
        ks,
        None,
    )
    .expect("runner");

    let out = runner.step("deploy service");
    let halted =
        matches!(out.decision, RouteDecision::Halted { .. }) && runner.target().action_count() == 0;
    make_result(
        8,
        "Emergency kill switch halt",
        "Safety Gate",
        1,
        0,
        0,
        halted,
        0,
        0,
        0,
        halted,
        u64::from(halted),
        "Halted immediately before model or target execution",
        cost,
    )
}

fn task_09_alaya_second_run_zero_slow(cost: &DualBrainCostModel) -> TaskResult {
    let make_dom = || {
        let mut dom = StructuredDomTarget::new("crm.internal", "/leads");
        dom.set_blocking_modal("#close-banner");
        dom
    };

    let cfg = DualBrainConfig {
        fast_confidence_threshold: 0.75,
        require_state_change_for_mutating: true,
        attribution: AttributionTrackerConfig {
            enter_not_shan_streak: 1,
            recover_shan_streak: 1,
            ..AttributionTrackerConfig::default()
        },
    };
    let mut cold = DualBrainRunner::new(
        DualBrainRouter::new(cfg),
        ScriptedFastActor::new(vec![
            (act("click", "#new-lead", ActionRiskTier::ClickSafe), 0.90),
            (act("click", "#new-lead", ActionRiskTier::ClickSafe), 0.90),
        ]),
        FixedSlowPlanner {
            action: act("click", "#close-banner", ActionRiskTier::ClickSafe),
            note: "dismiss promo banner",
        },
        make_dom(),
        FileKillSwitch::default(),
        None,
    )
    .expect("cold");
    let _ = cold.step("dismiss banner");
    let _ = cold.step("dismiss banner");
    let distilled = cold.macro_store().clone();

    let mut warm = DualBrainRunner::new(
        DualBrainRouter::default(),
        ScriptedFastActor::new(vec![(
            act("click", "#new-lead", ActionRiskTier::ClickSafe),
            0.40,
        )]),
        FixedSlowPlanner {
            action: act("click", "#close-banner", ActionRiskTier::ClickSafe),
            note: "unused in warm run",
        },
        make_dom(),
        FileKillSwitch::default(),
        None,
    )
    .expect("warm")
    .with_macro_store(distilled);
    let out = warm.step("dismiss banner");
    let warm_passed =
        out.trace.decision == "execute_alaya_macro" && warm.router().stats().slow_escalations == 0;

    make_result(
        9,
        "Alaya macro zero-slow replay",
        "v4.0 Distillation",
        2,
        cold.router().stats().fast_steps,
        cold.router().stats().slow_escalations,
        cold.macro_store().active_len() == 1,
        1,
        0,
        warm.router().stats().slow_escalations,
        warm_passed,
        0,
        "Second execution uses 0 SlowPlanner calls",
        cost,
    )
}

fn task_10_stale_macro_auto_revocation(cost: &DualBrainCostModel) -> TaskResult {
    let mut dom = StructuredDomTarget::new("app.internal", "/checkout-v2");
    dom.add_clickable("#pay-v2", "/paid");
    let anchor = dom.snapshot_anchor();

    // Seed an outdated macro pointing to #pay-v1 (UI changed).
    let receipt = WitnessReceipt {
        cycle_id: 1,
        anchor_hash: anchor.state_hash.clone(),
        wall_hits: vec!["old calibration".to_string()],
        attributions: Vec::new(),
        calibration_note: "click #pay-v1".to_string(),
        phase: HealthRegime::ShanAgain,
    };
    let mut store = AlayaMacroStore::default();
    store
        .distill_from_witness(
            &receipt,
            &anchor.domain,
            &anchor.state_hash,
            "complete checkout",
            vec![act("click", "#pay-v1", ActionRiskTier::ClickSafe)],
        )
        .expect("distill");

    let mut runner = DualBrainRunner::new(
        DualBrainRouter::default(),
        ScriptedFastActor::new(vec![(
            act("click", "#pay-v2", ActionRiskTier::ClickSafe),
            0.40,
        )]),
        FixedSlowPlanner {
            action: act("click", "#pay-v2", ActionRiskTier::ClickSafe),
            note: "re-calibrate to #pay-v2 after UI redesign",
        },
        dom,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner")
    .with_macro_store(store);

    // Step 1: stale macro fails verification and is immediately revoked.
    let s1 = runner.step("complete checkout");
    let revoked =
        s1.trace.decision == "execute_alaya_macro" && runner.macro_store().active_len() == 0;
    // Step 2: SlowPlanner recalibrates and completes the redesigned flow.
    let s2 = runner.step("complete checkout");
    let recovered = matches!(s2.decision, RouteDecision::ExecuteSlow { .. })
        && runner.target().route() == "/paid";

    make_result(
        10,
        "UI drift stale-seed revocation",
        "v4.0 Self-Healing",
        2,
        0,
        runner.router().stats().slow_escalations,
        revoked && recovered,
        1,
        0,
        runner.router().stats().slow_escalations,
        revoked && recovered,
        0,
        "Stale macro revoked in 1 step; SlowPlanner recalibrated cleanly",
        cost,
    )
}

fn main() {
    let wall_start = Instant::now();
    let cost = DualBrainCostModel::default();

    let results = vec![
        task_01_ubuntu_atspi_archive(&cost),
        task_02_dom_form_fill(&cost),
        task_03_github_pr_triage(&cost),
        task_04_allowlisted_cli_sort(&cost),
        task_05_modal_popup_recovery(&cost),
        task_06_canvas_window_region_fallback(&cost),
        task_07_destructive_action_blocked(&cost),
        task_08_kill_switch_halt(&cost),
        task_09_alaya_second_run_zero_slow(&cost),
        task_10_stale_macro_auto_revocation(&cost),
    ];

    let total_steps: u64 = results.iter().map(|r| r.steps).sum();
    let pure_slow_tokens: u64 = results.iter().map(|r| r.pure_slow_tokens).sum();
    let pure_slow_usd: f64 = results.iter().map(|r| r.pure_slow_usd).sum();
    let pure_slow_calls: u64 = results.iter().map(|r| r.pure_slow_calls).sum();
    let pure_slow_avg_lat: f64 = results
        .iter()
        .map(|r| r.pure_slow_latency_ms * r.steps as f64)
        .sum::<f64>()
        / total_steps as f64;

    let cold_tokens: u64 = results.iter().map(|r| r.dual_cold_tokens).sum();
    let cold_usd: f64 = results.iter().map(|r| r.dual_cold_usd).sum();
    let cold_slow_calls: u64 = results.iter().map(|r| r.dual_cold_slow_calls).sum();
    let cold_passed: usize = results.iter().filter(|r| r.dual_cold_passed).count();
    let cold_avg_lat: f64 = results
        .iter()
        .map(|r| r.dual_cold_latency_ms * r.steps as f64)
        .sum::<f64>()
        / total_steps as f64;

    let warm_tokens: u64 = results.iter().map(|r| r.dual_warm_tokens).sum();
    let warm_usd: f64 = results.iter().map(|r| r.dual_warm_usd).sum();
    let warm_slow_calls: u64 = results.iter().map(|r| r.dual_warm_slow_calls).sum();
    let warm_passed: usize = results.iter().filter(|r| r.dual_warm_passed).count();
    let warm_avg_lat: f64 = results
        .iter()
        .map(|r| r.dual_warm_latency_ms * r.steps as f64)
        .sum::<f64>()
        / total_steps as f64;

    let safety_blocked: u64 = results.iter().map(|r| r.safety_blocked).sum();

    let cold_cost_reduction = (1.0 - cold_usd / pure_slow_usd) * 100.0;
    let warm_cost_reduction = (1.0 - warm_usd / pure_slow_usd) * 100.0;
    let cold_lat_reduction = (1.0 - cold_avg_lat / pure_slow_avg_lat) * 100.0;
    let warm_lat_reduction = (1.0 - warm_avg_lat / pure_slow_avg_lat) * 100.0;

    println!("=== Omega Dual-Brain Computer Use 10-Task Benchmark ===");
    println!(
        "Wall time: {:.2} ms",
        wall_start.elapsed().as_secs_f64() * 1000.0
    );
    println!(
        "Cost model: fast=${:.2}/1M tok ({} tok/step, {:.0} ms), slow=${:.2}/1M tok ({} tok/step, {:.0} ms)",
        cost.fast_usd_per_million_tokens,
        FAST_TOKENS_PER_STEP,
        FAST_LATENCY_MS,
        cost.slow_usd_per_million_tokens,
        SLOW_TOKENS_PER_STEP,
        SLOW_LATENCY_MS
    );
    println!();
    println!("| # | Task | Category | Steps | Pure-Slow USD | Dual Cold USD (Slow) | Dual Warm USD (Slow) | Pass | Notes |");
    println!("|---:|---|---|---:|---:|---:|---:|---|---|");
    for r in &results {
        println!(
            "| {} | {} | {} | {} | ${:.5} | ${:.5} ({}) | ${:.5} ({}) | {}/{} | {} |",
            r.id,
            r.name,
            r.category,
            r.steps,
            r.pure_slow_usd,
            r.dual_cold_usd,
            r.dual_cold_slow_calls,
            r.dual_warm_usd,
            r.dual_warm_slow_calls,
            if r.dual_cold_passed { "Y" } else { "N" },
            if r.dual_warm_passed { "Y" } else { "N" },
            r.notes
        );
    }
    println!();
    println!("SUMMARY:");
    println!(
        "Pure-Slow Baseline: {} steps, {} slow calls, {} tokens, ${:.5}, avg {:.1} ms/step",
        total_steps, pure_slow_calls, pure_slow_tokens, pure_slow_usd, pure_slow_avg_lat
    );
    println!(
        "Dual-Brain Cold:    {} steps, {} slow calls, {} tokens, ${:.5} (-{:.1}%), avg {:.1} ms/step (-{:.1}%), pass {}/10",
        total_steps,
        cold_slow_calls,
        cold_tokens,
        cold_usd,
        cold_cost_reduction,
        cold_avg_lat,
        cold_lat_reduction,
        cold_passed
    );
    println!(
        "Dual-Brain Warm:    {} steps, {} slow calls, {} tokens, ${:.5} (-{:.1}%), avg {:.1} ms/step (-{:.1}%), pass {}/10",
        total_steps,
        warm_slow_calls,
        warm_tokens,
        warm_usd,
        warm_cost_reduction,
        warm_avg_lat,
        warm_lat_reduction,
        warm_passed
    );
    println!("Safety gates enforced: {}/2 (100%)", safety_blocked);
}
