use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::providers::{
    extract_json_object, normalize_action_target, FastActorJsonPayload, SlowPlannerJsonPayload,
};
use super::storage::current_epoch_secs;
use super::*;
use crate::dual_brain::{
    ActionRiskTier, ActionVerification, ActorTier, AlayaMacroStore, ComputerAction,
    DualBrainConfig, DualBrainRouter, FastActor, FastProposal, RouteDecision, ScreenAnchor,
    SlowPlan, SlowPlanner,
};
use crate::l0::{AttributionTrackerConfig, HealthRegime};
use crate::runtime::{ModelProvider, ModelRequest};

struct NaiveFastActor {
    target: String,
    risk: ActionRiskTier,
}

impl FastActor for NaiveFastActor {
    fn propose(&mut self, _anchor: &ScreenAnchor, _goal: &str) -> FastProposal {
        FastProposal {
            action: ComputerAction {
                name: "click".to_string(),
                target: self.target.clone(),
                risk_tier: self.risk,
                expected_state_hash: None,
                approval_token: None,
            },
            confidence: 0.92,
            rationale: "direct click".to_string(),
        }
    }
}

struct ModalSlowPlanner;

impl SlowPlanner for ModalSlowPlanner {
    fn plan_recovery(
        &mut self,
        anchor: &ScreenAnchor,
        _goal: &str,
        _reason: &str,
        _wall_hits: &[String],
    ) -> SlowPlan {
        let target = if anchor.summary.contains("modal_dismiss=#close-modal") {
            "#close-modal"
        } else {
            "#submit"
        };
        SlowPlan {
            action: ComputerAction {
                name: "click".to_string(),
                target: target.to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            },
            calibration_note: "dismissed blocking modal and resumed".to_string(),
            verified: true,
        }
    }
}

#[test]
fn dom_target_fast_path_and_slow_modal_recovery_promote_to_shan_again() {
    let trace_path =
        std::env::temp_dir().join(format!("omega_cu_trace_{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&trace_path);

    let mut dom = StructuredDomTarget::new("app.local", "/form");
    dom.add_clickable("#submit", "/done");
    dom.set_blocking_modal("#close-modal");

    let router = DualBrainRouter::new(DualBrainConfig {
        fast_confidence_threshold: 0.75,
        require_state_change_for_mutating: true,
        attribution: AttributionTrackerConfig {
            enter_not_shan_streak: 2,
            recover_shan_streak: 2,
            ..AttributionTrackerConfig::default()
        },
    });

    let mut runner = DualBrainRunner::new(
        router,
        NaiveFastActor {
            target: "#submit".to_string(),
            risk: ActionRiskTier::ClickSafe,
        },
        ModalSlowPlanner,
        dom,
        FileKillSwitch::default(),
        Some(&trace_path),
    )
    .expect("runner");

    // Steps 1 & 2: FastActor clicks blocked #submit twice -> trips NotShan
    let o1 = runner.step("submit form");
    assert_eq!(o1.trace.actor_tier, ActorTier::Fast);
    let o2 = runner.step("submit form");
    assert_eq!(o2.trace.regime, HealthRegime::NotShan);

    // Step 3: NotShan escalates to SlowPlanner, which dismisses #close-modal (good_streak=1)
    let o3 = runner.step("submit form");
    assert_eq!(o3.trace.actor_tier, ActorTier::Slow);
    assert_eq!(o3.trace.decision, "execute_slow");

    // Step 4: SlowPlanner clicks #submit -> transitions to /done, promotes ShanAgain!
    let o4 = runner.step("submit form");
    assert_eq!(o4.trace.regime, HealthRegime::ShanAgain);
    assert_eq!(o4.trace.witness_cycle_id, Some(1));
    assert_eq!(runner.target().route(), "/done");
    assert_eq!(runner.router().witness_history().len(), 1);

    // Verify JSONL trace file has 4 valid lines
    let lines: Vec<String> = std::fs::read_to_string(&trace_path)
        .expect("read trace")
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(lines.len(), 4);
    let last: ComputerUseStepTrace = serde_json::from_str(&lines[3]).expect("parse jsonl");
    assert_eq!(last.regime, HealthRegime::ShanAgain);
    assert_eq!(last.witness_cycle_id, Some(1));

    let _ = std::fs::remove_file(&trace_path);
}

#[test]
fn file_kill_switch_halts_runner_before_executing_any_action() {
    let halt_path = std::env::temp_dir().join(format!("omega_cu_halt_{}.flag", std::process::id()));
    std::fs::write(&halt_path, "emergency_stop_by_operator\n").expect("write halt");

    let dom = StructuredDomTarget::new("app.local", "/home");
    let mut runner = DualBrainRunner::new(
        DualBrainRouter::default(),
        NaiveFastActor {
            target: "#go".to_string(),
            risk: ActionRiskTier::ClickSafe,
        },
        ModalSlowPlanner,
        dom,
        FileKillSwitch::new(Some(halt_path.clone())),
        None,
    )
    .expect("runner");

    let out = runner.step("click go");
    assert!(matches!(out.decision, RouteDecision::Halted { .. }));
    assert_eq!(runner.target().action_count(), 0);
    assert_eq!(out.trace.decision, "halted");

    let _ = std::fs::remove_file(&halt_path);
}

#[test]
fn destructive_action_never_reaches_target_without_approval_token() {
    let dom = StructuredDomTarget::new("app.local", "/settings");
    let mut runner = DualBrainRunner::new(
        DualBrainRouter::default(),
        NaiveFastActor {
            target: "#delete-account".to_string(),
            risk: ActionRiskTier::Destructive,
        },
        ModalSlowPlanner,
        dom,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner");

    let out = runner.step("delete account");
    assert!(matches!(
        out.decision,
        RouteDecision::RequireApproval { .. }
    ));
    assert_eq!(runner.target().action_count(), 0);
    assert_eq!(out.trace.decision, "require_approval");
}

#[test]
fn allowlisted_cli_target_runs_safe_command_and_blocks_unlisted_binary() {
    let mut cli = AllowlistedCliTarget::new(vec!["echo".to_string()], std::env::temp_dir());
    let safe = ComputerAction {
        name: "cli".to_string(),
        target: "echo omega_ok".to_string(),
        risk_tier: ActionRiskTier::Read,
        expected_state_hash: None,
        approval_token: None,
    };
    let ver = cli.execute(&safe).expect("echo allowed");
    assert!(ver.matched_expected);
    assert!(ver.state_changed);

    let unlisted = ComputerAction {
        name: "cli".to_string(),
        target: "rm -rf /tmp/never".to_string(),
        risk_tier: ActionRiskTier::Destructive,
        expected_state_hash: None,
        approval_token: None,
    };
    assert!(cli.execute(&unlisted).is_err());

    let metachar = ComputerAction {
        name: "cli".to_string(),
        target: "echo hi; uname".to_string(),
        risk_tier: ActionRiskTier::Read,
        expected_state_hash: None,
        approval_token: None,
    };
    assert!(cli.execute(&metachar).is_err());

    let corrupted = ComputerAction {
        name: "cli".to_string(),
        target: "echo scripts/[invalid URL]".to_string(),
        risk_tier: ActionRiskTier::Read,
        expected_state_hash: None,
        approval_token: None,
    };
    let err = cli
        .execute(&corrupted)
        .expect_err("corrupted CLI payload must fail closed");
    assert!(err.contains("[invalid url]"));

    let mut strict_cli = AllowlistedCliTarget::new(vec!["echo".to_string()], std::env::temp_dir())
        .with_verify_local_paths(true);
    let missing_path = ComputerAction {
        name: "cli".to_string(),
        target: "echo ./definitely_missing_omega_file_12345.py".to_string(),
        risk_tier: ActionRiskTier::Read,
        expected_state_hash: None,
        approval_token: None,
    };
    let err = strict_cli
        .execute(&missing_path)
        .expect_err("missing local path must fail closed when verify_local_paths is enabled");
    assert!(err.contains("does not exist"));
}

struct ScriptedProvider {
    name: &'static str,
    replies: std::sync::Mutex<std::collections::VecDeque<(String, u64)>>,
}

impl ScriptedProvider {
    fn new(name: &'static str, replies: Vec<(&str, u64)>) -> Self {
        Self {
            name,
            replies: std::sync::Mutex::new(
                replies
                    .into_iter()
                    .map(|(s, t)| (s.to_string(), t))
                    .collect(),
            ),
        }
    }
}

impl ModelProvider for ScriptedProvider {
    fn provider_name(&self) -> &str {
        self.name
    }

    fn complete(
        &self,
        _request: &ModelRequest,
    ) -> crate::error::Result<crate::runtime::ModelResponse> {
        let (content, tokens_used) = self
            .replies
            .lock()
            .expect("lock")
            .pop_front()
            .unwrap_or_else(|| ("{}".to_string(), 10));
        Ok(crate::runtime::ModelResponse {
            content: Some(content),
            tool_calls: Vec::new(),
            tokens_used,
        })
    }
}

#[test]
fn provider_fast_actor_and_slow_planner_run_full_escalation_and_cost_accounting() {
    let mut dom = StructuredDomTarget::new("app.local", "/form");
    dom.add_clickable("#submit", "/done");
    dom.add_clickable("#next", "/final");
    dom.set_blocking_modal("#close-modal");

    let fast_provider = ScriptedProvider::new(
        "ollama-local",
        vec![
            (
                r##"{"name":"click","target":"#submit","risk_tier":"click_safe","confidence":0.95,"rationale":"submit"}"##,
                120,
            ),
            (
                r##"{"name":"click","target":"#submit","risk_tier":"click_safe","confidence":0.95,"rationale":"retry"}"##,
                120,
            ),
            (
                r##"{"name":"click","target":"#submit","risk_tier":"click_safe","confidence":0.95,"rationale":"blocked"}"##,
                100,
            ),
            (
                r##"{"name":"click","target":"#submit","risk_tier":"click_safe","confidence":0.95,"rationale":"blocked2"}"##,
                100,
            ),
            (
                r##"{"name":"click","target":"#next","risk_tier":"click_safe","confidence":0.96,"rationale":"post-witness"}"##,
                90,
            ),
        ],
    );
    let slow_provider = ScriptedProvider::new(
        "cloud-frontier",
        vec![
            (
                r##"{"name":"click","target":"#close-modal","risk_tier":"click_safe","calibration_note":"closed modal","verified":true}"##,
                800,
            ),
            (
                r##"{"name":"click","target":"#submit","risk_tier":"click_safe","calibration_note":"submitted","verified":true}"##,
                700,
            ),
        ],
    );

    let router = DualBrainRouter::new(DualBrainConfig {
        fast_confidence_threshold: 0.75,
        require_state_change_for_mutating: true,
        attribution: AttributionTrackerConfig {
            enter_not_shan_streak: 2,
            recover_shan_streak: 2,
            ..AttributionTrackerConfig::default()
        },
    });

    let mut runner = DualBrainRunner::new(
        router,
        ProviderFastActor::new(fast_provider, Some("qwen2.5:3b".to_string())),
        ProviderSlowPlanner::new(slow_provider, Some("frontier-v1".to_string())),
        dom,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner")
    .with_cost_model(DualBrainCostModel {
        fast_usd_per_million_tokens: 0.0,
        slow_usd_per_million_tokens: 10.0,
    });

    runner.step("submit form");
    runner.step("submit form");
    assert_eq!(runner.router().regime(), HealthRegime::NotShan);

    runner.step("submit form");
    let o4 = runner.step("submit form");
    assert_eq!(o4.trace.regime, HealthRegime::ShanAgain);

    let o5 = runner.step("go next");
    assert_eq!(o5.trace.actor_tier, ActorTier::Fast);
    assert_eq!(runner.target().route(), "/final");

    let fast_tok = runner.fast_actor().total_tokens_used();
    let slow_tok = runner.slow_planner().total_tokens_used();
    assert_eq!(fast_tok, 530);
    assert_eq!(slow_tok, 1500);

    let prom = runner.to_prometheus_text(fast_tok, slow_tok);
    assert!(prom.contains("omega_dual_brain_fast_steps_total 3"));
    assert!(prom.contains("omega_dual_brain_slow_escalations_total 2"));
    assert!(prom.contains("omega_dual_brain_estimated_cost_usd 0.015000"));
    assert!(prom.contains("omega_dual_brain_shan_again_hit_ratio 0.333333"));
}

#[test]
fn provider_fast_actor_malformed_json_fails_closed_to_slow_escalation() {
    let mut dom = StructuredDomTarget::new("app.local", "/home");
    dom.add_clickable("#safe", "/ok");

    let fast_provider = ScriptedProvider::new("ollama-local", vec![("not valid json!", 50)]);
    let slow_provider = ScriptedProvider::new(
        "cloud-frontier",
        vec![(
            r##"{"name":"click","target":"#safe","risk_tier":"click_safe","calibration_note":"fallback","verified":true}"##,
            400,
        )],
    );

    let mut runner = DualBrainRunner::new(
        DualBrainRouter::default(),
        ProviderFastActor::new(fast_provider, None),
        ProviderSlowPlanner::new(slow_provider, None),
        dom,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner");

    let out = runner.step("go ok");
    assert_eq!(out.trace.actor_tier, ActorTier::Slow);
    assert_eq!(out.trace.decision, "execute_slow");
    assert_eq!(runner.target().route(), "/ok");
}

#[test]
fn alaya_macro_distills_from_witness_and_replays_with_zero_slow_calls() {
    let make_dom = || {
        let mut dom = StructuredDomTarget::new("app.local", "/form");
        dom.add_clickable("#submit", "/done");
        dom.set_blocking_modal("#close-modal");
        dom
    };

    let make_router = || {
        DualBrainRouter::new(DualBrainConfig {
            fast_confidence_threshold: 0.75,
            require_state_change_for_mutating: true,
            attribution: AttributionTrackerConfig {
                enter_not_shan_streak: 2,
                recover_shan_streak: 2,
                ..AttributionTrackerConfig::default()
            },
        })
    };

    // Run 1: FastActor hits modal -> NotShan -> SlowPlanner solves -> ShanAgain distills Alaya macro
    let mut runner1 = DualBrainRunner::new(
        make_router(),
        NaiveFastActor {
            target: "#submit".to_string(),
            risk: ActionRiskTier::ClickSafe,
        },
        ModalSlowPlanner,
        make_dom(),
        FileKillSwitch::default(),
        None,
    )
    .expect("runner1");

    runner1.step("submit form");
    runner1.step("submit form");
    runner1.step("submit form");
    let o4 = runner1.step("submit form");
    assert_eq!(o4.trace.regime, HealthRegime::ShanAgain);
    assert_eq!(runner1.macro_store().active_len(), 1);

    // Carry distilled AlayaMacroStore into Run 2 with a fresh identical DOM
    let distilled_store = runner1.macro_store().clone();
    let mut runner2 = DualBrainRunner::new(
        make_router(),
        NaiveFastActor {
            target: "#submit".to_string(),
            risk: ActionRiskTier::ClickSafe,
        },
        ModalSlowPlanner,
        make_dom(),
        FileKillSwitch::default(),
        None,
    )
    .expect("runner2")
    .with_macro_store(distilled_store);

    assert!(!runner2.has_pending_macro_steps());
    let r1 = runner2.step("submit form");
    assert!(runner2.has_pending_macro_steps());
    let r2 = runner2.step("submit form");
    assert!(!runner2.has_pending_macro_steps());
    assert_eq!(r1.trace.decision, "execute_alaya_macro");
    assert_eq!(r2.trace.decision, "execute_alaya_macro");
    assert_eq!(runner2.target().route(), "/done");
    assert_eq!(runner2.macro_hits(), 2);
    // Zero SlowPlanner escalations on Run 2!
    assert_eq!(runner2.router().stats().slow_escalations, 0);
}

#[test]
fn stale_alaya_macro_auto_revokes_on_ui_change_and_escalates() {
    let mut dom1 = StructuredDomTarget::new("app.local", "/form");
    dom1.add_clickable("#submit", "/done");
    dom1.set_blocking_modal("#close-modal");
    let trigger_hash = dom1.snapshot_anchor().state_hash;

    // Pre-seed a macro trained for #close-modal
    let mut store = AlayaMacroStore::new();
    let receipt = crate::l0::WitnessReceipt {
        cycle_id: 1,
        anchor_hash: "done".to_string(),
        wall_hits: vec!["post_action_state_mismatch".to_string()],
        attributions: vec![],
        calibration_note: "old modal".to_string(),
        phase: HealthRegime::ShanAgain,
    };
    store
        .distill_from_witness(
            &receipt,
            "app.local",
            &trigger_hash,
            "submit form",
            vec![ComputerAction {
                name: "click".to_string(),
                target: "#outdated-selector".to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            }],
        )
        .expect("seed macro");
    assert_eq!(store.active_len(), 1);

    let mut runner = DualBrainRunner::new(
        DualBrainRouter::default(),
        NaiveFastActor {
            target: "#submit".to_string(),
            risk: ActionRiskTier::ClickSafe,
        },
        ModalSlowPlanner,
        dom1,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner")
    .with_macro_store(store);

    // Stale selector fails verification -> macro is immediately revoked!
    let out = runner.step("submit form");
    assert_eq!(out.trace.decision, "execute_alaya_macro");
    assert_eq!(runner.macro_store().active_len(), 0);
}

#[test]
fn file_alaya_macro_store_persists_across_restarts_and_rejects_tampering() {
    let path = std::env::temp_dir().join(format!("omega_alaya_macros_{}.json", std::process::id()));
    let _ = std::fs::remove_file(&path);

    // Run 1: cold runner escalates on blocking modal -> distills macro to disk.
    let mut dom1 = StructuredDomTarget::new("portal.internal", "/home");
    dom1.set_blocking_modal("#close-modal");
    let cfg = crate::dual_brain::DualBrainConfig {
        fast_confidence_threshold: 0.75,
        require_state_change_for_mutating: true,
        attribution: crate::l0::AttributionTrackerConfig {
            enter_not_shan_streak: 1,
            recover_shan_streak: 1,
            ..crate::l0::AttributionTrackerConfig::default()
        },
    };
    let mut runner1 = DualBrainRunner::new(
        DualBrainRouter::new(cfg.clone()),
        NaiveFastActor {
            target: "#open-settings".to_string(),
            risk: ActionRiskTier::ClickSafe,
        },
        ModalSlowPlanner,
        dom1,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner1")
    .with_macro_store_path(&path)
    .expect("attach macro path");

    let _ = runner1.step("open settings");
    let _ = runner1.step("open settings");
    assert_eq!(runner1.macro_store().active_len(), 1);
    assert!(path.exists());

    // Run 2 (simulated process restart): fresh runner loads macro from disk and uses 0 slow calls.
    let mut dom2 = StructuredDomTarget::new("portal.internal", "/home");
    dom2.set_blocking_modal("#close-modal");
    let mut runner2 = DualBrainRunner::new(
        DualBrainRouter::new(cfg),
        NaiveFastActor {
            target: "#open-settings".to_string(),
            risk: ActionRiskTier::ClickSafe,
        },
        ModalSlowPlanner,
        dom2,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner2")
    .with_macro_store_path(&path)
    .expect("reload macros across restart");

    assert_eq!(runner2.macro_store().active_len(), 1);
    let out = runner2.step("open settings");
    assert_eq!(out.trace.decision, "execute_alaya_macro");
    assert_eq!(runner2.router().stats().slow_escalations, 0);

    // Tamper persisted JSON to inject a Destructive step -> must fail closed on reload.
    let raw = std::fs::read_to_string(&path).expect("read persisted json");
    let tampered = raw.replace(r#""click_safe""#, r#""destructive""#);
    std::fs::write(&path, tampered).expect("write tampered json");
    let err = FileAlayaMacroStore::new(&path)
        .load()
        .expect_err("tampered destructive macro file must be rejected");
    assert!(err.contains("destructive"));

    let _ = std::fs::remove_file(&path);
}

#[test]
fn revoked_alaya_macro_stays_revoked_across_restarts() {
    let path = std::env::temp_dir().join(format!(
        "omega_alaya_revoked_persist_{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);

    let mut dom = StructuredDomTarget::new("portal.internal", "/form");
    dom.set_blocking_modal("#close-modal");
    let anchor = dom.snapshot_anchor();

    let receipt = crate::l0::WitnessReceipt {
        cycle_id: 42,
        anchor_hash: "done".to_string(),
        wall_hits: vec!["post_action_state_mismatch".to_string()],
        attributions: vec![],
        calibration_note: "dismiss modal".to_string(),
        phase: HealthRegime::ShanAgain,
    };
    let mut store = AlayaMacroStore::new();
    store
        .distill_from_witness_with_ttl(
            &receipt,
            &anchor.domain,
            &anchor.state_hash,
            "submit form",
            vec![ComputerAction {
                name: "click".to_string(),
                target: "#stale-missing-modal".to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            }],
            current_epoch_secs(),
            None,
        )
        .expect("distill");
    FileAlayaMacroStore::new(&path)
        .save(&store)
        .expect("save initial macro");

    let mut runner = DualBrainRunner::new(
        DualBrainRouter::default(),
        NaiveFastActor {
            target: "#submit".to_string(),
            risk: ActionRiskTier::ClickSafe,
        },
        ModalSlowPlanner,
        dom,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner")
    .with_macro_store_path(&path)
    .expect("attach macro store");

    // Stale selector fails verification -> macro is revoked AND persisted as revoked.
    let out = runner.step("submit form");
    assert_eq!(out.trace.decision, "execute_alaya_macro");
    assert_eq!(runner.macro_store().active_len(), 0);

    // Reload from disk after simulated restart -> revoked seed must stay revoked!
    let reloaded = FileAlayaMacroStore::new(&path)
        .load()
        .expect("reload after revoke");
    assert_eq!(reloaded.active_len(), 0);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn file_alaya_macro_store_rejects_oversized_file() {
    let path =
        std::env::temp_dir().join(format!("omega_alaya_oversized_{}.json", std::process::id()));
    let _ = std::fs::remove_file(&path);

    let oversized = vec![b' '; (MAX_ALAYA_MACRO_FILE_BYTES as usize) + 16];
    std::fs::write(&path, oversized).expect("write oversized file");
    let err = FileAlayaMacroStore::new(&path)
        .load()
        .expect_err("oversized macro file must be rejected");
    assert!(err.contains("exceeds max size"));

    let _ = std::fs::remove_file(&path);
}

#[test]
fn provider_fast_actor_parses_markdown_fenced_json_from_ollama() {
    struct FencedProvider;
    impl ModelProvider for FencedProvider {
        fn provider_name(&self) -> &str {
            "mock-ollama-fenced"
        }
        fn complete(&self, _req: &ModelRequest) -> crate::Result<crate::runtime::ModelResponse> {
            Ok(crate::runtime::ModelResponse {
                content: Some(
                    "```json\n{\"name\":\"click\",\"target\":\"#login\",\"risk_tier\":\"click_safe\",\"confidence\":0.91,\"rationale\":\"button found\"}\n```"
                        .to_string(),
                ),
                tool_calls: Vec::new(),
                tokens_used: 42,
            })
        }
    }

    let mut actor = ProviderFastActor::new(FencedProvider, Some("qwen2.5:3b".to_string()));
    let anchor = ScreenAnchor {
        domain: "example.com".to_string(),
        state_hash: "abc".to_string(),
        summary: "login page".to_string(),
    };
    let prop = actor.propose(&anchor, "click login");
    assert_eq!(prop.action.name, "click");
    assert_eq!(prop.action.target, "#login");
    assert!((prop.confidence - 0.91).abs() < 1e-6);
    assert_eq!(actor.total_tokens_used(), 42);
}

#[test]
fn fast_target_execution_errors_escalate_to_not_shan_and_slow_planner() {
    struct AlwaysErrorTarget;
    impl StructuredTarget for AlwaysErrorTarget {
        fn snapshot_anchor(&self) -> ScreenAnchor {
            ScreenAnchor {
                domain: "example.com".to_string(),
                state_hash: "h0".to_string(),
                summary: "home".to_string(),
            }
        }
        fn execute(&mut self, action: &ComputerAction) -> Result<ActionVerification, String> {
            if action.name == "read_dom" {
                return Ok(ActionVerification {
                    before_hash: "h0".to_string(),
                    after_hash: "h1".to_string(),
                    state_changed: true,
                    matched_expected: true,
                    error: 0.05,
                    sensor_confidence: 0.99,
                });
            }
            Err("disallowed domain".to_string())
        }
    }

    struct ReadRecoverySlow;
    impl SlowPlanner for ReadRecoverySlow {
        fn plan_recovery(
            &mut self,
            _anchor: &ScreenAnchor,
            _goal: &str,
            _reason: &str,
            _wall_hits: &[String],
        ) -> SlowPlan {
            SlowPlan {
                action: ComputerAction {
                    name: "read_dom".to_string(),
                    target: "body".to_string(),
                    risk_tier: ActionRiskTier::Read,
                    expected_state_hash: None,
                    approval_token: None,
                },
                calibration_note: "recover after target error".to_string(),
                verified: true,
            }
        }
    }

    let cfg = crate::dual_brain::DualBrainConfig {
        fast_confidence_threshold: 0.75,
        require_state_change_for_mutating: true,
        attribution: crate::l0::AttributionTrackerConfig {
            enter_not_shan_streak: 1,
            recover_shan_streak: 1,
            ..crate::l0::AttributionTrackerConfig::default()
        },
    };
    let mut runner = DualBrainRunner::new(
        DualBrainRouter::new(cfg),
        NaiveFastActor {
            target: "https://evil.example".to_string(),
            risk: ActionRiskTier::ClickSafe,
        },
        ReadRecoverySlow,
        AlwaysErrorTarget,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner");

    let s1 = runner.step("open page");
    assert_eq!(s1.trace.decision, "error");
    assert_eq!(runner.router().regime(), HealthRegime::NotShan);

    let s2 = runner.step("open page");
    assert_eq!(s2.trace.decision, "execute_slow");
    assert_eq!(runner.router().stats().slow_escalations, 1);
}

#[test]
fn extract_json_object_handles_preamble_fences_and_wrapped_prose() {
    let with_preamble_and_fence = "Here is a sample response, encoded in strict JSON format:\n\n```json\n{\"name\":\"navigate\",\"target\":\"https://example.com\",\"risk_tier\":\"click_safe\",\"confidence\":0.92,\"rationale\":\"open URL\"}\n```";
    let extracted = extract_json_object(with_preamble_and_fence);
    let parsed: FastActorJsonPayload =
        serde_json::from_str(extracted).expect("valid fenced JSON with preamble");
    assert_eq!(parsed.name, "navigate");
    assert_eq!(parsed.target, "https://example.com");
    assert_eq!(parsed.risk_tier, ActionRiskTier::ClickSafe);
    assert!((parsed.confidence - 0.92).abs() < 1e-9);

    let wrapped_prose = "Sure! {\"name\":\"read_dom\",\"target\":\"body\",\"risk_tier\":\"read\",\"confidence\":0.85,\"rationale\":\"inspect\"} Hope that helps!";
    let extracted_prose = extract_json_object(wrapped_prose);
    let parsed_prose: FastActorJsonPayload =
        serde_json::from_str(extracted_prose).expect("valid JSON wrapped in prose");
    assert_eq!(parsed_prose.name, "read_dom");
    assert_eq!(parsed_prose.risk_tier, ActionRiskTier::Read);

    let invalid = "Here is text:\n```json\n{\"name\":\"navigate\",\"risk_tier\":\"medium\",\"confidence\":\"75\"}\n```";
    assert!(serde_json::from_str::<FastActorJsonPayload>(extract_json_object(invalid)).is_err());
}

struct StubSlowPlanner {
    target: &'static str,
    verified: bool,
    delay: Duration,
    calls: Arc<AtomicU64>,
}

impl SlowPlanner for StubSlowPlanner {
    fn plan_recovery(
        &mut self,
        _anchor: &ScreenAnchor,
        _goal: &str,
        _reason: &str,
        _wall_hits: &[String],
    ) -> SlowPlan {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        SlowPlan {
            action: ComputerAction {
                name: "navigate".to_string(),
                target: self.target.to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            },
            calibration_note: format!("stub:{}", self.target),
            verified: self.verified,
        }
    }
}

#[test]
fn fallback_slow_planner_uses_primary_without_calling_backup_when_verified() {
    let p_calls = Arc::new(AtomicU64::new(0));
    let b_calls = Arc::new(AtomicU64::new(0));
    let mut planner = FallbackSlowPlanner::new(
        StubSlowPlanner {
            target: "https://primary.example",
            verified: true,
            delay: Duration::ZERO,
            calls: Arc::clone(&p_calls),
        },
        StubSlowPlanner {
            target: "https://backup.example",
            verified: true,
            delay: Duration::ZERO,
            calls: Arc::clone(&b_calls),
        },
    );
    let anchor = ScreenAnchor {
        domain: "example.com".to_string(),
        state_hash: "abc".to_string(),
        summary: "test".to_string(),
    };
    let plan = planner.plan_recovery(&anchor, "open", "timeout", &[]);
    assert!(plan.verified);
    assert_eq!(plan.action.target, "https://primary.example");
    assert_eq!(p_calls.load(Ordering::SeqCst), 1);
    assert_eq!(b_calls.load(Ordering::SeqCst), 0);
    assert_eq!(planner.primary_wins(), 1);
    assert_eq!(planner.backup_wins(), 0);
}

#[test]
fn fallback_slow_planner_fails_over_to_backup_when_primary_unverified() {
    let p_calls = Arc::new(AtomicU64::new(0));
    let b_calls = Arc::new(AtomicU64::new(0));
    let mut planner = FallbackSlowPlanner::new(
        StubSlowPlanner {
            target: "https://primary.example",
            verified: false,
            delay: Duration::ZERO,
            calls: Arc::clone(&p_calls),
        },
        StubSlowPlanner {
            target: "https://backup.example",
            verified: true,
            delay: Duration::ZERO,
            calls: Arc::clone(&b_calls),
        },
    );
    let anchor = ScreenAnchor {
        domain: "example.com".to_string(),
        state_hash: "abc".to_string(),
        summary: "test".to_string(),
    };
    let plan = planner.plan_recovery(&anchor, "open", "429", &[]);
    assert!(plan.verified);
    assert_eq!(plan.action.target, "https://backup.example");
    assert!(plan.calibration_note.contains("backup after primary"));
    assert_eq!(p_calls.load(Ordering::SeqCst), 1);
    assert_eq!(b_calls.load(Ordering::SeqCst), 1);
    assert_eq!(planner.primary_wins(), 0);
    assert_eq!(planner.backup_wins(), 1);
}

#[test]
fn fallback_slow_planner_hedged_race_returns_fast_backup_without_blocking_on_slow_primary() {
    let p_calls = Arc::new(AtomicU64::new(0));
    let b_calls = Arc::new(AtomicU64::new(0));
    let mut planner = FallbackSlowPlanner::new(
        StubSlowPlanner {
            target: "https://slow-primary.example",
            verified: true,
            delay: Duration::from_millis(450),
            calls: Arc::clone(&p_calls),
        },
        StubSlowPlanner {
            target: "https://fast-backup.example",
            verified: true,
            delay: Duration::ZERO,
            calls: Arc::clone(&b_calls),
        },
    )
    .with_hedge_after(Duration::from_millis(25));
    let anchor = ScreenAnchor {
        domain: "example.com".to_string(),
        state_hash: "abc".to_string(),
        summary: "test".to_string(),
    };
    let started = Instant::now();
    let plan = planner.plan_recovery(&anchor, "open", "slow", &[]);
    let elapsed = started.elapsed();
    assert!(plan.verified);
    assert_eq!(plan.action.target, "https://fast-backup.example");
    assert!(plan.calibration_note.contains("hedged backup won"));
    assert!(elapsed < Duration::from_millis(300), "elapsed={elapsed:?}");
    assert_eq!(planner.backup_wins(), 1);
}

#[test]
fn normalize_action_target_merges_separate_text_or_value_field_for_type_action() {
    assert_eq!(
        normalize_action_target(
            "type",
            "#reply-input".to_string(),
            Some("已修复请重试".to_string())
        ),
        "#reply-input=已修复请重试"
    );
    assert_eq!(
        normalize_action_target(
            "type",
            "#reply-input=already".to_string(),
            Some("ignored".to_string())
        ),
        "#reply-input=already"
    );
    let parsed: SlowPlannerJsonPayload = serde_json::from_str(
        r##"{"name":"type","target":"#reply-input","text":"hello","risk_tier":"input","verified":true}"##,
    )
    .expect("parses separate text field");
    assert_eq!(
        normalize_action_target(&parsed.name, parsed.target, parsed.text),
        "#reply-input=hello"
    );
    let parsed_val: FastActorJsonPayload = serde_json::from_str(
        r##"{"name":"type","target":"#reply-input","value":"world","confidence":0.9}"##,
    )
    .expect("parses separate value alias");
    assert_eq!(
        normalize_action_target(&parsed_val.name, parsed_val.target, parsed_val.text),
        "#reply-input=world"
    );
}

#[test]
fn consecutive_require_approval_escalates_fast_actor_to_slow_planner() {
    struct AlwaysDestructiveFast;
    impl FastActor for AlwaysDestructiveFast {
        fn propose(&mut self, _anchor: &ScreenAnchor, _goal: &str) -> FastProposal {
            FastProposal {
                action: ComputerAction {
                    name: "click".to_string(),
                    target: "a:Sign in(/login)".to_string(),
                    risk_tier: ActionRiskTier::Destructive,
                    expected_state_hash: None,
                    approval_token: None,
                },
                confidence: 0.91,
                rationale: "attempting sign in link".to_string(),
            }
        }
    }

    struct SafeBypassSlow;
    impl SlowPlanner for SafeBypassSlow {
        fn plan_recovery(
            &mut self,
            _anchor: &ScreenAnchor,
            _goal: &str,
            _drift_reason: &str,
            recent_steps: &[String],
        ) -> SlowPlan {
            assert!(
                recent_steps
                    .iter()
                    .any(|s| s.contains("blocked(require_approval)")),
                "SlowPlanner should see prior safety-gate block in recent_steps: {recent_steps:?}"
            );
            SlowPlan {
                action: ComputerAction {
                    name: "click".to_string(),
                    target: "#releases-link".to_string(),
                    risk_tier: ActionRiskTier::ClickSafe,
                    expected_state_hash: None,
                    approval_token: None,
                },
                calibration_note: "bypass login and click releases".to_string(),
                verified: true,
            }
        }
    }

    let mut target = StructuredDomTarget::new("github.com", "/repo");
    target.add_clickable("#releases-link", "/repo/releases");

    let router = DualBrainRouter::new(DualBrainConfig {
        fast_confidence_threshold: 0.75,
        require_state_change_for_mutating: true,
        attribution: AttributionTrackerConfig {
            enter_not_shan_streak: 2,
            recover_shan_streak: 2,
            ..AttributionTrackerConfig::default()
        },
    });

    let mut runner = DualBrainRunner::new(
        router,
        AlwaysDestructiveFast,
        SafeBypassSlow,
        target,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner");

    let mut escalated_to_slow = false;
    for _ in 0..5 {
        let out = runner.step("open releases");
        if out.trace.actor_tier == ActorTier::Slow && out.trace.action_target == "#releases-link" {
            escalated_to_slow = true;
            break;
        }
    }
    assert!(
        escalated_to_slow,
        "consecutive require_approval blocks must escalate from Shan to NotShan and invoke SlowPlanner"
    );
}

#[test]
fn provider_slow_planner_injects_approved_lessons_into_prompt() {
    use std::sync::{Arc, Mutex};

    struct CaptureProvider {
        seen_prompt: Arc<Mutex<String>>,
    }

    impl ModelProvider for CaptureProvider {
        fn provider_name(&self) -> &str {
            "capture-test"
        }

        fn complete(
            &self,
            request: &ModelRequest,
        ) -> crate::error::Result<crate::runtime::ModelResponse> {
            let prompt = request
                .messages
                .first()
                .map(|m| m.content.clone())
                .unwrap_or_default();
            *self.seen_prompt.lock().expect("lock") = prompt;
            Ok(crate::runtime::ModelResponse {
                content: Some(
                    r#"{"name":"click","target":"summary:Assets","risk_tier":"click_safe","calibration_note":"expand assets first","verified":true}"#
                        .to_string(),
                ),
                tool_calls: Vec::new(),
                tokens_used: 42,
            })
        }
    }

    let seen = Arc::new(Mutex::new(String::new()));
    let mut planner = ProviderSlowPlanner::new(
        CaptureProvider {
            seen_prompt: Arc::clone(&seen),
        },
        Some("test-slow".to_string()),
    )
    .with_lessons(vec![
        "[github.com] GitHub Release 页面需先展开 Assets 才能看到文件".to_string(),
        "   ".to_string(),
    ]);

    assert_eq!(planner.lessons().len(), 1);
    let anchor = ScreenAnchor {
        domain: "github.com".to_string(),
        state_hash: "abc123".to_string(),
        summary: "v4.3.0 release page".to_string(),
    };
    let plan = planner.plan_recovery(&anchor, "verify Assets", "not_shan", &[]);
    assert!(plan.verified);
    assert_eq!(plan.action.name, "click");
    let captured = seen.lock().expect("lock").clone();
    assert!(captured.contains("<approved_lessons>"));
    assert!(captured.contains("GitHub Release 页面需先展开 Assets 才能看到文件"));
}

#[test]
fn l2_defensive_mode_blocks_alaya_macro_distillation() {
    let mut dom = StructuredDomTarget::new("app.local", "/form");
    dom.add_clickable("#submit", "/done");
    dom.set_blocking_modal("#close-modal");

    let router = DualBrainRouter::new(DualBrainConfig {
        fast_confidence_threshold: 0.75,
        require_state_change_for_mutating: true,
        attribution: AttributionTrackerConfig {
            enter_not_shan_streak: 2,
            recover_shan_streak: 2,
            ..AttributionTrackerConfig::default()
        },
    });

    let mut runner = DualBrainRunner::new(
        router,
        NaiveFastActor {
            target: "#submit".to_string(),
            risk: ActionRiskTier::ClickSafe,
        },
        ModalSlowPlanner,
        dom,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner");

    // Step 1-2: enter NotShan; Step 3: SlowPlanner dismisses modal.
    runner.step("submit form");
    runner.step("submit form");
    runner.step("submit form");

    // Engage L2 defensive mode right before the ShanAgain witness step.
    runner.l2_mut().defensive_mode = true;
    assert!(runner.l2().blocks_l1_write());

    let o4 = runner.step("submit form");
    assert_eq!(o4.trace.regime, HealthRegime::ShanAgain);
    assert!(o4.trace.witness_cycle_id.is_some());
    assert!(o4.trace.l2_blocked_macro_distillation);
    assert_eq!(runner.l2_blocked_writes(), 1);
    assert_eq!(runner.macro_store().active_len(), 0);

    // Verified success in Step 4 should recover defensive_mode back to false.
    assert!(!runner.l2().defensive_mode);
    let prom = runner.to_prometheus_text(0, 0);
    assert!(prom.contains("omega_dual_brain_l2_blocked_writes_total 1"));
    assert!(prom.contains("omega_dual_brain_l2_defensive_mode 0"));
}

#[test]
fn l2_sustained_friction_engages_write_lock_and_defensive_mode() {
    let mut dom = StructuredDomTarget::new("app.local", "/form");
    dom.add_clickable("#submit", "/done");
    dom.set_blocking_modal("#close-modal");

    let router = DualBrainRouter::new(DualBrainConfig {
        fast_confidence_threshold: 0.75,
        require_state_change_for_mutating: true,
        attribution: AttributionTrackerConfig {
            enter_not_shan_streak: 2,
            recover_shan_streak: 2,
            ..AttributionTrackerConfig::default()
        },
    });

    struct BrokenSlowPlanner;
    impl SlowPlanner for BrokenSlowPlanner {
        fn plan_recovery(
            &mut self,
            _anchor: &ScreenAnchor,
            _goal: &str,
            _reason: &str,
            _recent_steps: &[String],
        ) -> SlowPlan {
            SlowPlan {
                action: ComputerAction {
                    name: "click".to_string(),
                    target: "#submit".to_string(),
                    risk_tier: ActionRiskTier::ClickSafe,
                    expected_state_hash: None,
                    approval_token: None,
                },
                calibration_note: "keeps clicking blocked submit".to_string(),
                verified: false,
            }
        }
    }

    let mut runner = DualBrainRunner::new(
        router,
        NaiveFastActor {
            target: "#submit".to_string(),
            risk: ActionRiskTier::ClickSafe,
        },
        BrokenSlowPlanner,
        dom,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner");

    // Steps 1-2: normal NotShan entry (write-lock not yet engaged).
    let o1 = runner.step("submit form");
    let o2 = runner.step("submit form");
    assert!(!o1.trace.l2_blocks_l1_write);
    assert!(!o2.trace.l2_blocks_l1_write);

    // Step 3: 3rd consecutive friction step engages L2 cooldown write-lock.
    let o3 = runner.step("submit form");
    assert!(o3.trace.l2_blocks_l1_write);
    assert!(o3.trace.l2_cooldown_remaining > 0);
    assert!(!o3.trace.l2_defensive_mode);

    // Step 4: 4th consecutive friction step escalates L2 into defensive_mode.
    let o4 = runner.step("submit form");
    assert!(o4.trace.l2_defensive_mode);
    assert!(o4.trace.l2_blocks_l1_write);
    assert!(runner.l2().defensive_mode);
}

#[test]
fn l1_shadow_mode_records_macro_candidate_without_committing() {
    let mut dom = StructuredDomTarget::new("app.local", "/form");
    dom.add_clickable("#submit", "/done");
    dom.set_blocking_modal("#close-modal");

    let router = DualBrainRouter::new(DualBrainConfig {
        fast_confidence_threshold: 0.75,
        require_state_change_for_mutating: true,
        attribution: AttributionTrackerConfig {
            enter_not_shan_streak: 2,
            recover_shan_streak: 2,
            ..AttributionTrackerConfig::default()
        },
    });

    let mut runner = DualBrainRunner::new(
        router,
        NaiveFastActor {
            target: "#submit".to_string(),
            risk: ActionRiskTier::ClickSafe,
        },
        ModalSlowPlanner,
        dom,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner")
    .with_l1_shadow_mode(true);

    assert!(runner.l1_shadow_mode());
    runner.step("submit form");
    runner.step("submit form");
    runner.step("submit form");
    let o4 = runner.step("submit form");
    assert_eq!(o4.trace.regime, HealthRegime::ShanAgain);
    assert!(o4.trace.witness_cycle_id.is_some());
    assert!(o4.trace.l1_shadow_macro_candidate);
    assert!(!o4.trace.l2_blocked_macro_distillation);
    assert_eq!(runner.macro_store().active_len(), 0);
}

#[test]
fn l1_macro_revocation_signals_l2_pending_l1_rollback_and_metrics() {
    let mut dom = StructuredDomTarget::new("app.local", "/form");
    dom.add_clickable("#submit", "/done");
    dom.set_blocking_modal("#close-modal");
    let trigger_hash = dom.snapshot_anchor().state_hash;

    let mut store = AlayaMacroStore::new();
    let receipt = crate::l0::WitnessReceipt {
        cycle_id: 1,
        anchor_hash: "done".to_string(),
        wall_hits: vec!["post_action_state_mismatch".to_string()],
        attributions: vec![],
        calibration_note: "stale modal selector".to_string(),
        phase: HealthRegime::ShanAgain,
    };
    store
        .distill_from_witness(
            &receipt,
            "app.local",
            &trigger_hash,
            "submit form",
            vec![ComputerAction {
                name: "click".to_string(),
                target: "#outdated-selector".to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            }],
        )
        .expect("seed macro");

    let mut runner = DualBrainRunner::new(
        DualBrainRouter::default(),
        NaiveFastActor {
            target: "#submit".to_string(),
            risk: ActionRiskTier::ClickSafe,
        },
        ModalSlowPlanner,
        dom,
        FileKillSwitch::default(),
        None,
    )
    .expect("runner")
    .with_macro_store(store);

    let out = runner.step("submit form");
    assert!(out.trace.l1_macro_rolled_back);
    assert_eq!(runner.l1_macro_rollbacks(), 1);
    assert_eq!(runner.macro_store().active_len(), 0);
    // L2MetaLayer observed pending_l1_rollback during observe_l2_step and incremented consecutive_l1_rollbacks!
    assert_eq!(runner.l2().consecutive_l1_rollbacks, 1);
    let prom = runner.to_prometheus_text(0, 0);
    assert!(prom.contains("omega_dual_brain_l1_macro_rollbacks_total 1"));
}
