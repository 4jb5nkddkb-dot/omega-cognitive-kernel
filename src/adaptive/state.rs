use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

use crate::adaptive::types::{
    AdaptiveConfig, AdaptiveError, AdaptiveMode, AdaptivePersistedState, ExecutionReceipt,
    FeedbackOutcome, FeedbackReceipt, FeedbackRequest, JournalRecoveryAction, JournalRecoveryInput,
    ParameterBound, PersistedFeedbackRecord, PersistedProposalRecord, PersistedRequestRecord,
    PolicySnapshot, ProposalDecision, ProposalRequest, ProposalResponse, ProposalState,
    RecoveryRecommendation,
};
use crate::l0::{HealthRegime, WitnessReceipt};

#[derive(Debug, Clone)]
struct StoredRequest {
    digest: String,
    response: ProposalResponse,
}

#[derive(Debug, Clone)]
struct TrackedProposal {
    mode: AdaptiveMode,
    state: ProposalState,
    snapshot: PolicySnapshot,
    execution_id: Option<String>,
}

#[derive(Debug, Clone)]
struct StoredFeedback {
    proposal_id: String,
    execution_id: String,
    outcome: FeedbackOutcome,
    receipt: FeedbackReceipt,
}

/// Pure, `no_std`-compatible state machine implementing Adaptive Kernel Protocol v1.
///
/// Enforces single-pending-active gating, fail-closed payload conflict detection,
/// full-snapshot application verification, single-consumption feedback attribution,
/// monotonic recovery versioning, legacy-snapshot permission isolation, and
/// expired-request tombstone safety.
#[derive(Debug, Clone)]
pub struct AdaptiveStateMachine {
    config: AdaptiveConfig,
    confirmed_policy: PolicySnapshot,
    next_candidate_version: u64,
    revision: u64,
    learning_updates: u64,
    checkpoint_count: u64,
    active_permission_granted: bool,
    pending_active_proposal_id: Option<String>,
    reconciliation_required: bool,
    proposals: BTreeMap<String, TrackedProposal>,
    requests: BTreeMap<String, StoredRequest>,
    feedbacks: BTreeMap<String, StoredFeedback>,
    expired_tombstones: BTreeSet<String>,
    parameter_bounds: BTreeMap<String, ParameterBound>,
    witness_anchor_params: Option<BTreeMap<String, f64>>,
    witness_history: Vec<WitnessReceipt>,
}

impl AdaptiveStateMachine {
    /// Creates a new state machine initialized with `config` and confirmed baseline parameters.
    pub fn new(
        config: AdaptiveConfig,
        confirmed_policy: PolicySnapshot,
    ) -> Result<Self, AdaptiveError> {
        if confirmed_policy.params.values().any(|v| !v.is_finite()) {
            return Err(AdaptiveError::NonFiniteInput);
        }
        let next_candidate_version = confirmed_policy.version.saturating_add(1);
        let active_permission_granted = config.mode == AdaptiveMode::Active;
        Ok(Self {
            config,
            confirmed_policy,
            next_candidate_version,
            revision: 0,
            learning_updates: 0,
            checkpoint_count: 0,
            active_permission_granted,
            pending_active_proposal_id: None,
            reconciliation_required: false,
            proposals: BTreeMap::new(),
            requests: BTreeMap::new(),
            feedbacks: BTreeMap::new(),
            expired_tombstones: BTreeSet::new(),
            parameter_bounds: BTreeMap::new(),
            witness_anchor_params: None,
            witness_history: Vec::new(),
        })
    }

    /// Restores a state machine from a legacy snapshot (e.g. schema `v6`).
    ///
    /// Legacy snapshots never grant [`AdaptiveMode::Active`] permission even if
    /// the caller requests active mode; the session stays fail-closed in
    /// [`AdaptiveMode::Keep`] until explicitly migrated and re-authorized.
    pub fn from_legacy_snapshot(
        snapshot_version: u32,
        mut config: AdaptiveConfig,
        confirmed_policy: PolicySnapshot,
    ) -> Result<Self, AdaptiveError> {
        let mut machine = Self::new(
            AdaptiveConfig {
                mode: if snapshot_version < 7 {
                    AdaptiveMode::Keep
                } else {
                    config.mode
                },
                ..config
            },
            confirmed_policy,
        )?;
        if snapshot_version < 7 {
            config.mode = AdaptiveMode::Keep;
            machine.config = config;
            machine.active_permission_granted = false;
        }
        Ok(machine)
    }

    /// Exports a serializable snapshot of the state machine for schema `v7` persistence.
    pub fn export_state(&self) -> AdaptivePersistedState {
        AdaptivePersistedState {
            mode: self.config.mode,
            confirmed_policy: self.confirmed_policy.clone(),
            next_candidate_version: self.next_candidate_version,
            revision: self.revision,
            learning_updates: self.learning_updates,
            checkpoint_count: self.checkpoint_count,
            active_permission_granted: self.active_permission_granted,
            pending_active_proposal_id: self.pending_active_proposal_id.clone(),
            reconciliation_required: self.reconciliation_required,
            proposals: self
                .proposals
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        PersistedProposalRecord {
                            mode: v.mode,
                            state: v.state,
                            snapshot: v.snapshot.clone(),
                            execution_id: v.execution_id.clone(),
                        },
                    )
                })
                .collect(),
            requests: self
                .requests
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        PersistedRequestRecord {
                            digest: v.digest.clone(),
                            response: v.response.clone(),
                        },
                    )
                })
                .collect(),
            feedbacks: self
                .feedbacks
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        PersistedFeedbackRecord {
                            proposal_id: v.proposal_id.clone(),
                            execution_id: v.execution_id.clone(),
                            outcome: v.outcome.clone(),
                            receipt: v.receipt.clone(),
                        },
                    )
                })
                .collect(),
            expired_tombstones: self.expired_tombstones.clone(),
            parameter_bounds: self.parameter_bounds.clone(),
            witness_anchor_params: self.witness_anchor_params.clone(),
            witness_history: self.witness_history.clone(),
        }
    }

    /// Restores a state machine from a durable [`AdaptivePersistedState`].
    ///
    /// Active permission is never elevated above the lesser of `config.mode`
    /// and the persisted `active_permission_granted` flag.
    pub fn from_persisted_state(
        config: AdaptiveConfig,
        state: AdaptivePersistedState,
    ) -> Result<Self, AdaptiveError> {
        if state
            .confirmed_policy
            .params
            .values()
            .any(|v| !v.is_finite())
        {
            return Err(AdaptiveError::NonFiniteInput);
        }
        if let Some(ref anchor) = state.witness_anchor_params {
            if anchor.values().any(|v| !v.is_finite()) {
                return Err(AdaptiveError::NonFiniteInput);
            }
        }
        if state
            .witness_history
            .iter()
            .any(|r| r.phase != HealthRegime::ShanAgain)
        {
            return Err(AdaptiveError::InvalidTransition);
        }
        let active_permission_granted =
            state.active_permission_granted && config.mode == AdaptiveMode::Active;
        Ok(Self {
            config,
            confirmed_policy: state.confirmed_policy,
            next_candidate_version: state.next_candidate_version,
            revision: state.revision,
            learning_updates: state.learning_updates,
            checkpoint_count: state.checkpoint_count,
            active_permission_granted,
            pending_active_proposal_id: state.pending_active_proposal_id,
            reconciliation_required: state.reconciliation_required,
            proposals: state
                .proposals
                .into_iter()
                .map(|(k, v)| {
                    (
                        k,
                        TrackedProposal {
                            mode: v.mode,
                            state: v.state,
                            snapshot: v.snapshot,
                            execution_id: v.execution_id,
                        },
                    )
                })
                .collect(),
            requests: state
                .requests
                .into_iter()
                .map(|(k, v)| {
                    (
                        k,
                        StoredRequest {
                            digest: v.digest,
                            response: v.response,
                        },
                    )
                })
                .collect(),
            feedbacks: state
                .feedbacks
                .into_iter()
                .map(|(k, v)| {
                    (
                        k,
                        StoredFeedback {
                            proposal_id: v.proposal_id,
                            execution_id: v.execution_id,
                            outcome: v.outcome,
                            receipt: v.receipt,
                        },
                    )
                })
                .collect(),
            expired_tombstones: state.expired_tombstones,
            parameter_bounds: state.parameter_bounds,
            witness_anchor_params: state.witness_anchor_params,
            witness_history: state.witness_history,
        })
    }

    /// Evaluates journal recovery state after an interrupted durable commit.
    pub fn reconcile_journal(input: &JournalRecoveryInput) -> JournalRecoveryAction {
        if input.journal_prepared && !input.committed_marker && input.snapshot_revision > 0 {
            JournalRecoveryAction::VerifyRevisionThenCompleteCommit
        } else if input.committed_marker {
            JournalRecoveryAction::ReplayCommitted
        } else {
            JournalRecoveryAction::None
        }
    }

    /// Marks an old `request_id` as an expired tombstone so it can never be re-executed.
    pub fn record_expired_tombstone(&mut self, request_id: impl Into<String>) {
        let id = request_id.into();
        self.requests.remove(&id);
        self.insert_expired_tombstone(id);
    }

    /// Returns the currently confirmed policy snapshot.
    pub fn confirmed_policy(&self) -> &PolicySnapshot {
        &self.confirmed_policy
    }

    /// Returns the next candidate policy version that will be allocated.
    pub fn next_candidate_version(&self) -> u64 {
        self.next_candidate_version
    }

    /// Returns the monotonic state revision counter.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Returns the total count of consumed learning updates.
    pub fn learning_updates(&self) -> u64 {
        self.learning_updates
    }

    /// Returns the total count of checkpoints created across proposals.
    pub fn checkpoint_count(&self) -> u64 {
        self.checkpoint_count
    }

    /// Returns whether active adaptation permission is granted for this session.
    pub fn active_permission_granted(&self) -> bool {
        self.active_permission_granted
    }

    /// Returns the currently pending active proposal identifier, if any.
    pub fn pending_active_proposal_id(&self) -> Option<&str> {
        self.pending_active_proposal_id.as_deref()
    }

    /// Returns the current lifecycle state of `proposal_id`, if tracked.
    pub fn proposal_state(&self, proposal_id: &str) -> Option<ProposalState> {
        self.proposals.get(proposal_id).map(|p| p.state)
    }

    /// Processes a proposal request with strict idempotency and conflict checking.
    pub fn propose(&mut self, req: ProposalRequest) -> Result<ProposalResponse, AdaptiveError> {
        if self.expired_tombstones.contains(&req.request_id) {
            return Err(AdaptiveError::Expired);
        }

        if let Some(existing) = self.requests.get(&req.request_id) {
            if existing.digest != req.request_digest {
                return Err(AdaptiveError::StepIdConflict);
            }
            let mut replayed = existing.response.clone();
            replayed.new_checkpoint_count = 0;
            return Ok(replayed);
        }

        if let Some(params) = &req.candidate_params {
            if params.values().any(|v| !v.is_finite()) {
                return Err(AdaptiveError::NonFiniteInput);
            }
            for (name, &val) in params {
                if let Some(bound) = self.parameter_bounds.get(name) {
                    let cur = self.confirmed_policy.params.get(name).copied();
                    if !bound.allows(cur, val) {
                        return Err(AdaptiveError::ParameterOutOfBounds);
                    }
                }
            }
        }

        let effective_mode = match req.requested_mode {
            AdaptiveMode::Active if !self.active_permission_granted => AdaptiveMode::Keep,
            AdaptiveMode::Active if self.config.mode != AdaptiveMode::Active => AdaptiveMode::Keep,
            AdaptiveMode::Shadow if self.config.mode == AdaptiveMode::Keep => AdaptiveMode::Keep,
            other => other,
        };

        let response = match effective_mode {
            AdaptiveMode::Keep => ProposalResponse {
                request_id: req.request_id.clone(),
                proposal_id: None,
                decision: ProposalDecision::Keep,
                state: ProposalState::RecordCommitted,
                confirmed_policy_version: self.confirmed_policy.version,
                candidate_snapshot: None,
                new_checkpoint_count: 0,
            },
            AdaptiveMode::Shadow => {
                let params = req
                    .candidate_params
                    .unwrap_or_else(|| self.confirmed_policy.params.clone());
                let snapshot = PolicySnapshot::new(self.next_candidate_version, params)?;
                self.prune_proposals_to_limit();
                self.proposals.insert(
                    req.proposal_id.clone(),
                    TrackedProposal {
                        mode: AdaptiveMode::Shadow,
                        state: ProposalState::RecordCommitted,
                        snapshot: snapshot.clone(),
                        execution_id: None,
                    },
                );
                self.revision = self.revision.saturating_add(1);
                ProposalResponse {
                    request_id: req.request_id.clone(),
                    proposal_id: Some(req.proposal_id),
                    decision: ProposalDecision::ShadowProposal,
                    state: ProposalState::RecordCommitted,
                    confirmed_policy_version: self.confirmed_policy.version,
                    candidate_snapshot: Some(snapshot),
                    new_checkpoint_count: 0,
                }
            }
            AdaptiveMode::Active => {
                let pending_count = usize::from(self.pending_active_proposal_id.is_some());
                if self.reconciliation_required
                    || pending_count >= self.config.max_pending_active_proposals
                {
                    ProposalResponse {
                        request_id: req.request_id.clone(),
                        proposal_id: None,
                        decision: ProposalDecision::KeepPending,
                        state: ProposalState::RecordCommitted,
                        confirmed_policy_version: self.confirmed_policy.version,
                        candidate_snapshot: None,
                        new_checkpoint_count: 0,
                    }
                } else {
                    let params = req
                        .candidate_params
                        .unwrap_or_else(|| self.confirmed_policy.params.clone());
                    let candidate_version = self.next_candidate_version;
                    let snapshot = PolicySnapshot::new(candidate_version, params)?;
                    self.next_candidate_version = self.next_candidate_version.saturating_add(1);
                    self.checkpoint_count = self.checkpoint_count.saturating_add(1);
                    self.revision = self.revision.saturating_add(1);
                    self.pending_active_proposal_id = Some(req.proposal_id.clone());
                    self.prune_proposals_to_limit();
                    self.proposals.insert(
                        req.proposal_id.clone(),
                        TrackedProposal {
                            mode: AdaptiveMode::Active,
                            state: ProposalState::RecordCommitted,
                            snapshot: snapshot.clone(),
                            execution_id: None,
                        },
                    );
                    ProposalResponse {
                        request_id: req.request_id.clone(),
                        proposal_id: Some(req.proposal_id),
                        decision: ProposalDecision::ActiveProposal,
                        state: ProposalState::RecordCommitted,
                        confirmed_policy_version: self.confirmed_policy.version,
                        candidate_snapshot: Some(snapshot),
                        new_checkpoint_count: 1,
                    }
                }
            }
        };

        self.store_request_response(req.request_id, req.request_digest, response.clone());
        Ok(response)
    }

    /// Acknowledges that the host applied an active proposal's exact full snapshot.
    pub fn acknowledge_applied(
        &mut self,
        receipt: ExecutionReceipt,
    ) -> Result<PolicySnapshot, AdaptiveError> {
        if receipt.applied_params.values().any(|v| !v.is_finite()) {
            return Err(AdaptiveError::NonFiniteInput);
        }

        let proposal = self
            .proposals
            .get_mut(&receipt.proposal_id)
            .ok_or(AdaptiveError::UnknownProposal)?;

        if proposal.mode != AdaptiveMode::Active || proposal.state != ProposalState::RecordCommitted
        {
            return Err(AdaptiveError::InvalidTransition);
        }

        if proposal.snapshot.params != receipt.applied_params {
            return Err(AdaptiveError::PolicySnapshotMismatch);
        }

        proposal.state = ProposalState::Applied;
        proposal.execution_id = Some(receipt.execution_id);
        self.confirmed_policy = proposal.snapshot.clone();
        self.revision = self.revision.saturating_add(1);
        Ok(self.confirmed_policy.clone())
    }

    /// Records external outcome feedback for an applied execution, consuming it at most once.
    pub fn feedback(&mut self, req: FeedbackRequest) -> Result<FeedbackReceipt, AdaptiveError> {
        if let FeedbackOutcome::Completed {
            reward,
            error_delta,
            risk_delta,
        } = req.outcome
        {
            if !reward.is_finite() || !error_delta.is_finite() || !risk_delta.is_finite() {
                return Err(AdaptiveError::NonFiniteInput);
            }
        }

        if let Some(existing) = self.feedbacks.get(&req.feedback_id) {
            if existing.proposal_id != req.proposal_id
                || existing.execution_id != req.execution_id
                || existing.outcome != req.outcome
            {
                return Err(AdaptiveError::StepIdConflict);
            }
            let mut replayed = existing.receipt.clone();
            replayed.learning_applied = false;
            return Ok(replayed);
        }

        let proposal = self
            .proposals
            .get_mut(&req.proposal_id)
            .ok_or(AdaptiveError::UnknownProposal)?;

        if proposal.state != ProposalState::Applied
            || proposal.execution_id.as_deref() != Some(req.execution_id.as_str())
        {
            return Err(AdaptiveError::InvalidTransition);
        }

        let receipt = match req.outcome {
            FeedbackOutcome::Unknown => {
                proposal.state = ProposalState::ReconciliationRequired;
                self.reconciliation_required = true;
                self.revision = self.revision.saturating_add(1);
                FeedbackReceipt {
                    feedback_id: req.feedback_id.clone(),
                    proposal_id: req.proposal_id.clone(),
                    state: ProposalState::ReconciliationRequired,
                    learning_applied: false,
                }
            }
            FeedbackOutcome::Completed { .. } => {
                proposal.state = ProposalState::Settled;
                self.learning_updates = self.learning_updates.saturating_add(1);
                if self.pending_active_proposal_id.as_deref() == Some(req.proposal_id.as_str()) {
                    self.pending_active_proposal_id = None;
                }
                self.revision = self.revision.saturating_add(1);
                FeedbackReceipt {
                    feedback_id: req.feedback_id.clone(),
                    proposal_id: req.proposal_id.clone(),
                    state: ProposalState::Settled,
                    learning_applied: true,
                }
            }
        };

        self.prune_feedbacks_to_limit();
        self.feedbacks.insert(
            req.feedback_id,
            StoredFeedback {
                proposal_id: req.proposal_id,
                execution_id: req.execution_id,
                outcome: req.outcome,
                receipt: receipt.clone(),
            },
        );
        Ok(receipt)
    }

    /// Produces a recovery recommendation that restores `recovery_params` under a strictly newer version.
    pub fn recommend_recovery(
        &self,
        recovery_params: BTreeMap<String, f64>,
    ) -> Result<RecoveryRecommendation, AdaptiveError> {
        if recovery_params.values().any(|v| !v.is_finite()) {
            return Err(AdaptiveError::NonFiniteInput);
        }
        Ok(RecoveryRecommendation {
            recovery_params,
            next_candidate_version: self.next_candidate_version,
        })
    }

    /// Sets hard safety bounds (`min`, `max`, optional `max_step_delta`) enforced on future proposals.
    pub fn set_parameter_bounds(
        &mut self,
        bounds: BTreeMap<String, ParameterBound>,
    ) -> Result<(), AdaptiveError> {
        for bound in bounds.values() {
            ParameterBound::new(bound.min, bound.max, bound.max_step_delta)?;
        }
        self.parameter_bounds = bounds;
        Ok(())
    }

    /// Returns the currently configured per-parameter safety bounds.
    pub fn parameter_bounds(&self) -> &BTreeMap<String, ParameterBound> {
        &self.parameter_bounds
    }

    /// Records a verified `ShanAgain` [`WitnessReceipt`] and anchors `anchored_params`.
    pub fn record_witness(
        &mut self,
        receipt: WitnessReceipt,
        anchored_params: BTreeMap<String, f64>,
    ) -> Result<(), AdaptiveError> {
        if receipt.phase != HealthRegime::ShanAgain {
            return Err(AdaptiveError::InvalidTransition);
        }
        if anchored_params.values().any(|v| !v.is_finite()) {
            return Err(AdaptiveError::NonFiniteInput);
        }
        self.witness_anchor_params = Some(anchored_params);
        self.witness_history.push(receipt);
        Ok(())
    }

    /// Returns the latest verified `ShanAgain` anchor parameters, if any.
    pub fn witness_anchor_params(&self) -> Option<&BTreeMap<String, f64>> {
        self.witness_anchor_params.as_ref()
    }

    /// Returns the append-only slice of persisted [`WitnessReceipt`]s.
    pub fn witness_history(&self) -> &[WitnessReceipt] {
        &self.witness_history
    }

    /// Renders Adaptive Kernel Protocol v1 operational metrics in Prometheus text exposition format.
    pub fn to_prometheus_text(&self) -> String {
        use core::fmt::Write;
        let mut out = String::new();
        let _ = writeln!(
            out,
            "# HELP omega_adaptive_confirmed_version Confirmed adaptive policy snapshot version"
        );
        let _ = writeln!(out, "# TYPE omega_adaptive_confirmed_version gauge");
        let _ = writeln!(
            out,
            "omega_adaptive_confirmed_version {}",
            self.confirmed_policy.version
        );
        let _ = writeln!(
            out,
            "# HELP omega_adaptive_revision Monotonic adaptive state machine revision"
        );
        let _ = writeln!(out, "# TYPE omega_adaptive_revision counter");
        let _ = writeln!(out, "omega_adaptive_revision {}", self.revision);
        let _ = writeln!(
            out,
            "# HELP omega_adaptive_active_permission_granted Whether active adaptation permission is granted (1=yes, 0=no)"
        );
        let _ = writeln!(out, "# TYPE omega_adaptive_active_permission_granted gauge");
        let _ = writeln!(
            out,
            "omega_adaptive_active_permission_granted {}",
            if self.active_permission_granted { 1 } else { 0 }
        );
        let _ = writeln!(
            out,
            "# HELP omega_adaptive_reconciliation_required Whether manual reconciliation is required before new active proposals (1=yes, 0=no)"
        );
        let _ = writeln!(out, "# TYPE omega_adaptive_reconciliation_required gauge");
        let _ = writeln!(
            out,
            "omega_adaptive_reconciliation_required {}",
            if self.reconciliation_required { 1 } else { 0 }
        );
        let _ = writeln!(
            out,
            "# HELP omega_adaptive_learning_updates_total Total settled learning feedback updates"
        );
        let _ = writeln!(out, "# TYPE omega_adaptive_learning_updates_total counter");
        let _ = writeln!(
            out,
            "omega_adaptive_learning_updates_total {}",
            self.learning_updates
        );
        let _ = writeln!(
            out,
            "# HELP omega_adaptive_retained_records Number of retained adaptive protocol records by kind"
        );
        let _ = writeln!(out, "# TYPE omega_adaptive_retained_records gauge");
        let _ = writeln!(
            out,
            "omega_adaptive_retained_records{{kind=\"proposals\"}} {}",
            self.proposals.len()
        );
        let _ = writeln!(
            out,
            "omega_adaptive_retained_records{{kind=\"requests\"}} {}",
            self.requests.len()
        );
        let _ = writeln!(
            out,
            "omega_adaptive_retained_records{{kind=\"feedbacks\"}} {}",
            self.feedbacks.len()
        );
        let _ = writeln!(
            out,
            "omega_adaptive_retained_records{{kind=\"expired_tombstones\"}} {}",
            self.expired_tombstones.len()
        );
        if !self.confirmed_policy.params.is_empty() {
            let _ = writeln!(
                out,
                "# HELP omega_adaptive_param Current confirmed adaptive policy parameter value"
            );
            let _ = writeln!(out, "# TYPE omega_adaptive_param gauge");
            for (name, &val) in &self.confirmed_policy.params {
                let escaped = name
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('\n', "\\n");
                let finite = if val.is_finite() { val } else { 0.0 };
                let _ = writeln!(out, "omega_adaptive_param{{name=\"{escaped}\"}} {finite}");
            }
        }
        out
    }

    fn prune_proposals_to_limit(&mut self) {
        let limit = self.config.completed_response_limit;
        if limit == 0 || self.proposals.len() < limit {
            return;
        }
        let pending = self.pending_active_proposal_id.as_deref();
        let evict_key = self
            .proposals
            .iter()
            .find(|(id, p)| {
                Some(id.as_str()) != pending
                    && (p.mode == AdaptiveMode::Shadow
                        || matches!(
                            p.state,
                            ProposalState::Settled
                                | ProposalState::Rejected
                                | ProposalState::Expired
                        ))
            })
            .map(|(id, _)| id.clone());
        if let Some(key) = evict_key {
            self.proposals.remove(&key);
        }
    }

    fn prune_feedbacks_to_limit(&mut self) {
        let limit = self.config.completed_response_limit;
        if limit == 0 || self.feedbacks.len() < limit {
            return;
        }
        if let Some(oldest) = self.feedbacks.keys().next().cloned() {
            self.feedbacks.remove(&oldest);
        }
    }

    fn insert_expired_tombstone(&mut self, request_id: String) {
        let limit = self.config.completed_response_limit;
        if limit > 0 {
            let max_tombstones = limit.saturating_mul(4);
            if self.expired_tombstones.len() >= max_tombstones {
                if let Some(oldest) = self.expired_tombstones.iter().next().cloned() {
                    self.expired_tombstones.remove(&oldest);
                }
            }
        }
        self.expired_tombstones.insert(request_id);
    }

    fn store_request_response(
        &mut self,
        request_id: String,
        digest: String,
        response: ProposalResponse,
    ) {
        if self.config.completed_response_limit > 0
            && self.requests.len() >= self.config.completed_response_limit
        {
            if let Some(oldest) = self.requests.keys().next().cloned() {
                self.requests.remove(&oldest);
                self.insert_expired_tombstone(oldest);
            }
        }
        self.requests
            .insert(request_id, StoredRequest { digest, response });
    }
}
