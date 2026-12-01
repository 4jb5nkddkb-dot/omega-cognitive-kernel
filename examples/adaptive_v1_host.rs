//! Reference Rust host integrating Adaptive Kernel Protocol v1 (`DurableAdaptiveSession`).
//!
//! Demonstrates idempotent host application keyed by `proposal_id`, exact full
//! snapshot acknowledgement, outcome feedback, and monotonic recovery advice.

use omega_cognitive_kernel::adaptive::{
    AdaptiveConfig, AdaptiveMode, DurableAdaptiveSession, ExecutionReceipt, FeedbackOutcome,
    FeedbackRequest, PolicySnapshot, ProposalDecision, ProposalRequest,
};
use omega_cognitive_kernel::persist::MemoryStateStore;
use std::collections::{BTreeMap, BTreeSet};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let baseline = BTreeMap::from([
        ("temperature".into(), 0.25),
        ("max_concurrency".into(), 4.0),
    ]);
    let mut session = DurableAdaptiveSession::open_active(
        Box::new(MemoryStateStore::new()),
        AdaptiveConfig::default(),
        PolicySnapshot::new(0, baseline.clone())?,
    )?;

    // Host tracks applied proposal IDs so retries never re-apply deltas.
    let mut applied_proposals: BTreeSet<String> = BTreeSet::new();
    let mut host_params = baseline.clone();

    let candidate = BTreeMap::from([
        ("temperature".into(), 0.20),
        ("max_concurrency".into(), 3.0),
    ]);
    let resp = session.propose(ProposalRequest {
        request_id: "req-host-1".into(),
        proposal_id: "prop-host-1".into(),
        request_digest: "digest-host-1".into(),
        requested_mode: AdaptiveMode::Active,
        candidate_params: Some(candidate),
    })?;

    if resp.decision == ProposalDecision::ActiveProposal {
        let proposal_id = resp.proposal_id.expect("active proposal carries id");
        let snapshot = resp
            .candidate_snapshot
            .expect("active proposal carries full snapshot");

        if applied_proposals.insert(proposal_id.clone()) {
            host_params = snapshot.params.clone();
        }

        let confirmed = session.acknowledge_applied(ExecutionReceipt {
            proposal_id: proposal_id.clone(),
            execution_id: "exec-host-1".into(),
            applied_params: host_params.clone(),
        })?;
        println!(
            "Confirmed v{} params={:?}",
            confirmed.version, confirmed.params
        );

        // Suppose external telemetry degrades -> report outcome and request recovery advice.
        let fb = session.feedback(FeedbackRequest {
            feedback_id: "fb-host-1".into(),
            proposal_id,
            execution_id: "exec-host-1".into(),
            outcome: FeedbackOutcome::Completed {
                reward: 0.30,
                error_delta: 0.15,
                risk_delta: 0.05,
            },
        })?;
        println!("Feedback settled: state={:?}", fb.state);

        let rec = session.recommend_recovery(baseline)?;
        println!(
            "Recovery recommendation: next_version={} params={:?}",
            rec.next_candidate_version, rec.recovery_params
        );
    }

    Ok(())
}
