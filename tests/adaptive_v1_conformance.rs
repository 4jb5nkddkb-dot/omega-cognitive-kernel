use omega_cognitive_kernel::adaptive::{
    AdaptiveConfig, AdaptiveError, AdaptiveMode, AdaptiveStateMachine, ExecutionReceipt,
    FeedbackOutcome, FeedbackRequest, JournalRecoveryAction, JournalRecoveryInput, PolicySnapshot,
    ProposalDecision, ProposalRequest, ProposalState,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const CONFORMANCE_JSON: &str = include_str!("../docs/adaptive-v1-conformance.json");

fn parse_conformance() -> Value {
    serde_json::from_str(CONFORMANCE_JSON).expect("adaptive-v1-conformance.json must be valid JSON")
}

fn find_case<'a>(doc: &'a Value, id: &str) -> &'a Value {
    doc["cases"]
        .as_array()
        .expect("cases must be an array")
        .iter()
        .find(|case| case["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("missing conformance case: {id}"))
}

fn json_params(val: &Value) -> BTreeMap<String, f64> {
    val.as_object()
        .expect("params must be a JSON object")
        .iter()
        .map(|(k, v)| (k.clone(), v.as_f64().expect("param must be f64")))
        .collect()
}

fn active_machine_from_defaults(doc: &Value) -> AdaptiveStateMachine {
    let defaults = &doc["defaults"];
    let confirmed_version = defaults["confirmed_policy_version"].as_u64().unwrap();
    let confirmed_params = json_params(&defaults["confirmed_params"]);
    let max_pending = defaults["max_pending_active_proposals"].as_u64().unwrap() as usize;
    let config = AdaptiveConfig {
        mode: AdaptiveMode::Active,
        max_pending_active_proposals: max_pending,
        ..AdaptiveConfig::default()
    };
    AdaptiveStateMachine::new(
        config,
        PolicySnapshot::new(confirmed_version, confirmed_params).unwrap(),
    )
    .unwrap()
}

#[test]
fn conformance_fixture_metadata_and_case_inventory_are_valid() {
    let doc = parse_conformance();
    assert_eq!(doc["format"].as_str(), Some("omega-adaptive-conformance"));
    assert_eq!(doc["format_version"].as_u64(), Some(1));
    assert_eq!(doc["defaults"]["mode"].as_str(), Some("keep"));

    let cases = doc["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 12);
    let ids: BTreeSet<&str> = cases.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 12, "conformance case IDs must be unique");
}

#[test]
fn case_01_same_request_replays_original_response() {
    let doc = parse_conformance();
    let case = find_case(&doc, "same_request_replays_original_response");
    let mut machine = active_machine_from_defaults(&doc);

    let req = ProposalRequest {
        request_id: case["given"]["request_id"].as_str().unwrap().into(),
        proposal_id: case["given"]["proposal_id"].as_str().unwrap().into(),
        request_digest: case["given"]["request_digest"].as_str().unwrap().into(),
        requested_mode: AdaptiveMode::Active,
        candidate_params: Some(BTreeMap::from([("temperature".into(), 0.2)])),
    };

    let first = machine.propose(req.clone()).unwrap();
    let replay = machine.propose(req).unwrap();

    assert_eq!(first.decision, ProposalDecision::ActiveProposal);
    assert_eq!(replay.decision, ProposalDecision::ActiveProposal);
    assert_eq!(replay.proposal_id, first.proposal_id);
    assert_eq!(replay.candidate_snapshot, first.candidate_snapshot);
    assert_eq!(
        replay.new_checkpoint_count,
        case["expect"]["new_checkpoint_count"].as_u64().unwrap()
    );
    assert_eq!(
        replay.confirmed_policy_version,
        case["expect"]["confirmed_policy_version"].as_u64().unwrap()
    );
    assert_eq!(
        replay.candidate_snapshot.as_ref().unwrap().version,
        case["expect"]["candidate_version"].as_u64().unwrap()
    );
    assert_eq!(machine.checkpoint_count(), 1);
}

#[test]
fn case_02_same_request_rejects_different_payload() {
    let doc = parse_conformance();
    let case = find_case(&doc, "same_request_rejects_different_payload");
    let mut machine = active_machine_from_defaults(&doc);

    let req_id: String = case["given"]["request_id"].as_str().unwrap().into();
    let first = ProposalRequest {
        request_id: req_id.clone(),
        proposal_id: "00000000-0000-4000-8000-000000000102".into(),
        request_digest: case["given"]["original_digest"].as_str().unwrap().into(),
        requested_mode: AdaptiveMode::Active,
        candidate_params: Some(BTreeMap::from([("temperature".into(), 0.2)])),
    };
    machine.propose(first).unwrap();
    let rev_before = machine.revision();

    let conflict = ProposalRequest {
        request_id: req_id,
        proposal_id: "00000000-0000-4000-8000-000000000199".into(),
        request_digest: case["given"]["retry_digest"].as_str().unwrap().into(),
        requested_mode: AdaptiveMode::Active,
        candidate_params: Some(BTreeMap::from([("temperature".into(), 0.3)])),
    };

    let err = machine.propose(conflict).unwrap_err();
    assert_eq!(err, AdaptiveError::StepIdConflict);
    assert_eq!(machine.revision(), rev_before);
    assert_eq!(
        machine.learning_updates(),
        case["expect"]["learning_updates"].as_u64().unwrap()
    );
}

#[test]
fn case_03_shadow_cannot_be_applied() {
    let doc = parse_conformance();
    let case = find_case(&doc, "shadow_cannot_be_applied");
    let defaults = &doc["defaults"];
    let mut machine = AdaptiveStateMachine::new(
        AdaptiveConfig {
            mode: AdaptiveMode::Shadow,
            ..AdaptiveConfig::default()
        },
        PolicySnapshot::new(0, json_params(&defaults["confirmed_params"])).unwrap(),
    )
    .unwrap();

    let proposal_id: String = case["given"]["proposal_id"].as_str().unwrap().into();
    let resp = machine
        .propose(ProposalRequest {
            request_id: "req-shadow-1".into(),
            proposal_id: proposal_id.clone(),
            request_digest: "digest-shadow".into(),
            requested_mode: AdaptiveMode::Shadow,
            candidate_params: Some(BTreeMap::from([("temperature".into(), 0.2)])),
        })
        .unwrap();
    assert_eq!(resp.decision, ProposalDecision::ShadowProposal);

    let err = machine
        .acknowledge_applied(ExecutionReceipt {
            proposal_id,
            execution_id: "exec-shadow-1".into(),
            applied_params: BTreeMap::from([("temperature".into(), 0.2)]),
        })
        .unwrap_err();

    assert_eq!(err, AdaptiveError::InvalidTransition);
    assert_eq!(
        machine.confirmed_policy().version,
        case["expect"]["confirmed_policy_version"].as_u64().unwrap()
    );
    assert_eq!(
        machine.learning_updates(),
        case["expect"]["learning_updates"].as_u64().unwrap()
    );
}

#[test]
fn case_04_pending_active_blocks_next_active() {
    let doc = parse_conformance();
    let case = find_case(&doc, "pending_active_blocks_next_active");
    let mut machine = active_machine_from_defaults(&doc);

    let pending_id: String = case["given"]["pending_proposal_id"]
        .as_str()
        .unwrap()
        .into();
    machine
        .propose(ProposalRequest {
            request_id: "req-pending-1".into(),
            proposal_id: pending_id.clone(),
            request_digest: "digest-1".into(),
            requested_mode: AdaptiveMode::Active,
            candidate_params: Some(BTreeMap::from([("temperature".into(), 0.2)])),
        })
        .unwrap();

    let blocked = machine
        .propose(ProposalRequest {
            request_id: "req-pending-2".into(),
            proposal_id: "00000000-0000-4000-8000-000000000194".into(),
            request_digest: "digest-2".into(),
            requested_mode: AdaptiveMode::Active,
            candidate_params: Some(BTreeMap::from([("temperature".into(), 0.15)])),
        })
        .unwrap();

    assert_eq!(blocked.decision, ProposalDecision::KeepPending);
    assert_eq!(
        blocked.confirmed_policy_version,
        case["expect"]["confirmed_policy_version"].as_u64().unwrap()
    );
    assert_eq!(
        machine.pending_active_proposal_id(),
        Some(pending_id.as_str())
    );
}

#[test]
fn case_05_partial_application_does_not_confirm_policy() {
    let doc = parse_conformance();
    let case = find_case(&doc, "partial_application_does_not_confirm_policy");
    let mut machine = active_machine_from_defaults(&doc);

    let candidate_params = json_params(&case["given"]["candidate_params"]);
    let applied_params = json_params(&case["given"]["applied_params"]);

    machine
        .propose(ProposalRequest {
            request_id: "req-partial-1".into(),
            proposal_id: "prop-partial-1".into(),
            request_digest: "digest-partial".into(),
            requested_mode: AdaptiveMode::Active,
            candidate_params: Some(candidate_params),
        })
        .unwrap();

    let err = machine
        .acknowledge_applied(ExecutionReceipt {
            proposal_id: "prop-partial-1".into(),
            execution_id: "exec-partial-1".into(),
            applied_params,
        })
        .unwrap_err();

    assert_eq!(err, AdaptiveError::PolicySnapshotMismatch);
    assert_eq!(
        machine.confirmed_policy().version,
        case["expect"]["confirmed_policy_version"].as_u64().unwrap()
    );
    assert_eq!(
        machine.learning_updates(),
        case["expect"]["learning_updates"].as_u64().unwrap()
    );
}

#[test]
fn case_06_unknown_outcome_requires_reconciliation() {
    let doc = parse_conformance();
    let case = find_case(&doc, "unknown_outcome_requires_reconciliation");
    let mut machine = active_machine_from_defaults(&doc);

    let proposal_id: String = case["given"]["proposal_id"].as_str().unwrap().into();
    let execution_id: String = case["given"]["execution_id"].as_str().unwrap().into();
    let feedback_id: String = case["given"]["feedback_id"].as_str().unwrap().into();
    let params = BTreeMap::from([("temperature".into(), 0.2)]);

    machine
        .propose(ProposalRequest {
            request_id: "req-unk-1".into(),
            proposal_id: proposal_id.clone(),
            request_digest: "digest-unk".into(),
            requested_mode: AdaptiveMode::Active,
            candidate_params: Some(params.clone()),
        })
        .unwrap();
    machine
        .acknowledge_applied(ExecutionReceipt {
            proposal_id: proposal_id.clone(),
            execution_id: execution_id.clone(),
            applied_params: params,
        })
        .unwrap();

    let receipt = machine
        .feedback(FeedbackRequest {
            feedback_id,
            proposal_id: proposal_id.clone(),
            execution_id,
            outcome: FeedbackOutcome::Unknown,
        })
        .unwrap();

    assert_eq!(receipt.state, ProposalState::ReconciliationRequired);
    assert_eq!(
        machine.proposal_state(&proposal_id),
        Some(ProposalState::ReconciliationRequired)
    );
    assert_eq!(
        machine.learning_updates(),
        case["expect"]["learning_updates"].as_u64().unwrap()
    );

    let next = machine
        .propose(ProposalRequest {
            request_id: "req-unk-2".into(),
            proposal_id: "prop-unk-2".into(),
            request_digest: "digest-unk-2".into(),
            requested_mode: AdaptiveMode::Active,
            candidate_params: Some(BTreeMap::from([("temperature".into(), 0.15)])),
        })
        .unwrap();
    assert_eq!(next.decision, ProposalDecision::KeepPending);
}

#[test]
fn case_07_completed_feedback_is_consumed_once() {
    let doc = parse_conformance();
    let case = find_case(&doc, "completed_feedback_is_consumed_once");
    let mut machine = active_machine_from_defaults(&doc);

    let params = BTreeMap::from([("temperature".into(), 0.2)]);
    machine
        .propose(ProposalRequest {
            request_id: "req-fb-1".into(),
            proposal_id: "prop-fb-1".into(),
            request_digest: "digest-fb-1".into(),
            requested_mode: AdaptiveMode::Active,
            candidate_params: Some(params.clone()),
        })
        .unwrap();
    machine
        .acknowledge_applied(ExecutionReceipt {
            proposal_id: "prop-fb-1".into(),
            execution_id: "exec-fb-1".into(),
            applied_params: params,
        })
        .unwrap();

    let fb = FeedbackRequest {
        feedback_id: case["given"]["feedback_id"].as_str().unwrap().into(),
        proposal_id: "prop-fb-1".into(),
        execution_id: "exec-fb-1".into(),
        outcome: FeedbackOutcome::Completed {
            reward: case["given"]["reward"].as_f64().unwrap(),
            error_delta: case["given"]["error_delta"].as_f64().unwrap(),
            risk_delta: case["given"]["risk_delta"].as_f64().unwrap(),
        },
    };

    let first = machine.feedback(fb.clone()).unwrap();
    let duplicate = machine.feedback(fb).unwrap();

    assert!(first.learning_applied);
    assert!(!duplicate.learning_applied);
    assert_eq!(duplicate.feedback_id, first.feedback_id);
    assert_eq!(duplicate.state, first.state);
    assert_eq!(
        machine.learning_updates(),
        case["expect"]["learning_updates"].as_u64().unwrap()
    );
}

#[test]
fn case_08_completed_feedback_settles_and_allows_next_proposal() {
    let doc = parse_conformance();
    let case = find_case(&doc, "completed_feedback_settles_and_allows_next_proposal");
    let mut machine = active_machine_from_defaults(&doc);

    let params_v1 = BTreeMap::from([("temperature".into(), 0.2)]);
    machine
        .propose(ProposalRequest {
            request_id: "req-settle-1".into(),
            proposal_id: "prop-settle-1".into(),
            request_digest: "digest-settle-1".into(),
            requested_mode: AdaptiveMode::Active,
            candidate_params: Some(params_v1.clone()),
        })
        .unwrap();
    let confirmed = machine
        .acknowledge_applied(ExecutionReceipt {
            proposal_id: "prop-settle-1".into(),
            execution_id: "exec-settle-1".into(),
            applied_params: params_v1,
        })
        .unwrap();
    assert_eq!(
        confirmed.version,
        case["expect"]["confirmed_policy_version_after_ack"]
            .as_u64()
            .unwrap()
    );

    let fb = machine
        .feedback(FeedbackRequest {
            feedback_id: case["given"]["feedback_id"].as_str().unwrap().into(),
            proposal_id: "prop-settle-1".into(),
            execution_id: "exec-settle-1".into(),
            outcome: FeedbackOutcome::Completed {
                reward: case["given"]["reward"].as_f64().unwrap(),
                error_delta: case["given"]["error_delta"].as_f64().unwrap(),
                risk_delta: case["given"]["risk_delta"].as_f64().unwrap(),
            },
        })
        .unwrap();
    assert_eq!(fb.state, ProposalState::Settled);
    assert_eq!(
        machine.learning_updates(),
        case["expect"]["learning_updates"].as_u64().unwrap()
    );

    let next = machine
        .propose(ProposalRequest {
            request_id: "req-settle-2".into(),
            proposal_id: "prop-settle-2".into(),
            request_digest: "digest-settle-2".into(),
            requested_mode: AdaptiveMode::Active,
            candidate_params: Some(BTreeMap::from([("temperature".into(), 0.18)])),
        })
        .unwrap();
    assert_eq!(next.decision, ProposalDecision::ActiveProposal);
    assert_eq!(
        next.candidate_snapshot.as_ref().unwrap().version,
        case["expect"]["next_candidate_version"].as_u64().unwrap()
    );
}

#[test]
fn case_09_recovery_restores_old_params_with_new_version() {
    let doc = parse_conformance();
    let case = find_case(&doc, "recovery_restores_old_params_with_new_version");

    let confirmed_version = case["given"]["confirmed_policy_version"].as_u64().unwrap();
    let confirmed_params = json_params(&case["given"]["confirmed_params"]);
    let recovery_params = json_params(&case["given"]["recovery_params"]);

    let mut machine = AdaptiveStateMachine::new(
        AdaptiveConfig {
            mode: AdaptiveMode::Active,
            ..AdaptiveConfig::default()
        },
        PolicySnapshot::new(confirmed_version, confirmed_params).unwrap(),
    )
    .unwrap();

    let rec = machine.recommend_recovery(recovery_params.clone()).unwrap();
    assert_eq!(
        rec.next_candidate_version,
        case["given"]["next_candidate_version"].as_u64().unwrap()
    );

    let prop = machine
        .propose(ProposalRequest {
            request_id: "req-recovery-1".into(),
            proposal_id: "prop-recovery-1".into(),
            request_digest: "digest-recovery-1".into(),
            requested_mode: AdaptiveMode::Active,
            candidate_params: Some(rec.recovery_params.clone()),
        })
        .unwrap();
    assert_eq!(prop.decision, ProposalDecision::ActiveProposal);

    let restored = machine
        .acknowledge_applied(ExecutionReceipt {
            proposal_id: "prop-recovery-1".into(),
            execution_id: "exec-recovery-1".into(),
            applied_params: rec.recovery_params,
        })
        .unwrap();

    assert_eq!(
        restored.params,
        json_params(&case["expect"]["confirmed_params"])
    );
    assert_eq!(
        restored.version,
        case["expect"]["confirmed_policy_version"].as_u64().unwrap()
    );
    assert_eq!(
        machine.next_candidate_version(),
        case["expect"]["next_candidate_version"].as_u64().unwrap()
    );
    assert!(restored.version > confirmed_version);
}

#[test]
fn case_10_legacy_snapshot_cannot_gain_active_permission() {
    let doc = parse_conformance();
    let case = find_case(&doc, "legacy_snapshot_cannot_gain_active_permission");
    let snapshot_version = case["given"]["snapshot_version"].as_u64().unwrap() as u32;

    let mut machine = AdaptiveStateMachine::from_legacy_snapshot(
        snapshot_version,
        AdaptiveConfig {
            mode: AdaptiveMode::Active,
            ..AdaptiveConfig::default()
        },
        PolicySnapshot::new(0, json_params(&doc["defaults"]["confirmed_params"])).unwrap(),
    )
    .unwrap();

    assert_eq!(
        machine.active_permission_granted(),
        case["expect"]["active_permission_granted"]
            .as_bool()
            .unwrap()
    );

    let resp = machine
        .propose(ProposalRequest {
            request_id: "req-legacy-1".into(),
            proposal_id: "prop-legacy-1".into(),
            request_digest: "digest-legacy-1".into(),
            requested_mode: AdaptiveMode::Active,
            candidate_params: Some(BTreeMap::from([("temperature".into(), 0.2)])),
        })
        .unwrap();

    assert_eq!(resp.decision, ProposalDecision::Keep);
    assert_eq!(
        machine.learning_updates(),
        case["expect"]["learning_updates"].as_u64().unwrap()
    );
}

#[test]
fn case_11_saved_revision_requires_commit_reconciliation() {
    let doc = parse_conformance();
    let case = find_case(&doc, "saved_revision_requires_commit_reconciliation");

    let action = AdaptiveStateMachine::reconcile_journal(&JournalRecoveryInput {
        journal_prepared: case["given"]["journal"].as_str() == Some("prepared"),
        snapshot_revision: case["given"]["snapshot_revision"].as_u64().unwrap(),
        committed_marker: case["given"]["committed_marker"].as_bool().unwrap(),
    });
    assert_eq!(
        action,
        JournalRecoveryAction::VerifyRevisionThenCompleteCommit
    );

    // Once reconciled, replaying the same request returns the original response with 0 new checkpoints.
    let mut machine = active_machine_from_defaults(&doc);
    let req = ProposalRequest {
        request_id: "req-journal-1".into(),
        proposal_id: "prop-journal-1".into(),
        request_digest: "digest-journal-1".into(),
        requested_mode: AdaptiveMode::Active,
        candidate_params: Some(BTreeMap::from([("temperature".into(), 0.2)])),
    };
    let original = machine.propose(req.clone()).unwrap();
    let replayed = machine.propose(req).unwrap();
    assert_eq!(
        replayed.new_checkpoint_count,
        case["expect"]["new_checkpoint_count"].as_u64().unwrap()
    );
    assert_eq!(replayed.proposal_id, original.proposal_id);
    assert_eq!(replayed.candidate_snapshot, original.candidate_snapshot);
}

#[test]
fn case_12_expired_tombstone_never_reexecutes() {
    let doc = parse_conformance();
    let case = find_case(&doc, "expired_tombstone_never_reexecutes");
    let mut machine = active_machine_from_defaults(&doc);

    machine.record_expired_tombstone("req-expired-1");

    let err = machine
        .propose(ProposalRequest {
            request_id: "req-expired-1".into(),
            proposal_id: "prop-expired-1".into(),
            request_digest: "digest-expired-1".into(),
            requested_mode: AdaptiveMode::Active,
            candidate_params: Some(BTreeMap::from([("temperature".into(), 0.2)])),
        })
        .unwrap_err();

    assert_eq!(err, AdaptiveError::Expired);
    assert_eq!(
        machine.checkpoint_count(),
        case["expect"]["new_checkpoint_count"].as_u64().unwrap()
    );
    assert_eq!(
        machine.learning_updates(),
        case["expect"]["learning_updates"].as_u64().unwrap()
    );
}
