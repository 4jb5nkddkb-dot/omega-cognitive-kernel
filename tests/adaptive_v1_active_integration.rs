use omega_cognitive_kernel::adaptive::{
    AdaptiveConfig, AdaptiveError, AdaptiveMode, AdaptiveSessionError, DurableAdaptiveSession,
    ExecutionReceipt, FeedbackOutcome, FeedbackRequest, PolicySnapshot, ProposalDecision,
    ProposalRequest, ProposalState,
};
use omega_cognitive_kernel::persist::{FileStateStore, KernelSnapshot};
use std::collections::BTreeMap;

fn baseline_params() -> BTreeMap<String, f64> {
    BTreeMap::from([
        ("temperature".into(), 0.25),
        ("max_concurrency".into(), 4.0),
    ])
}

fn baseline_policy() -> PolicySnapshot {
    PolicySnapshot::new(0, baseline_params()).unwrap()
}

#[test]
fn active_lifecycle_persists_full_snapshots_settles_and_recovers_with_monotonic_version() {
    let path = std::env::temp_dir().join(format!(
        "omega-adaptive-active-full-{}.json",
        omega_cognitive_kernel::new_uuid()
    ));
    let _ = std::fs::remove_file(&path);

    let candidate_v1 = BTreeMap::from([
        ("temperature".into(), 0.20),
        ("max_concurrency".into(), 3.0),
    ]);

    // 1. Propose v1 active snapshot and verify restart replay produces 0 extra checkpoints.
    let prop_v1 = {
        let mut session = DurableAdaptiveSession::open_active(
            Box::new(FileStateStore::new(path.clone())),
            AdaptiveConfig::default(),
            baseline_policy(),
        )
        .unwrap();
        assert!(session.active_permission_granted());
        let resp = session
            .propose(ProposalRequest {
                request_id: "req-active-1".into(),
                proposal_id: "prop-active-1".into(),
                request_digest: "digest-active-1".into(),
                requested_mode: AdaptiveMode::Active,
                candidate_params: Some(candidate_v1.clone()),
            })
            .unwrap();
        assert_eq!(resp.decision, ProposalDecision::ActiveProposal);
        assert_eq!(resp.candidate_snapshot.as_ref().unwrap().version, 1);
        resp
    };

    // 2. Reopen after restart: partial application fails closed; exact application confirms v1.
    {
        let mut session = DurableAdaptiveSession::open_active(
            Box::new(FileStateStore::new(path.clone())),
            AdaptiveConfig::default(),
            baseline_policy(),
        )
        .unwrap();
        let replay = session
            .propose(ProposalRequest {
                request_id: "req-active-1".into(),
                proposal_id: "prop-active-1".into(),
                request_digest: "digest-active-1".into(),
                requested_mode: AdaptiveMode::Active,
                candidate_params: Some(candidate_v1.clone()),
            })
            .unwrap();
        assert_eq!(replay.proposal_id, prop_v1.proposal_id);
        assert_eq!(replay.new_checkpoint_count, 0);

        let partial = BTreeMap::from([
            ("temperature".into(), 0.20),
            ("max_concurrency".into(), 4.0),
        ]);
        let mismatch = session
            .acknowledge_applied(ExecutionReceipt {
                proposal_id: "prop-active-1".into(),
                execution_id: "exec-active-1".into(),
                applied_params: partial,
            })
            .unwrap_err();
        assert_eq!(
            mismatch,
            AdaptiveSessionError::Protocol(AdaptiveError::PolicySnapshotMismatch)
        );
        assert_eq!(session.confirmed_policy().version, 0);

        let confirmed = session
            .acknowledge_applied(ExecutionReceipt {
                proposal_id: "prop-active-1".into(),
                execution_id: "exec-active-1".into(),
                applied_params: candidate_v1.clone(),
            })
            .unwrap();
        assert_eq!(confirmed.version, 1);
        assert_eq!(confirmed.params, candidate_v1);

        let fb = session
            .feedback(FeedbackRequest {
                feedback_id: "fb-active-1".into(),
                proposal_id: "prop-active-1".into(),
                execution_id: "exec-active-1".into(),
                outcome: FeedbackOutcome::Completed {
                    reward: 0.35,
                    error_delta: 0.12,
                    risk_delta: 0.05,
                },
            })
            .unwrap();
        assert_eq!(fb.state, ProposalState::Settled);
        assert!(fb.learning_applied);
    }

    // 3. Reopen after restart: recommend recovery back to baseline under strictly newer version 2.
    {
        let mut session = DurableAdaptiveSession::open_active(
            Box::new(FileStateStore::new(path.clone())),
            AdaptiveConfig::default(),
            baseline_policy(),
        )
        .unwrap();
        assert_eq!(session.confirmed_policy().version, 1);

        let rec = session.recommend_recovery(baseline_params()).unwrap();
        assert_eq!(rec.next_candidate_version, 2);

        let prop_v2 = session
            .propose(ProposalRequest {
                request_id: "req-recovery-2".into(),
                proposal_id: "prop-recovery-2".into(),
                request_digest: "digest-recovery-2".into(),
                requested_mode: AdaptiveMode::Active,
                candidate_params: Some(rec.recovery_params.clone()),
            })
            .unwrap();
        assert_eq!(prop_v2.decision, ProposalDecision::ActiveProposal);
        assert_eq!(prop_v2.candidate_snapshot.as_ref().unwrap().version, 2);

        let restored = session
            .acknowledge_applied(ExecutionReceipt {
                proposal_id: "prop-recovery-2".into(),
                execution_id: "exec-recovery-2".into(),
                applied_params: rec.recovery_params,
            })
            .unwrap();
        assert_eq!(restored.version, 2);
        assert_eq!(restored.params, baseline_params());
    }

    let _ = std::fs::remove_file(path);
}

#[test]
fn legacy_v6_snapshot_opened_with_open_active_still_refuses_active_permission() {
    let path = std::env::temp_dir().join(format!(
        "omega-adaptive-active-legacy-v6-{}.json",
        omega_cognitive_kernel::new_uuid()
    ));
    let _ = std::fs::remove_file(&path);

    let legacy = KernelSnapshot {
        version: 6,
        adaptive_state: None,
        ..Default::default()
    };
    std::fs::write(&path, serde_json::to_string_pretty(&legacy).unwrap()).unwrap();

    let mut session = DurableAdaptiveSession::open_active(
        Box::new(FileStateStore::new(path.clone())),
        AdaptiveConfig::default(),
        baseline_policy(),
    )
    .unwrap();
    assert!(!session.active_permission_granted());

    let resp = session
        .propose(ProposalRequest {
            request_id: "req-legacy-active".into(),
            proposal_id: "prop-legacy-active".into(),
            request_digest: "digest-legacy-active".into(),
            requested_mode: AdaptiveMode::Active,
            candidate_params: Some(BTreeMap::from([
                ("temperature".into(), 0.15),
                ("max_concurrency".into(), 2.0),
            ])),
        })
        .unwrap();
    assert_eq!(resp.decision, ProposalDecision::Keep);
    assert_eq!(session.confirmed_policy().version, 0);

    let _ = std::fs::remove_file(path);
}
