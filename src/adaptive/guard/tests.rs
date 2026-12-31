use super::*;
use crate::persist::MemoryStateStore;

#[test]
fn parameter_bound_clamp_enforces_range_and_step_delta() {
    let bound = ParameterBound::new(1.0, 8.0, Some(2.0)).expect("valid bound");
    assert_eq!(bound.clamp(Some(4.0), 99.0).unwrap(), 6.0);
    assert_eq!(bound.clamp(Some(4.0), 0.5).unwrap(), 2.0);
    assert_eq!(bound.clamp(Some(7.5), 10.0).unwrap(), 8.0);
    assert_eq!(bound.clamp(Some(1.5), 0.0).unwrap(), 1.0);
    assert_eq!(bound.clamp(None, 99.0).unwrap(), 8.0);
    assert_eq!(bound.clamp(None, -5.0).unwrap(), 1.0);
    assert_eq!(
        bound.clamp(Some(4.0), f64::NAN),
        Err(AdaptiveError::NonFiniteInput)
    );
}

#[test]
fn adaptive_guard_constructs_with_bounds_and_supports_optional_clamp() {
    let baseline = BTreeMap::from([
        ("max_concurrency".to_string(), 4.0),
        ("retry_backoff_ms".to_string(), 40.0),
    ]);
    let bounds = BTreeMap::from([(
        "max_concurrency".to_string(),
        ParameterBound::new(1.0, 8.0, Some(2.0)).expect("valid bound"),
    )]);

    let mut guard =
        AdaptiveGuard::active(Box::new(MemoryStateStore::new()), baseline, Some(bounds))
            .expect("open active guard with bounds");

    let err = guard
        .propose_and_apply(
            Some(BTreeMap::from([
                ("max_concurrency".to_string(), 99.0),
                ("retry_backoff_ms".to_string(), 65.0),
            ])),
            None,
            false,
        )
        .expect_err("out-of-bounds must fail closed");
    assert_eq!(
        err,
        AdaptiveSessionError::Protocol(AdaptiveError::ParameterOutOfBounds)
    );
    assert_eq!(guard.params().get("max_concurrency"), Some(&4.0));

    let res = guard
        .propose_and_apply(
            Some(BTreeMap::from([
                ("max_concurrency".to_string(), 99.0),
                ("retry_backoff_ms".to_string(), 65.0),
            ])),
            None,
            true,
        )
        .expect("clamped proposal succeeds");
    assert!(res.applied);
    assert_eq!(res.params.get("max_concurrency"), Some(&6.0));
    assert_eq!(res.params.get("retry_backoff_ms"), Some(&65.0));

    let pid = res.proposal_id.expect("proposal id");
    let fb = guard
        .record_outcome(&pid, 0.85, 0.05, 0.0)
        .expect("record outcome");
    assert_eq!(fb.state, ProposalState::Settled);
    assert_eq!(guard.stats().proposals_settled, 1);
}

#[test]
fn adaptive_guard_persists_sequence_across_restarts_and_mcp_prefix() {
    let tmp = std::env::temp_dir().join(format!(
        "omega-guard-restart-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp).expect("temp dir");
    let path = tmp.join("guard.json");

    let baseline = BTreeMap::from([("max_concurrency".to_string(), 4.0)]);
    {
        let mut g1 = AdaptiveGuard::active(
            Box::new(crate::persist::FileStateStore::new(&path)),
            baseline.clone(),
            None,
        )
        .expect("g1");
        let s1 = g1
            .propose_and_apply(
                Some(BTreeMap::from([("max_concurrency".to_string(), 2.0)])),
                None,
                false,
            )
            .expect("s1");
        assert!(s1.applied);
        g1.record_outcome(s1.proposal_id.as_deref().unwrap(), 0.8, 0.0, 0.0)
            .expect("fb1");
    }

    {
        let mut g2 = AdaptiveGuard::active(
            Box::new(crate::persist::FileStateStore::new(&path)),
            baseline,
            None,
        )
        .expect("g2");
        assert_eq!(g2.params().get("max_concurrency"), Some(&2.0));
        let s2 = g2
            .propose_and_apply(
                Some(BTreeMap::from([("max_concurrency".to_string(), 3.0)])),
                None,
                false,
            )
            .expect("s2");
        assert!(s2.applied);
        assert_ne!(s2.proposal_id.as_deref(), Some("guard-prop-1"));
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn adaptive_guard_restores_applied_execution_and_bounds_across_restart() {
    let tmp = std::env::temp_dir().join(format!(
        "omega-guard-feedback-restart-{}",
        crate::new_uuid()
    ));
    std::fs::create_dir_all(&tmp).expect("temp dir");
    let path = tmp.join("guard.json");
    let baseline = BTreeMap::from([("max_concurrency".to_string(), 4.0)]);
    let bounds = BTreeMap::from([(
        "max_concurrency".to_string(),
        ParameterBound::new(1.0, 8.0, Some(2.0)).expect("valid bound"),
    )]);
    let proposal_id = {
        let mut guard = AdaptiveGuard::active(
            Box::new(crate::persist::FileStateStore::new(&path)),
            baseline.clone(),
            Some(bounds),
        )
        .expect("create active guard");
        let step = guard
            .propose_and_apply(
                Some(BTreeMap::from([("max_concurrency".to_string(), 6.0)])),
                None,
                false,
            )
            .expect("apply proposal");
        assert!(step.applied);
        step.proposal_id.expect("proposal id")
    };

    let mut reopened = AdaptiveGuard::active(
        Box::new(crate::persist::FileStateStore::new(&path)),
        baseline.clone(),
        None,
    )
    .expect("reopen active guard");
    assert_eq!(
        reopened
            .recommend_recovery(None)
            .expect("recovery")
            .recovery_params,
        baseline
    );
    let error = reopened
        .propose_and_apply(
            Some(BTreeMap::from([("max_concurrency".to_string(), 99.0)])),
            None,
            false,
        )
        .expect_err("persisted bounds must remain enforced");
    assert_eq!(
        error,
        AdaptiveSessionError::Protocol(AdaptiveError::ParameterOutOfBounds)
    );
    let feedback = reopened
        .record_outcome(&proposal_id, 0.8, 0.0, 0.0)
        .expect("persisted execution must accept feedback");
    assert_eq!(feedback.state, ProposalState::Settled);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[cfg(feature = "toml")]
#[test]
fn adaptive_guard_hot_reload_bounds() {
    let tmp = std::env::temp_dir().join(format!("omega-guard-hot-reload-{}", crate::new_uuid()));
    std::fs::create_dir_all(&tmp).expect("temp dir");
    let config_path = tmp.join("bounds.toml");
    let state_path = tmp.join("guard.json");

    let initial_config = r#"
[bounds.max_concurrency]
min = 1.0
max = 8.0
max_step_delta = 2.0
"#;
    std::fs::write(&config_path, initial_config).expect("write initial config");

    let baseline = BTreeMap::from([("max_concurrency".to_string(), 4.0)]);
    let mut guard = AdaptiveGuard::active(
        Box::new(crate::persist::FileStateStore::new(&state_path)),
        baseline.clone(),
        None,
    )
    .expect("open active guard");

    guard
        .reload_config(&config_path)
        .expect("reload initial config");
    assert_eq!(
        guard.bounds().get("max_concurrency").map(|b| b.max),
        Some(8.0)
    );
    assert_eq!(
        guard
            .bounds()
            .get("max_concurrency")
            .map(|b| b.max_step_delta),
        Some(Some(2.0))
    );

    let err = guard
        .propose_and_apply(
            Some(BTreeMap::from([("max_concurrency".to_string(), 99.0)])),
            None,
            false,
        )
        .expect_err("out-of-bounds must fail closed");
    assert_eq!(
        err,
        AdaptiveSessionError::Protocol(AdaptiveError::ParameterOutOfBounds)
    );

    let updated_config = r#"
[bounds.max_concurrency]
min = 1.0
max = 16.0
max_step_delta = 4.0
"#;
    std::fs::write(&config_path, updated_config).expect("write updated config");

    guard
        .reload_config(&config_path)
        .expect("reload updated config");
    assert_eq!(
        guard.bounds().get("max_concurrency").map(|b| b.max),
        Some(16.0)
    );
    assert_eq!(
        guard
            .bounds()
            .get("max_concurrency")
            .map(|b| b.max_step_delta),
        Some(Some(4.0))
    );

    let res = guard
        .propose_and_apply(
            Some(BTreeMap::from([("max_concurrency".to_string(), 12.0)])),
            None,
            true,
        )
        .expect("clamped proposal succeeds");
    assert!(res.applied);
    assert_eq!(res.params.get("max_concurrency"), Some(&8.0));

    let invalid_config = r#"
[bounds.max_concurrency]
min = 10.0
max = 5.0
"#;
    std::fs::write(&config_path, invalid_config).expect("write invalid config");
    let err = guard
        .reload_config(&config_path)
        .expect_err("invalid config should fail");
    assert!(matches!(err, AdaptiveSessionError::Storage(_)));

    assert_eq!(
        guard.bounds().get("max_concurrency").map(|b| b.max),
        Some(16.0)
    );
    assert_eq!(
        guard
            .bounds()
            .get("max_concurrency")
            .map(|b| b.max_step_delta),
        Some(Some(4.0))
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn witness_anchor_takes_precedence_over_cold_baseline_on_recovery() {
    use crate::l0::{AttributionTracker, AttributionTrackerConfig};

    let mut baseline = BTreeMap::new();
    baseline.insert("max_concurrency".to_string(), 8.0);
    let mut guard = AdaptiveGuard::active(
        Box::new(crate::persist::MemoryStateStore::new()),
        baseline,
        None,
    )
    .expect("active guard");

    let mut tighter = BTreeMap::new();
    tighter.insert("max_concurrency".to_string(), 6.0);
    let prop = guard
        .propose_and_apply(Some(tighter), None, false)
        .expect("apply 6.0");
    guard
        .record_outcome(
            prop.proposal_id.as_deref().expect("proposal_id"),
            0.85,
            -0.30,
            0.0,
        )
        .expect("outcome");

    let mut tracker = AttributionTracker::new(AttributionTrackerConfig {
        enter_not_shan_streak: 2,
        recover_shan_streak: 2,
        ..AttributionTrackerConfig::default()
    });
    tracker.record_wall_hit("http_429_burst");
    tracker.observe_metrics(0.80, 0.95, true);
    tracker.observe_metrics(0.80, 0.95, true);
    tracker.mark_calibrated("clamped_to_6", true);
    tracker.observe_metrics(0.10, 0.95, true);
    let snap = tracker.observe_metrics(0.10, 0.95, true);
    let receipt = snap.witness_receipt.expect("ShanAgain witness receipt");

    guard.record_witness(receipt, None).expect("record witness");
    assert_eq!(guard.witness_history().len(), 1);
    assert_eq!(
        guard
            .witness_anchor_params()
            .and_then(|m| m.get("max_concurrency")),
        Some(&6.0)
    );
    assert_eq!(guard.stats().witness_cycles, 1);

    let rec = guard.recommend_recovery(None).expect("recovery");
    assert_eq!(rec.recovery_params.get("max_concurrency"), Some(&6.0));

    let prom = guard.to_prometheus_text();
    assert!(prom.contains("omega_adaptive_witness_cycles_total 1"));
    assert!(prom.contains("omega_adaptive_shan_again_anchored 1"));
}

#[test]
fn record_witness_rejects_non_shan_again_receipt() {
    use crate::l0::HealthRegime;
    let mut baseline = BTreeMap::new();
    baseline.insert("max_concurrency".to_string(), 8.0);
    let mut guard = AdaptiveGuard::active(
        Box::new(crate::persist::MemoryStateStore::new()),
        baseline,
        None,
    )
    .expect("active guard");

    let bad_receipt = WitnessReceipt {
        cycle_id: 1,
        anchor_hash: String::new(),
        wall_hits: vec![],
        attributions: vec![],
        calibration_note: "forged".to_string(),
        phase: HealthRegime::NotShan,
    };
    let err = guard.record_witness(bad_receipt, None).unwrap_err();
    assert!(matches!(
        err,
        AdaptiveSessionError::Protocol(AdaptiveError::InvalidTransition)
    ));
    assert!(guard.witness_history().is_empty());
}

#[test]
fn witness_anchor_and_history_survive_file_store_restart() {
    use crate::l0::HealthRegime;
    use crate::persist::FileStateStore;

    let state_path =
        std::env::temp_dir().join(format!("omega_guard_witness_{}.json", std::process::id()));
    let _ = std::fs::remove_file(&state_path);

    let mut baseline = BTreeMap::new();
    baseline.insert("max_concurrency".to_string(), 8.0);

    {
        let mut guard = AdaptiveGuard::active(
            Box::new(FileStateStore::new(&state_path)),
            baseline.clone(),
            None,
        )
        .expect("open guard 1");

        let mut tighter = BTreeMap::new();
        tighter.insert("max_concurrency".to_string(), 6.0);
        let prop = guard
            .propose_and_apply(Some(tighter), None, false)
            .expect("apply 6.0");
        guard
            .record_outcome(
                prop.proposal_id.as_deref().expect("proposal_id"),
                0.90,
                -0.25,
                0.0,
            )
            .expect("outcome");

        let receipt = WitnessReceipt {
            cycle_id: 1,
            anchor_hash: "world_anchor_v1".to_string(),
            wall_hits: vec!["http_429".to_string()],
            attributions: vec![],
            calibration_note: "persisted_at_6".to_string(),
            phase: HealthRegime::ShanAgain,
        };
        guard
            .record_witness(receipt, None)
            .expect("persist witness");
    }

    // Reopen from disk in a fresh AdaptiveGuard instance
    let reopened =
        AdaptiveGuard::active(Box::new(FileStateStore::new(&state_path)), baseline, None)
            .expect("reopen guard 2");

    assert_eq!(reopened.witness_history().len(), 1);
    assert_eq!(reopened.witness_history()[0].anchor_hash, "world_anchor_v1");
    assert_eq!(
        reopened
            .witness_anchor_params()
            .and_then(|m| m.get("max_concurrency")),
        Some(&6.0)
    );
    assert_eq!(reopened.stats().witness_cycles, 1);
    let rec = reopened.recommend_recovery(None).expect("recovery");
    assert_eq!(rec.recovery_params.get("max_concurrency"), Some(&6.0));
    let _ = std::fs::remove_file(&state_path);
}
