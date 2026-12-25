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
