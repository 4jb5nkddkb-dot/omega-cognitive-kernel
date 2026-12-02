use omega_cognitive_kernel::adaptive::{
    AdaptiveConfig, AdaptiveMode, AdaptiveSessionError, DurableAdaptiveSession, ExecutionReceipt,
    FeedbackOutcome, FeedbackRequest, ParameterBound, PolicySnapshot, ProposalDecision, ProposalRequest,
};
use omega_cognitive_kernel::persist::{FileStateStore, MemoryStateStore, StateStore};
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use std::collections::BTreeMap;
use std::path::PathBuf;

fn map_session_err(err: AdaptiveSessionError) -> PyErr {
    match err {
        AdaptiveSessionError::Protocol(p) => PyValueError::new_err(format!("{p:?}: {p}")),
        AdaptiveSessionError::Storage(msg) => PyRuntimeError::new_err(msg),
        other => PyRuntimeError::new_err(other.to_string()),
    }
}


fn parse_bounds_map(
    raw: BTreeMap<String, BTreeMap<String, f64>>,
) -> PyResult<BTreeMap<String, ParameterBound>> {
    let mut out = BTreeMap::new();
    for (name, spec) in raw {
        let min = spec.get("min").copied().ok_or_else(|| {
            PyValueError::new_err(format!("bound for '{name}' is missing required key 'min'"))
        })?;
        let max = spec.get("max").copied().ok_or_else(|| {
            PyValueError::new_err(format!("bound for '{name}' is missing required key 'max'"))
        })?;
        let max_step_delta = spec.get("max_step_delta").copied();
        let bound = ParameterBound::new(min, max, max_step_delta)
            .map_err(|e| PyValueError::new_err(format!("{e:?}: {e}")))?;
        out.insert(name, bound);
    }
    Ok(out)
}

fn parse_mode(mode: &str) -> PyResult<AdaptiveMode> {
    match mode.to_ascii_lowercase().as_str() {
        "keep" => Ok(AdaptiveMode::Keep),
        "shadow" => Ok(AdaptiveMode::Shadow),
        "active" => Ok(AdaptiveMode::Active),
        other => Err(PyValueError::new_err(format!(
            "unknown adaptive mode '{other}': expected 'keep', 'shadow', or 'active'"
        ))),
    }
}

fn make_store(state_path: Option<PathBuf>) -> Box<dyn StateStore> {
    match state_path {
        Some(path) => Box::new(FileStateStore::new(path)),
        None => Box::new(MemoryStateStore::new()),
    }
}

/// Python wrapper for `DurableAdaptiveSession` (Adaptive Kernel Protocol v1).
///
/// Defaults to `Keep` (`open_keep`) or non-executable `Shadow` (`open_shadow`).
/// Executable policy snapshots require explicit `open_active(...)`.
#[pyclass]
pub struct AdaptiveSession {
    inner: DurableAdaptiveSession,
}

#[pymethods]
impl AdaptiveSession {
    /// Opens a durable `Keep`-only session (in-memory when `state_path` is `None`).
    #[staticmethod]
    #[pyo3(signature = (baseline_params, state_path=None))]
    pub fn open_keep(
        baseline_params: BTreeMap<String, f64>,
        state_path: Option<PathBuf>,
    ) -> PyResult<Self> {
        let policy = PolicySnapshot::new(0, baseline_params)
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        let inner = DurableAdaptiveSession::open_keep(make_store(state_path), policy)
            .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        Ok(Self { inner })
    }

    /// Opens a durable `Shadow` session (proposals are non-executable).
    #[staticmethod]
    #[pyo3(signature = (baseline_params, state_path=None))]
    pub fn open_shadow(
        baseline_params: BTreeMap<String, f64>,
        state_path: Option<PathBuf>,
    ) -> PyResult<Self> {
        let policy = PolicySnapshot::new(0, baseline_params)
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        let inner = DurableAdaptiveSession::open_shadow(
            make_store(state_path),
            AdaptiveConfig::default(),
            policy,
        )
        .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        Ok(Self { inner })
    }

    /// Opens a durable `Active` session with explicit opt-in for immutable snapshots.
    #[staticmethod]
    #[pyo3(signature = (baseline_params, state_path=None))]
    pub fn open_active(
        baseline_params: BTreeMap<String, f64>,
        state_path: Option<PathBuf>,
    ) -> PyResult<Self> {
        let policy = PolicySnapshot::new(0, baseline_params)
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        let inner = DurableAdaptiveSession::open_active(
            make_store(state_path),
            AdaptiveConfig::default(),
            policy,
        )
        .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        Ok(Self { inner })
    }

    /// Submits an idempotent proposal request and returns the serialized JSON response.
    #[pyo3(signature = (request_id, proposal_id, request_digest, requested_mode, candidate_params=None))]
    pub fn propose(
        &mut self,
        request_id: String,
        proposal_id: String,
        request_digest: String,
        requested_mode: &str,
        candidate_params: Option<BTreeMap<String, f64>>,
    ) -> PyResult<String> {
        let req = ProposalRequest {
            request_id,
            proposal_id,
            request_digest,
            requested_mode: parse_mode(requested_mode)?,
            candidate_params,
        };
        let resp = self.inner.propose(req).map_err(map_session_err)?;
        serde_json::to_string(&resp).map_err(|e| PyRuntimeError::new_err(e.to_string()))
    }

    /// Acknowledges that the host applied an active proposal's exact full parameter snapshot.
    pub fn acknowledge_applied(
        &mut self,
        proposal_id: String,
        execution_id: String,
        applied_params: BTreeMap<String, f64>,
    ) -> PyResult<String> {
        let confirmed = self
            .inner
            .acknowledge_applied(ExecutionReceipt {
                proposal_id,
                execution_id,
                applied_params,
            })
            .map_err(map_session_err)?;
        serde_json::to_string(&confirmed).map_err(|e| PyRuntimeError::new_err(e.to_string()))
    }

    /// Records completed external outcome feedback for an applied execution.
    pub fn feedback_completed(
        &mut self,
        feedback_id: String,
        proposal_id: String,
        execution_id: String,
        reward: f64,
        error_delta: f64,
        risk_delta: f64,
    ) -> PyResult<String> {
        let receipt = self
            .inner
            .feedback(FeedbackRequest {
                feedback_id,
                proposal_id,
                execution_id,
                outcome: FeedbackOutcome::Completed {
                    reward,
                    error_delta,
                    risk_delta,
                },
            })
            .map_err(map_session_err)?;
        serde_json::to_string(&receipt).map_err(|e| PyRuntimeError::new_err(e.to_string()))
    }

    /// Reports an unknown external execution outcome, entering `ReconciliationRequired`.
    pub fn feedback_unknown(
        &mut self,
        feedback_id: String,
        proposal_id: String,
        execution_id: String,
    ) -> PyResult<String> {
        let receipt = self
            .inner
            .feedback(FeedbackRequest {
                feedback_id,
                proposal_id,
                execution_id,
                outcome: FeedbackOutcome::Unknown,
            })
            .map_err(map_session_err)?;
        serde_json::to_string(&receipt).map_err(|e| PyRuntimeError::new_err(e.to_string()))
    }

    /// Produces a bounded recovery recommendation under a strictly newer candidate version.
    pub fn recommend_recovery(&self, recovery_params: BTreeMap<String, f64>) -> PyResult<String> {
        let rec = self
            .inner
            .recommend_recovery(recovery_params)
            .map_err(map_session_err)?;
        serde_json::to_string(&rec).map_err(|e| PyRuntimeError::new_err(e.to_string()))
    }

    /// Returns the currently confirmed `PolicySnapshot` serialized as JSON.
    pub fn confirmed_policy_json(&self) -> PyResult<String> {
        serde_json::to_string(self.inner.confirmed_policy())
            .map_err(|e| PyRuntimeError::new_err(e.to_string()))
    }

    /// Returns whether active adaptation permission is granted for this session.
    pub fn active_permission_granted(&self) -> bool {
        self.inner.active_permission_granted()
    }

    /// Returns the active persisted snapshot schema version (currently `7`).
    pub fn schema_version(&self) -> u32 {
        self.inner.schema_version()
    }

    /// Sets hard safety bounds (`{"param": {"min": ..., "max": ..., "max_step_delta": ...}}`).
    pub fn set_parameter_bounds(
        &mut self,
        bounds: BTreeMap<String, BTreeMap<String, f64>>,
    ) -> PyResult<()> {
        let parsed = parse_bounds_map(bounds)?;
        self.inner
            .set_parameter_bounds(parsed)
            .map_err(map_session_err)
    }

    /// Exports Adaptive Kernel Protocol v1 operational metrics in Prometheus text format.
    pub fn to_prometheus_text(&self) -> String {
        self.inner.to_prometheus_text()
    }

    /// Context manager entry returning self.
    pub fn __enter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    /// Context manager exit; does not suppress exceptions.
    #[pyo3(signature = (_exc_type=None, _exc_val=None, _exc_tb=None))]
    pub fn __exit__(
        &mut self,
        _exc_type: Option<Bound<'_, PyAny>>,
        _exc_val: Option<Bound<'_, PyAny>>,
        _exc_tb: Option<Bound<'_, PyAny>>,
    ) -> bool {
        false
    }
}


fn mode_label(mode: AdaptiveMode) -> &'static str {
    match mode {
        AdaptiveMode::Keep => "keep",
        AdaptiveMode::Shadow => "shadow",
        AdaptiveMode::Active => "active",
        _ => "unknown",
    }
}

fn json_value_to_py(py: Python<'_>, value: &serde_json::Value) -> PyResult<Py<PyAny>> {
    let raw = serde_json::to_string(value).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
    let json_mod = py.import("json")?;
    let parsed = json_mod.call_method1("loads", (raw,))?;
    Ok(parsed.unbind())
}

/// High-level, batteries-included Python guardrail wrapping `DurableAdaptiveSession`.
///
/// Eliminates manual `request_id`/`proposal_id`/`execution_id` bookkeeping and JSON parsing
/// while preserving the full Adaptive Kernel Protocol v1 contract underneath.
#[pyclass]
pub struct AdaptiveGuard {
    inner: DurableAdaptiveSession,
    mode: AdaptiveMode,
    baseline_params: BTreeMap<String, f64>,
    current_params: BTreeMap<String, f64>,
    next_seq: u64,
    executions_by_proposal: BTreeMap<String, String>,
    proposals_emitted: u64,
    proposals_applied: u64,
    proposals_settled: u64,
}

fn parse_guard_seq(id: &str) -> Option<u64> {
    for prefix in ["guard-prop-", "guard-req-", "guard-exec-", "guard-fb-"] {
        if let Some(rest) = id.strip_prefix(prefix) {
            if let Ok(n) = rest.parse::<u64>() {
                return Some(n);
            }
        }
    }
    None
}

impl AdaptiveGuard {
    fn from_session(
        inner: DurableAdaptiveSession,
        mode: AdaptiveMode,
        baseline_params: BTreeMap<String, f64>,
    ) -> Self {
        let persisted = inner.machine().export_state();
        let mut max_seen = inner
            .machine()
            .revision()
            .max(inner.confirmed_policy().version);
        for id in persisted.proposals.keys() {
            if let Some(n) = parse_guard_seq(id) {
                max_seen = max_seen.max(n);
            }
        }
        for id in persisted.requests.keys() {
            if let Some(n) = parse_guard_seq(id) {
                max_seen = max_seen.max(n);
            }
        }
        for id in persisted.feedbacks.keys() {
            if let Some(n) = parse_guard_seq(id) {
                max_seen = max_seen.max(n);
            }
        }
        for id in &persisted.expired_tombstones {
            if let Some(n) = parse_guard_seq(id) {
                max_seen = max_seen.max(n);
            }
        }
        let current_params = inner.confirmed_policy().params.clone();
        Self {
            inner,
            mode,
            baseline_params,
            current_params,
            next_seq: max_seen.saturating_add(1),
            executions_by_proposal: BTreeMap::new(),
            proposals_emitted: 0,
            proposals_applied: 0,
            proposals_settled: 0,
        }
    }
}

#[pymethods]
impl AdaptiveGuard {
    /// Opens a `Keep`-only guard that freezes parameters at `baseline_params`.
    #[staticmethod]
    #[pyo3(signature = (baseline_params, state_path=None))]
    pub fn keep(
        baseline_params: BTreeMap<String, f64>,
        state_path: Option<PathBuf>,
    ) -> PyResult<Self> {
        let policy = PolicySnapshot::new(0, baseline_params.clone())
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        let inner = DurableAdaptiveSession::open_keep(make_store(state_path), policy)
            .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        Ok(Self::from_session(inner, AdaptiveMode::Keep, baseline_params))
    }

    /// Opens a safe `Shadow` guard: logs proposals without mutating `params()`.
    #[staticmethod]
    #[pyo3(signature = (baseline_params, state_path=None))]
    pub fn shadow(
        baseline_params: BTreeMap<String, f64>,
        state_path: Option<PathBuf>,
    ) -> PyResult<Self> {
        let policy = PolicySnapshot::new(0, baseline_params.clone())
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        let inner = DurableAdaptiveSession::open_shadow(
            make_store(state_path),
            AdaptiveConfig::default(),
            policy,
        )
        .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        Ok(Self::from_session(
            inner,
            AdaptiveMode::Shadow,
            baseline_params,
        ))
    }

    /// Opens an explicit `Active` guard that applies and acknowledges bounded snapshots.
    #[staticmethod]
    #[pyo3(signature = (baseline_params, state_path=None))]
    pub fn active(
        baseline_params: BTreeMap<String, f64>,
        state_path: Option<PathBuf>,
    ) -> PyResult<Self> {
        let policy = PolicySnapshot::new(0, baseline_params.clone())
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        let inner = DurableAdaptiveSession::open_active(
            make_store(state_path),
            AdaptiveConfig::default(),
            policy,
        )
        .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        Ok(Self::from_session(
            inner,
            AdaptiveMode::Active,
            baseline_params,
        ))
    }

    /// Returns a copy of the current host parameters (`baseline` in `keep`/`shadow`).
    pub fn params(&self) -> BTreeMap<String, f64> {
        self.current_params.clone()
    }

    /// Proposes a bounded parameter update; in `active` mode, applies and acknowledges it.
    ///
    /// Returns a Python `dict` with `decision`, `proposal_id`, `applied`, `params`,
    /// `candidate_snapshot`, and `confirmed_policy`.
    #[pyo3(signature = (candidate_params=None, request_digest=None))]
    pub fn propose_and_apply(
        &mut self,
        py: Python<'_>,
        candidate_params: Option<BTreeMap<String, f64>>,
        request_digest: Option<String>,
    ) -> PyResult<Py<PyAny>> {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);

        let request_id = format!("guard-req-{seq}");
        let proposal_id = format!("guard-prop-{seq}");
        let digest = request_digest.unwrap_or_else(|| format!("guard-digest-{seq}"));

        let resp = self
            .inner
            .propose(ProposalRequest {
                request_id,
                proposal_id,
                request_digest: digest,
                requested_mode: self.mode,
                candidate_params,
            })
            .map_err(map_session_err)?;

        if matches!(
            resp.decision,
            ProposalDecision::ShadowProposal | ProposalDecision::ActiveProposal
        ) {
            self.proposals_emitted = self.proposals_emitted.saturating_add(1);
        }

        let mut applied = false;
        let mut confirmed_policy_val = serde_json::Value::Null;

        if self.mode == AdaptiveMode::Active && resp.decision == ProposalDecision::ActiveProposal {
            if let (Some(pid), Some(snapshot)) =
                (resp.proposal_id.as_ref(), resp.candidate_snapshot.as_ref())
            {
                let execution_id = format!("guard-exec-{seq}");
                let next_params = snapshot.params.clone();
                let confirmed = self
                    .inner
                    .acknowledge_applied(ExecutionReceipt {
                        proposal_id: pid.clone(),
                        execution_id: execution_id.clone(),
                        applied_params: next_params.clone(),
                    })
                    .map_err(map_session_err)?;
                self.current_params = next_params;
                self.executions_by_proposal.insert(pid.clone(), execution_id);
                self.proposals_applied = self.proposals_applied.saturating_add(1);
                applied = true;
                confirmed_policy_val = serde_json::to_value(&confirmed)
                    .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
            }
        }

        let payload = serde_json::json!({
            "decision": resp.decision,
            "state": resp.state,
            "proposal_id": resp.proposal_id,
            "applied": applied,
            "params": self.current_params,
            "candidate_snapshot": resp.candidate_snapshot,
            "confirmed_policy": confirmed_policy_val,
        });
        json_value_to_py(py, &payload)
    }

    /// Records completed external outcome feedback for a previously applied proposal.
    #[pyo3(signature = (proposal_id, reward, error_delta=0.0, risk_delta=0.0))]
    pub fn record_outcome(
        &mut self,
        py: Python<'_>,
        proposal_id: String,
        reward: f64,
        error_delta: f64,
        risk_delta: f64,
    ) -> PyResult<Py<PyAny>> {
        let execution_id = self
            .executions_by_proposal
            .get(&proposal_id)
            .cloned()
            .ok_or_else(|| {
                PyValueError::new_err(format!(
                    "proposal_id '{proposal_id}' has no applied execution in this guard"
                ))
            })?;
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);

        let receipt = self
            .inner
            .feedback(FeedbackRequest {
                feedback_id: format!("guard-fb-{seq}"),
                proposal_id,
                execution_id,
                outcome: FeedbackOutcome::Completed {
                    reward,
                    error_delta,
                    risk_delta,
                },
            })
            .map_err(map_session_err)?;
        self.executions_by_proposal.remove(&receipt.proposal_id);
        self.proposals_settled = self.proposals_settled.saturating_add(1);
        let value =
            serde_json::to_value(&receipt).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        json_value_to_py(py, &value)
    }

    /// Reports an unknown external execution outcome, entering `ReconciliationRequired`.
    pub fn record_unknown(&mut self, py: Python<'_>, proposal_id: String) -> PyResult<Py<PyAny>> {
        let execution_id = self
            .executions_by_proposal
            .get(&proposal_id)
            .cloned()
            .ok_or_else(|| {
                PyValueError::new_err(format!(
                    "proposal_id '{proposal_id}' has no applied execution in this guard"
                ))
            })?;
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);

        let receipt = self
            .inner
            .feedback(FeedbackRequest {
                feedback_id: format!("guard-fb-{seq}"),
                proposal_id,
                execution_id,
                outcome: FeedbackOutcome::Unknown,
            })
            .map_err(map_session_err)?;
        self.executions_by_proposal.remove(&receipt.proposal_id);
        let value =
            serde_json::to_value(&receipt).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        json_value_to_py(py, &value)
    }

    /// Produces a monotonic recovery recommendation (defaults to `baseline_params`).
    #[pyo3(signature = (recovery_params=None))]
    pub fn recommend_recovery(
        &self,
        py: Python<'_>,
        recovery_params: Option<BTreeMap<String, f64>>,
    ) -> PyResult<Py<PyAny>> {
        let target = recovery_params.unwrap_or_else(|| self.baseline_params.clone());
        let rec = self
            .inner
            .recommend_recovery(target)
            .map_err(map_session_err)?;
        let value =
            serde_json::to_value(&rec).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        json_value_to_py(py, &value)
    }

    /// Configures hard safety bounds (`{"param": {"min": ..., "max": ..., "max_step_delta": ...}}`).
    pub fn set_bounds(&mut self, bounds: BTreeMap<String, BTreeMap<String, f64>>) -> PyResult<()> {
        let parsed = parse_bounds_map(bounds)?;
        self.inner
            .set_parameter_bounds(parsed)
            .map_err(map_session_err)
    }

    /// Exports Adaptive Kernel Protocol v1 operational metrics in Prometheus text format.
    pub fn to_prometheus_text(&self) -> String {
        self.inner.to_prometheus_text()
    }

    /// Returns a summary dictionary of guard mode, counters, and current/baseline parameters.
    pub fn stats(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let payload = serde_json::json!({
            "mode": mode_label(self.mode),
            "active_permission_granted": self.inner.active_permission_granted(),
            "schema_version": self.inner.schema_version(),
            "proposals_emitted": self.proposals_emitted,
            "proposals_applied": self.proposals_applied,
            "proposals_settled": self.proposals_settled,
            "current_params": self.current_params,
            "baseline_params": self.baseline_params,
        });
        json_value_to_py(py, &payload)
    }

    /// Context manager entry returning self.
    pub fn __enter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    /// Context manager exit; does not suppress exceptions.
    #[pyo3(signature = (_exc_type=None, _exc_val=None, _exc_tb=None))]
    pub fn __exit__(
        &mut self,
        _exc_type: Option<Bound<'_, PyAny>>,
        _exc_val: Option<Bound<'_, PyAny>>,
        _exc_tb: Option<Bound<'_, PyAny>>,
    ) -> bool {
        false
    }
}
