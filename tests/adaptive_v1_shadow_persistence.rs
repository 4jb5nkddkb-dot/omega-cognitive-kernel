use omega_cognitive_kernel::adaptive::{
    AdaptiveConfig, AdaptiveError, AdaptiveMode, AdaptiveSessionError, DurableAdaptiveSession,
    ExecutionReceipt, PolicySnapshot, ProposalDecision, ProposalRequest,
};
use omega_cognitive_kernel::error::{OmegaError, Result};
use omega_cognitive_kernel::persist::{
    FileStateStore, KernelSnapshot, MemoryStateStore, StateStore, CURRENT_SCHEMA_VERSION,
};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

fn baseline_policy() -> PolicySnapshot {
    PolicySnapshot::new(0, BTreeMap::from([("temperature".into(), 0.25)])).unwrap()
}

#[test]
fn shadow_proposal_replays_identically_across_file_restart_and_rejects_conflict() {
    let path = std::env::temp_dir().join(format!(
        "omega-adaptive-shadow-restart-{}.json",
        omega_cognitive_kernel::new_uuid()
    ));
    let _ = std::fs::remove_file(&path);
    let req = ProposalRequest {
        request_id: "00000000-0000-4000-8000-000000000501".into(),
        proposal_id: "00000000-0000-4000-8000-000000000601".into(),
        request_digest: "digest-shadow-a".into(),
        requested_mode: AdaptiveMode::Shadow,
        candidate_params: Some(BTreeMap::from([("temperature".into(), 0.20)])),
    };

    let first = {
        let mut session = DurableAdaptiveSession::open_shadow(
            Box::new(FileStateStore::new(path.clone())),
            AdaptiveConfig::default(),
            baseline_policy(),
        )
        .unwrap();
        assert_eq!(session.schema_version(), CURRENT_SCHEMA_VERSION);
        let resp = session.propose(req.clone()).unwrap();
        assert_eq!(resp.decision, ProposalDecision::ShadowProposal);
        assert_eq!(session.confirmed_params()["temperature"], 0.25);
        resp
    };

    // Reopen from disk in a fresh session and replay the same request.
    let mut reopened = DurableAdaptiveSession::open_shadow(
        Box::new(FileStateStore::new(path.clone())),
        AdaptiveConfig::default(),
        baseline_policy(),
    )
    .unwrap();
    let replayed = reopened.propose(req).unwrap();
    assert_eq!(replayed, first);
    assert_eq!(replayed.new_checkpoint_count, 0);

    // Same request_id with different digest must fail closed across restart.
    let err = reopened
        .propose(ProposalRequest {
            request_id: "00000000-0000-4000-8000-000000000501".into(),
            proposal_id: "00000000-0000-4000-8000-000000000699".into(),
            request_digest: "digest-shadow-conflict".into(),
            requested_mode: AdaptiveMode::Shadow,
            candidate_params: Some(BTreeMap::from([("temperature".into(), 0.30)])),
        })
        .unwrap_err();
    assert_eq!(
        err,
        AdaptiveSessionError::Protocol(AdaptiveError::StepIdConflict)
    );

    // Shadow proposals cannot be acknowledged as applied even after restart.
    let ack_err = reopened
        .acknowledge_applied(ExecutionReceipt {
            proposal_id: "00000000-0000-4000-8000-000000000601".into(),
            execution_id: "exec-shadow-1".into(),
            applied_params: BTreeMap::from([("temperature".into(), 0.20)]),
        })
        .unwrap_err();
    assert_eq!(
        ack_err,
        AdaptiveSessionError::Protocol(AdaptiveError::InvalidTransition)
    );
    assert_eq!(reopened.confirmed_params()["temperature"], 0.25);

    let _ = std::fs::remove_file(path);
}

#[test]
fn non_finite_input_fails_closed_without_mutating_state() {
    let mut session = DurableAdaptiveSession::open_shadow(
        Box::new(MemoryStateStore::new()),
        AdaptiveConfig::default(),
        baseline_policy(),
    )
    .unwrap();
    let rev_before = session.machine().revision();

    let err = session
        .propose(ProposalRequest {
            request_id: "req-nan-1".into(),
            proposal_id: "prop-nan-1".into(),
            request_digest: "digest-nan".into(),
            requested_mode: AdaptiveMode::Shadow,
            candidate_params: Some(BTreeMap::from([("temperature".into(), f64::NAN)])),
        })
        .unwrap_err();
    assert_eq!(
        err,
        AdaptiveSessionError::Protocol(AdaptiveError::NonFiniteInput)
    );
    assert_eq!(session.machine().revision(), rev_before);
}

#[test]
fn legacy_v6_snapshot_migrates_to_v7_without_granting_active_permission() {
    let path = std::env::temp_dir().join(format!(
        "omega-adaptive-legacy-v6-{}.json",
        omega_cognitive_kernel::new_uuid()
    ));
    let _ = std::fs::remove_file(&path);

    let legacy = KernelSnapshot {
        version: 6,
        adaptive_state: None,
        ..Default::default()
    };
    let json = serde_json::to_string_pretty(&legacy).unwrap();
    std::fs::write(&path, json).unwrap();

    let mut session = DurableAdaptiveSession::open_shadow(
        Box::new(FileStateStore::new(path.clone())),
        AdaptiveConfig {
            mode: AdaptiveMode::Active,
            ..AdaptiveConfig::default()
        },
        baseline_policy(),
    )
    .unwrap();

    assert_eq!(session.schema_version(), CURRENT_SCHEMA_VERSION);
    assert!(!session.machine().active_permission_granted());

    let resp = session
        .propose(ProposalRequest {
            request_id: "req-legacy-v6".into(),
            proposal_id: "prop-legacy-v6".into(),
            request_digest: "digest-legacy-v6".into(),
            requested_mode: AdaptiveMode::Active,
            candidate_params: Some(BTreeMap::from([("temperature".into(), 0.2)])),
        })
        .unwrap();
    assert_eq!(resp.decision, ProposalDecision::Keep);
    assert_eq!(session.confirmed_params()["temperature"], 0.25);

    let _ = std::fs::remove_file(path);
}

struct FailingStateStore {
    inner: MemoryStateStore,
    fail_saves: Arc<AtomicBool>,
}

impl StateStore for FailingStateStore {
    fn load_snapshot(&self) -> Result<Option<KernelSnapshot>> {
        self.inner.load_snapshot()
    }

    fn save_snapshot(&self, snapshot: &KernelSnapshot) -> Result<()> {
        if self.fail_saves.load(Ordering::SeqCst) {
            return Err(OmegaError::Persist("injected disk write failure".into()));
        }
        self.inner.save_snapshot(snapshot)
    }
}

#[test]
fn storage_write_failure_rolls_back_in_memory_state_fail_closed() {
    let fail_flag = Arc::new(AtomicBool::new(true));
    let store = FailingStateStore {
        inner: MemoryStateStore::new(),
        fail_saves: Arc::clone(&fail_flag),
    };

    let mut session = DurableAdaptiveSession::open_shadow(
        Box::new(store),
        AdaptiveConfig::default(),
        baseline_policy(),
    )
    .unwrap();
    let rev_before = session.machine().revision();

    let err = session
        .propose(ProposalRequest {
            request_id: "req-fail-write".into(),
            proposal_id: "prop-fail-write".into(),
            request_digest: "digest-fail-write".into(),
            requested_mode: AdaptiveMode::Shadow,
            candidate_params: Some(BTreeMap::from([("temperature".into(), 0.2)])),
        })
        .unwrap_err();
    assert!(matches!(err, AdaptiveSessionError::Storage(_)));
    assert_eq!(session.machine().revision(), rev_before);
    assert!(session
        .machine()
        .proposal_state("prop-fail-write")
        .is_none());

    // Once storage recovers, the same request succeeds cleanly.
    fail_flag.store(false, Ordering::SeqCst);
    let ok = session
        .propose(ProposalRequest {
            request_id: "req-fail-write".into(),
            proposal_id: "prop-fail-write".into(),
            request_digest: "digest-fail-write".into(),
            requested_mode: AdaptiveMode::Shadow,
            candidate_params: Some(BTreeMap::from([("temperature".into(), 0.2)])),
        })
        .unwrap();
    assert_eq!(ok.decision, ProposalDecision::ShadowProposal);
}

#[test]
fn expired_tombstone_persists_across_restart() {
    let path = std::env::temp_dir().join(format!(
        "omega-adaptive-tombstone-{}.json",
        omega_cognitive_kernel::new_uuid()
    ));
    let _ = std::fs::remove_file(&path);

    {
        let mut session = DurableAdaptiveSession::open_shadow(
            Box::new(FileStateStore::new(path.clone())),
            AdaptiveConfig::default(),
            baseline_policy(),
        )
        .unwrap();
        session.record_expired_tombstone("req-old-1").unwrap();
    }

    let mut reopened = DurableAdaptiveSession::open_shadow(
        Box::new(FileStateStore::new(path.clone())),
        AdaptiveConfig::default(),
        baseline_policy(),
    )
    .unwrap();
    let err = reopened
        .propose(ProposalRequest {
            request_id: "req-old-1".into(),
            proposal_id: "prop-old-1".into(),
            request_digest: "digest-old-1".into(),
            requested_mode: AdaptiveMode::Shadow,
            candidate_params: Some(BTreeMap::from([("temperature".into(), 0.2)])),
        })
        .unwrap_err();
    assert_eq!(err, AdaptiveSessionError::Protocol(AdaptiveError::Expired));

    let _ = std::fs::remove_file(path);
}

#[test]
fn adaptive_state_machine_bounds_proposals_feedbacks_and_tombstones() {
    use omega_cognitive_kernel::adaptive::{
        AdaptiveConfig, AdaptiveMode, AdaptiveStateMachine, ExecutionReceipt, FeedbackOutcome,
        FeedbackRequest, PolicySnapshot, ProposalRequest,
    };
    use std::collections::BTreeMap;

    let cfg = AdaptiveConfig {
        mode: AdaptiveMode::Active,
        completed_response_limit: 8,
        max_pending_active_proposals: 1,
    };
    let baseline = PolicySnapshot::new(0, BTreeMap::from([("max_concurrency".to_string(), 4.0)]))
        .expect("baseline");
    let mut sm = AdaptiveStateMachine::new(cfg, baseline).expect("state machine");

    for i in 1..=64u64 {
        let next_val = if i % 2 == 0 { 4.0 } else { 2.0 };
        let params = BTreeMap::from([("max_concurrency".to_string(), next_val)]);
        let resp = sm
            .propose(ProposalRequest {
                request_id: format!("req-{i:04}"),
                proposal_id: format!("prop-{i:04}"),
                request_digest: format!("digest-{i:04}"),
                requested_mode: AdaptiveMode::Active,
                candidate_params: Some(params.clone()),
            })
            .expect("propose");
        let pid = resp.proposal_id.expect("proposal_id");
        sm.acknowledge_applied(ExecutionReceipt {
            proposal_id: pid.clone(),
            execution_id: format!("exec-{i:04}"),
            applied_params: params,
        })
        .expect("ack");
        sm.feedback(FeedbackRequest {
            feedback_id: format!("fb-{i:04}"),
            proposal_id: pid,
            execution_id: format!("exec-{i:04}"),
            outcome: FeedbackOutcome::Completed {
                reward: 0.5,
                error_delta: 0.0,
                risk_delta: 0.0,
            },
        })
        .expect("feedback");
    }

    let persisted = sm.export_state();
    assert!(persisted.requests.len() <= 8);
    assert!(persisted.proposals.len() <= 8);
    assert!(persisted.feedbacks.len() <= 8);
    assert!(persisted.expired_tombstones.len() <= 32);
}

#[test]
fn adaptive_parameter_bounds_reject_out_of_range_and_export_prometheus() {
    use omega_cognitive_kernel::adaptive::{
        AdaptiveConfig, AdaptiveError, AdaptiveMode, AdaptiveSessionError, DurableAdaptiveSession,
        ParameterBound, PolicySnapshot, ProposalRequest,
    };
    use omega_cognitive_kernel::persist::MemoryStateStore;
    use std::collections::BTreeMap;

    let baseline = PolicySnapshot::new(0, BTreeMap::from([("max_concurrency".to_string(), 4.0)]))
        .expect("baseline");
    let mut sess = DurableAdaptiveSession::open_active(
        Box::new(MemoryStateStore::new()),
        AdaptiveConfig::default(),
        baseline,
    )
    .expect("open active");

    sess.set_parameter_bounds(BTreeMap::from([(
        "max_concurrency".to_string(),
        ParameterBound::new(1.0, 8.0, Some(2.0)).expect("valid bound"),
    )]))
    .expect("set bounds");

    let err = sess
        .propose(ProposalRequest {
            request_id: "b-req-1".to_string(),
            proposal_id: "b-prop-1".to_string(),
            request_digest: "b-d-1".to_string(),
            requested_mode: AdaptiveMode::Active,
            candidate_params: Some(BTreeMap::from([("max_concurrency".to_string(), 99.0)])),
        })
        .expect_err("must reject > max");
    assert!(matches!(
        err,
        AdaptiveSessionError::Protocol(AdaptiveError::ParameterOutOfBounds)
    ));

    let err2 = sess
        .propose(ProposalRequest {
            request_id: "b-req-2".to_string(),
            proposal_id: "b-prop-2".to_string(),
            request_digest: "b-d-2".to_string(),
            requested_mode: AdaptiveMode::Active,
            candidate_params: Some(BTreeMap::from([("max_concurrency".to_string(), 1.0)])),
        })
        .expect_err("must reject excess step delta");
    assert!(matches!(
        err2,
        AdaptiveSessionError::Protocol(AdaptiveError::ParameterOutOfBounds)
    ));

    let ok_resp = sess
        .propose(ProposalRequest {
            request_id: "b-req-3".to_string(),
            proposal_id: "b-prop-3".to_string(),
            request_digest: "b-d-3".to_string(),
            requested_mode: AdaptiveMode::Active,
            candidate_params: Some(BTreeMap::from([("max_concurrency".to_string(), 2.0)])),
        })
        .expect("in-bounds proposal succeeds");
    assert!(ok_resp.candidate_snapshot.is_some());

    let prom = sess.to_prometheus_text();
    assert!(prom.contains("omega_adaptive_confirmed_version 0"));
    assert!(prom.contains("omega_adaptive_active_permission_granted 1"));
    assert!(prom.contains("omega_adaptive_reconciliation_required 0"));
    assert!(prom.contains(r#"omega_adaptive_param{name="max_concurrency"} 4"#));
}
