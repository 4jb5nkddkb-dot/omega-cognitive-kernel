use std::boxed::Box;
use std::collections::BTreeMap;
#[cfg(feature = "toml")]
use std::path::Path;
#[cfg(all(feature = "notify", feature = "toml"))]
use std::sync::Arc;
#[cfg(all(feature = "notify", feature = "toml"))]
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::adaptive::session::{AdaptiveSessionError, DurableAdaptiveSession};
use crate::adaptive::types::{
    AdaptiveConfig, AdaptiveError, AdaptiveMode, ExecutionReceipt, FeedbackOutcome,
    FeedbackReceipt, FeedbackRequest, ParameterBound, PolicySnapshot, ProposalDecision,
    ProposalRequest, ProposalState, RecoveryRecommendation,
};
use crate::l0::WitnessReceipt;
use crate::persist::StateStore;

fn parse_guard_seq(id: &str) -> Option<u64> {
    for prefix in [
        "guard-prop-",
        "guard-req-",
        "guard-exec-",
        "guard-fb-",
        "mcp-prop-",
        "mcp-req-",
        "mcp-exec-",
        "mcp-fb-",
    ] {
        if let Some(rest) = id.strip_prefix(prefix) {
            if let Ok(n) = rest.parse::<u64>() {
                return Some(n);
            }
        }
    }
    None
}

/// Result returned by [`AdaptiveGuard::propose_and_apply`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuardProposalResult {
    /// Outcome decision (`keep`, `keep_pending`, `shadow_proposal`, `active_proposal`).
    pub decision: ProposalDecision,
    /// Lifecycle state of the proposal after commit.
    pub state: ProposalState,
    /// Proposal identifier associated with this call (if created).
    pub proposal_id: Option<String>,
    /// Whether the proposal was applied and acknowledged in `Active` mode.
    pub applied: bool,
    /// Current confirmed host parameters after this step.
    pub params: BTreeMap<String, f64>,
    /// Candidate policy snapshot when a shadow or active proposal was emitted.
    pub candidate_snapshot: Option<PolicySnapshot>,
    /// Newly confirmed policy snapshot when `applied == true`.
    pub confirmed_policy: Option<PolicySnapshot>,
}

/// Summary statistics and state snapshot for [`AdaptiveGuard`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuardStats {
    /// Active operating mode (`keep`, `shadow`, or `active`).
    pub mode: AdaptiveMode,
    /// Whether active adaptation permission is granted on the underlying session.
    pub active_permission_granted: bool,
    /// Persisted snapshot schema version.
    pub schema_version: u32,
    /// Monotonic state machine revision.
    pub revision: u64,
    /// Total proposals emitted during this guard instance's lifetime.
    pub proposals_emitted: u64,
    /// Total proposals applied and acknowledged during this guard instance's lifetime.
    pub proposals_applied: u64,
    /// Total proposals settled with outcome feedback during this guard instance's lifetime.
    pub proposals_settled: u64,
    /// Currently pending active proposal identifier, if any.
    pub pending_active_proposal_id: Option<String>,
    /// Whether reconciliation is required before issuing new active proposals.
    pub reconciliation_required: bool,
    /// Current confirmed parameters.
    pub current_params: BTreeMap<String, f64>,
    /// Baseline parameters supplied when opening the guard.
    pub baseline_params: BTreeMap<String, f64>,
    /// Total verified `ShanAgain` witness cycles recorded by this guard.
    #[serde(default)]
    pub witness_cycles: u32,
    /// Latest verified post-calibration anchor parameters (used by `recommend_recovery` when present).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub witness_anchor_params: Option<BTreeMap<String, f64>>,
}

/// High-level, batteries-included guardrail wrapping [`DurableAdaptiveSession`].
///
/// Eliminates manual `request_id`/`proposal_id`/`execution_id` bookkeeping while
/// preserving the full Adaptive Kernel Protocol v1 contract, optional
/// [`ParameterBound`] enforcement or clamping, and cross-restart sequence continuity.
pub struct AdaptiveGuard {
    session: DurableAdaptiveSession,
    mode: AdaptiveMode,
    baseline_params: BTreeMap<String, f64>,
    current_params: BTreeMap<String, f64>,
    next_seq: u64,
    executions_by_proposal: BTreeMap<String, String>,
    proposals_emitted: u64,
    proposals_applied: u64,
    proposals_settled: u64,
}

impl AdaptiveGuard {
    /// Opens an [`AdaptiveGuard`] in the requested `mode`, optionally configuring `bounds`.
    pub fn open(
        store: Box<dyn StateStore>,
        mode: AdaptiveMode,
        baseline_params: BTreeMap<String, f64>,
        bounds: Option<BTreeMap<String, ParameterBound>>,
    ) -> Result<Self, AdaptiveSessionError> {
        let policy = PolicySnapshot::new(0, baseline_params.clone())?;
        let session = match mode {
            AdaptiveMode::Keep => DurableAdaptiveSession::open_keep(store, policy),
            AdaptiveMode::Shadow => {
                DurableAdaptiveSession::open_shadow(store, AdaptiveConfig::default(), policy)
            }
            AdaptiveMode::Active => {
                DurableAdaptiveSession::open_active(store, AdaptiveConfig::default(), policy)
            }
        }
        .map_err(|e| AdaptiveSessionError::Storage(e.to_string()))?;

        let mut guard = Self::from_session(session, mode, baseline_params);
        if let Some(bounds) = bounds {
            guard.set_initial_bounds(bounds)?;
        }
        Ok(guard)
    }

    /// Opens a `Keep`-only guard that freezes parameters at `baseline_params`.
    pub fn keep(
        store: Box<dyn StateStore>,
        baseline_params: BTreeMap<String, f64>,
        bounds: Option<BTreeMap<String, ParameterBound>>,
    ) -> Result<Self, AdaptiveSessionError> {
        Self::open(store, AdaptiveMode::Keep, baseline_params, bounds)
    }

    /// Opens a safe `Shadow` guard: logs proposals without mutating `params()`.
    pub fn shadow(
        store: Box<dyn StateStore>,
        baseline_params: BTreeMap<String, f64>,
        bounds: Option<BTreeMap<String, ParameterBound>>,
    ) -> Result<Self, AdaptiveSessionError> {
        Self::open(store, AdaptiveMode::Shadow, baseline_params, bounds)
    }

    /// Opens an explicit `Active` guard that applies and acknowledges bounded snapshots.
    pub fn active(
        store: Box<dyn StateStore>,
        baseline_params: BTreeMap<String, f64>,
        bounds: Option<BTreeMap<String, ParameterBound>>,
    ) -> Result<Self, AdaptiveSessionError> {
        Self::open(store, AdaptiveMode::Active, baseline_params, bounds)
    }

    fn from_session(
        session: DurableAdaptiveSession,
        mode: AdaptiveMode,
        baseline_params: BTreeMap<String, f64>,
    ) -> Self {
        let persisted = session.machine().export_state();
        let mut max_seen = session
            .machine()
            .revision()
            .max(session.confirmed_policy().version);
        for id in persisted
            .proposals
            .keys()
            .chain(persisted.requests.keys())
            .chain(persisted.feedbacks.keys())
            .chain(persisted.expired_tombstones.iter())
        {
            if let Some(n) = parse_guard_seq(id) {
                max_seen = max_seen.max(n);
            }
        }
        let current_params = session.confirmed_policy().params.clone();
        let executions_by_proposal = persisted
            .proposals
            .iter()
            .filter(|(_, proposal)| proposal.state == ProposalState::Applied)
            .filter_map(|(proposal_id, proposal)| {
                proposal
                    .execution_id
                    .clone()
                    .map(|execution_id| (proposal_id.clone(), execution_id))
            })
            .collect();
        Self {
            session,
            mode,
            baseline_params,
            current_params,
            next_seq: max_seen.saturating_add(1),
            executions_by_proposal,
            proposals_emitted: 0,
            proposals_applied: 0,
            proposals_settled: 0,
        }
    }

    /// Sets the fencing epoch used by subsequent durable commits.
    pub(crate) fn supports_fenced_persistence(&self) -> bool {
        self.session.supports_fenced_persistence()
    }

    pub(crate) fn set_lease_manager(&mut self, lease_manager: crate::ha::LeaseManager) {
        self.session.set_lease_manager(lease_manager);
    }

    pub(crate) fn set_fencing_epoch(
        &mut self,
        epoch: Option<u64>,
    ) -> Result<(), AdaptiveSessionError> {
        self.session
            .set_fencing_epoch(epoch)
            .map_err(|error| AdaptiveSessionError::Storage(error.to_string()))
    }

    /// Returns the operating mode of this guard.
    pub fn mode(&self) -> AdaptiveMode {
        self.mode
    }

    /// Returns the currently confirmed host parameters (`baseline` in `keep`/`shadow`).
    pub fn params(&self) -> &BTreeMap<String, f64> {
        &self.current_params
    }

    /// Returns the baseline parameters supplied when opening this guard.
    pub fn baseline_params(&self) -> &BTreeMap<String, f64> {
        &self.baseline_params
    }

    /// Returns a read-only reference to the underlying [`DurableAdaptiveSession`].
    pub fn session(&self) -> &DurableAdaptiveSession {
        &self.session
    }

    /// Configures and durably persists hard safety bounds (`min`, `max`, `max_step_delta`).
    pub fn set_bounds(
        &mut self,
        bounds: BTreeMap<String, ParameterBound>,
    ) -> Result<(), AdaptiveSessionError> {
        self.session.set_parameter_bounds(bounds)
    }

    pub(crate) fn set_initial_bounds(
        &mut self,
        bounds: BTreeMap<String, ParameterBound>,
    ) -> Result<(), AdaptiveSessionError> {
        for bound in bounds.values() {
            ParameterBound::new(bound.min, bound.max, bound.max_step_delta)?;
        }
        let persisted = self.session.machine().export_state();
        if !persisted.proposals.is_empty() || persisted.parameter_bounds != bounds {
            self.session.set_parameter_bounds(bounds)?;
        }
        Ok(())
    }

    /// Returns the currently configured per-parameter safety bounds.
    pub fn bounds(&self) -> &BTreeMap<String, ParameterBound> {
        self.session.parameter_bounds()
    }

    /// Clamps `params` against configured [`ParameterBound`]s relative to `self.params()`.
    pub fn clamp_params(
        &self,
        mut params: BTreeMap<String, f64>,
    ) -> Result<BTreeMap<String, f64>, AdaptiveSessionError> {
        let bounds = self.session.parameter_bounds();
        for (name, val) in params.iter_mut() {
            if let Some(bound) = bounds.get(name) {
                let current = self.current_params.get(name).copied();
                *val = bound.clamp(current, *val)?;
            }
        }
        Ok(params)
    }

    /// Proposes a bounded parameter update; in `active` mode, applies and acknowledges it.
    ///
    /// When `clamp` is `true`, `candidate_params` are clamped via [`ParameterBound::clamp`]
    /// against `self.params()` before proposal submission. When `clamp` is `false` (default),
    /// out-of-bounds candidates fail closed with [`AdaptiveError::ParameterOutOfBounds`].
    pub fn propose_and_apply(
        &mut self,
        candidate_params: Option<BTreeMap<String, f64>>,
        request_digest: Option<String>,
        clamp: bool,
    ) -> Result<GuardProposalResult, AdaptiveSessionError> {
        let prepared_params = match (candidate_params, clamp) {
            (Some(params), true) => Some(self.clamp_params(params)?),
            (other, _) => other,
        };

        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);

        let request_id = format!("guard-req-{seq}");
        let proposal_id = format!("guard-prop-{seq}");
        let digest = request_digest.unwrap_or_else(|| format!("guard-digest-{seq}"));

        let resp = self.session.propose(ProposalRequest {
            request_id,
            proposal_id,
            request_digest: digest,
            requested_mode: self.mode,
            candidate_params: prepared_params,
        })?;

        if matches!(
            resp.decision,
            ProposalDecision::ShadowProposal | ProposalDecision::ActiveProposal
        ) {
            self.proposals_emitted = self.proposals_emitted.saturating_add(1);
        }

        let mut applied = false;
        let mut confirmed_policy = None;

        if self.mode == AdaptiveMode::Active && resp.decision == ProposalDecision::ActiveProposal {
            if let (Some(pid), Some(snapshot)) =
                (resp.proposal_id.as_ref(), resp.candidate_snapshot.as_ref())
            {
                let execution_id = format!("guard-exec-{seq}");
                let next_params = snapshot.params.clone();
                let confirmed = self.session.acknowledge_applied(ExecutionReceipt {
                    proposal_id: pid.clone(),
                    execution_id: execution_id.clone(),
                    applied_params: next_params.clone(),
                })?;
                self.current_params = next_params;
                self.executions_by_proposal
                    .insert(pid.clone(), execution_id);
                self.proposals_applied = self.proposals_applied.saturating_add(1);
                applied = true;
                confirmed_policy = Some(confirmed);
            }
        }

        Ok(GuardProposalResult {
            decision: resp.decision,
            state: resp.state,
            proposal_id: resp.proposal_id,
            applied,
            params: self.current_params.clone(),
            candidate_snapshot: resp.candidate_snapshot,
            confirmed_policy,
        })
    }

    /// Records completed external outcome feedback for a previously applied proposal.
    pub fn record_outcome(
        &mut self,
        proposal_id: &str,
        reward: f64,
        error_delta: f64,
        risk_delta: f64,
    ) -> Result<FeedbackReceipt, AdaptiveSessionError> {
        let execution_id = self
            .executions_by_proposal
            .get(proposal_id)
            .cloned()
            .ok_or(AdaptiveSessionError::Protocol(
                AdaptiveError::UnknownProposal,
            ))?;
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);

        let receipt = self.session.feedback(FeedbackRequest {
            feedback_id: format!("guard-fb-{seq}"),
            proposal_id: proposal_id.to_string(),
            execution_id,
            outcome: FeedbackOutcome::Completed {
                reward,
                error_delta,
                risk_delta,
            },
        })?;
        self.executions_by_proposal.remove(proposal_id);
        self.proposals_settled = self.proposals_settled.saturating_add(1);
        Ok(receipt)
    }

    /// Reports an unknown external execution outcome, entering `ReconciliationRequired`.
    pub fn record_unknown(
        &mut self,
        proposal_id: &str,
    ) -> Result<FeedbackReceipt, AdaptiveSessionError> {
        let execution_id = self
            .executions_by_proposal
            .get(proposal_id)
            .cloned()
            .ok_or(AdaptiveSessionError::Protocol(
                AdaptiveError::UnknownProposal,
            ))?;
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);

        let receipt = self.session.feedback(FeedbackRequest {
            feedback_id: format!("guard-fb-{seq}"),
            proposal_id: proposal_id.to_string(),
            execution_id,
            outcome: FeedbackOutcome::Unknown,
        })?;
        self.executions_by_proposal.remove(proposal_id);
        Ok(receipt)
    }

    /// Records a verified `ShanAgain` [`WitnessReceipt`] (append-only trail) and anchors the
    /// proven post-calibration parameter set (`anchored_params`, defaulting to `current_params`)
    /// so subsequent `recommend_recovery(None)` calls recover to the verified anchor instead of
    /// reverting to cold `baseline_params`.
    pub fn record_witness(
        &mut self,
        receipt: WitnessReceipt,
        anchored_params: Option<BTreeMap<String, f64>>,
    ) -> Result<(), AdaptiveSessionError> {
        let anchor = anchored_params.unwrap_or_else(|| self.current_params.clone());
        self.session.record_witness(receipt, anchor)
    }

    /// Returns the latest verified `ShanAgain` anchor parameters, if any.
    pub fn witness_anchor_params(&self) -> Option<&BTreeMap<String, f64>> {
        self.session.witness_anchor_params()
    }

    /// Returns the append-only slice of persisted [`WitnessReceipt`]s.
    pub fn witness_history(&self) -> &[WitnessReceipt] {
        self.session.witness_history()
    }

    /// Produces a monotonic recovery recommendation (prefers verified `witness_anchor_params`
    /// when `recovery_params` is `None`, falling back to `baseline_params`).
    pub fn recommend_recovery(
        &self,
        recovery_params: Option<BTreeMap<String, f64>>,
    ) -> Result<RecoveryRecommendation, AdaptiveSessionError> {
        let target = recovery_params.unwrap_or_else(|| {
            self.session
                .witness_anchor_params()
                .cloned()
                .unwrap_or_else(|| self.baseline_params.clone())
        });
        self.session.recommend_recovery(target)
    }

    /// Exports Adaptive Kernel Protocol v1 operational metrics in Prometheus text format.
    pub fn to_prometheus_text(&self) -> String {
        let mut out = self.session.to_prometheus_text();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        let cycles = self.session.witness_history().len();
        let anchored = u8::from(self.session.witness_anchor_params().is_some());
        out.push_str(
            "# HELP omega_adaptive_witness_cycles_total Total verified ShanAgain witness cycles anchored in this guard.\n# TYPE omega_adaptive_witness_cycles_total counter\n",
        );
        out.push_str(&format!("omega_adaptive_witness_cycles_total {cycles}\n"));
        out.push_str(
            "# HELP omega_adaptive_shan_again_anchored Whether this guard holds a verified ShanAgain anchor (1=yes, 0=no).\n# TYPE omega_adaptive_shan_again_anchored gauge\n",
        );
        out.push_str(&format!("omega_adaptive_shan_again_anchored {anchored}\n"));
        out
    }

    /// Returns a summary snapshot of guard mode, counters, and current/baseline parameters.
    pub fn stats(&self) -> GuardStats {
        let machine = self.session.machine();
        let persisted = machine.export_state();
        GuardStats {
            mode: self.mode,
            active_permission_granted: self.session.active_permission_granted(),
            schema_version: self.session.schema_version(),
            revision: machine.revision(),
            proposals_emitted: self.proposals_emitted,
            proposals_applied: self.proposals_applied,
            proposals_settled: self.proposals_settled,
            pending_active_proposal_id: persisted.pending_active_proposal_id,
            reconciliation_required: persisted.reconciliation_required,
            current_params: self.current_params.clone(),
            baseline_params: self.baseline_params.clone(),
            witness_cycles: u32::try_from(self.session.witness_history().len()).unwrap_or(u32::MAX),
            witness_anchor_params: self.session.witness_anchor_params().cloned(),
        }
    }

    /// Reloads configuration from a TOML file, atomically updating bounds.
    ///
    /// This method:
    /// 1. Parses the TOML file into [`AdaptiveGuardConfig`]
    /// 2. Validates all bounds by converting to [`ParameterBound`]
    /// 3. Atomically applies the new bounds via `set_parameter_bounds()`
    /// 4. On failure, rolls back to the previous bounds automatically
    ///
    /// # Errors
    /// Returns [`AdaptiveSessionError`] if:
    /// - File cannot be read or parsed
    /// - Bounds validation fails
    /// - Storage persistence fails (in which case the old bounds are restored)
    #[cfg(feature = "toml")]
    pub fn reload_config<P: AsRef<Path>>(&mut self, path: P) -> Result<(), AdaptiveSessionError> {
        let path = path.as_ref();

        // Read and parse the config file
        let content = std::fs::read_to_string(path).map_err(|e| {
            AdaptiveSessionError::Storage(format!("failed to read config file: {e}"))
        })?;

        let config: AdaptiveGuardConfig = toml::from_str(&content).map_err(|e| {
            AdaptiveSessionError::Storage(format!("failed to parse config file: {e}"))
        })?;

        // Validate and convert all bounds
        let mut new_bounds = BTreeMap::new();
        for (name, bound_config) in config.bounds {
            let bound = bound_config.to_parameter_bound().map_err(|e| {
                AdaptiveSessionError::Storage(format!("invalid bound for {name}: {e}"))
            })?;
            new_bounds.insert(name, bound);
        }

        // Save current bounds for potential rollback
        let old_bounds = self.session.parameter_bounds().clone();

        // Atomically apply new bounds
        if let Err(e) = self.session.set_parameter_bounds(new_bounds.clone()) {
            // Rollback to old bounds on failure
            let _ = self.session.set_parameter_bounds(old_bounds);
            return Err(e);
        }

        Ok(())
    }

    /// Starts a background file watcher that automatically reloads config on changes.
    ///
    /// Returns a handle that can be used to stop the watcher.
    /// The watcher debounces events with a 500ms cooldown to avoid rapid reloads.
    ///
    /// Note: This method consumes the guard and returns a new guard wrapped in the watcher handle.
    /// The original guard should not be used after calling this method.
    #[cfg(all(feature = "notify", feature = "toml"))]
    pub fn watch_config<P: AsRef<Path>>(
        self,
        path: P,
    ) -> Result<ConfigWatcherHandle, AdaptiveSessionError> {
        use notify::{Config as NotifyConfig, EventKind, RecommendedWatcher, Watcher};
        use std::sync::mpsc::channel;

        let path = path.as_ref().to_path_buf();
        let path_for_closure = path.clone();
        let guard = Arc::new(std::sync::Mutex::new(self));

        let (tx, rx) = channel();

        let mut watcher = RecommendedWatcher::new(
            move |res: Result<notify::Event, notify::Error>| {
                if let Ok(event) = res {
                    if matches!(event.kind, EventKind::Modify(_) | EventKind::Create(_))
                        && event.paths.iter().any(|p| p == &path_for_closure)
                    {
                        let _ = tx.send(());
                    }
                }
            },
            NotifyConfig::default().with_poll_interval(Duration::from_millis(500)),
        )
        .map_err(|e| AdaptiveSessionError::Storage(format!("failed to create watcher: {e}")))?;

        watcher
            .watch(&path, notify::RecursiveMode::NonRecursive)
            .map_err(|e| {
                AdaptiveSessionError::Storage(format!("failed to watch config file: {e}"))
            })?;

        let guard_clone = guard.clone();
        let path_clone = path.clone();
        let handle = std::thread::spawn(move || {
            while rx.recv().is_ok() {
                std::thread::sleep(Duration::from_millis(100));

                let mut guard = match guard_clone.lock() {
                    Ok(g) => g,
                    Err(_) => break,
                };

                if let Err(e) = guard.reload_config(&path_clone) {
                    eprintln!("Failed to reload adaptive config: {e}");
                }
            }
        });

        Ok(ConfigWatcherHandle {
            watcher: std::sync::Mutex::new(Some(watcher)),
            thread: std::sync::Mutex::new(Some(handle)),
            guard,
        })
    }
}

/// Configuration file format for AdaptiveGuard hot reload.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AdaptiveGuardConfig {
    /// Per-parameter safety bounds (min, max, max_step_delta).
    pub bounds: BTreeMap<String, ParameterBoundConfig>,
}

/// Serializable parameter bound configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParameterBoundConfig {
    /// Minimum permitted finite parameter value (inclusive).
    pub min: f64,
    /// Maximum permitted finite parameter value (inclusive).
    pub max: f64,
    /// Optional maximum absolute change allowed from the currently confirmed value in one proposal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_step_delta: Option<f64>,
}

impl ParameterBoundConfig {
    /// Converts to [`ParameterBound`], validating the values.
    pub fn to_parameter_bound(&self) -> Result<ParameterBound, AdaptiveError> {
        ParameterBound::new(self.min, self.max, self.max_step_delta)
    }
}

/// Handle for stopping a config file watcher.
#[cfg(all(feature = "notify", feature = "toml"))]
pub struct ConfigWatcherHandle {
    watcher: std::sync::Mutex<Option<notify::RecommendedWatcher>>,
    thread: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
    guard: Arc<std::sync::Mutex<AdaptiveGuard>>,
}

#[cfg(all(feature = "notify", feature = "toml"))]
impl ConfigWatcherHandle {
    /// Returns a reference to the inner guard for continued use.
    pub fn guard(&self) -> Arc<std::sync::Mutex<AdaptiveGuard>> {
        self.guard.clone()
    }

    /// Stops the watcher and waits for the background thread to finish.
    /// Returns the inner guard for continued use.
    pub fn stop(self) -> Result<AdaptiveGuard, AdaptiveSessionError> {
        let _ = self
            .watcher
            .lock()
            .map_err(|_| AdaptiveSessionError::Storage("watcher lock poisoned".to_string()))?
            .take();
        if let Some(handle) = self
            .thread
            .lock()
            .map_err(|_| AdaptiveSessionError::Storage("thread lock poisoned".to_string()))?
            .take()
        {
            handle.join().ok();
        }
        let guard = Arc::try_unwrap(self.guard)
            .map_err(|_| AdaptiveSessionError::Storage("failed to extract guard".to_string()))?
            .into_inner()
            .map_err(|_| AdaptiveSessionError::Storage("guard lock poisoned".to_string()))?;
        Ok(guard)
    }
}

#[cfg(test)]
mod tests {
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
        let tmp =
            std::env::temp_dir().join(format!("omega-guard-hot-reload-{}", crate::new_uuid()));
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
}
