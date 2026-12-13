use omega_cognitive_kernel::adaptive::scoped::{aggregate_prometheus_text, safe_scope_filename};
use omega_cognitive_kernel::adaptive::{
    AdaptiveConfig, AdaptiveError, AdaptiveGuard as CoreAdaptiveGuard, AdaptiveMode,
    AdaptiveSessionError, DurableAdaptiveSession, ExecutionReceipt, FeedbackOutcome,
    FeedbackRequest, ParameterBound, PolicySnapshot, ProposalRequest,
};
use omega_cognitive_kernel::l0::{
    AttributionTracker as CoreAttributionTracker, AttributionTrackerConfig, HealthRegime,
    WitnessReceipt,
};
use omega_cognitive_kernel::persist::{FileStateStore, MemoryStateStore, StateStore};
use pyo3::exceptions::{PyKeyError, PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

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


fn parse_witness_receipt(py: Python<'_>, receipt: &Bound<'_, PyAny>) -> PyResult<WitnessReceipt> {
    let json_mod = py.import("json")?;
    let dumped: String = json_mod.call_method1("dumps", (receipt,))?.extract()?;
    serde_json::from_str(&dumped)
        .map_err(|e| PyValueError::new_err(format!("invalid witness_receipt payload: {e}")))
}

fn json_value_to_py(py: Python<'_>, value: &serde_json::Value) -> PyResult<Py<PyAny>> {
    let raw = serde_json::to_string(value).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
    let json_mod = py.import("json")?;
    let parsed = json_mod.call_method1("loads", (raw,))?;
    Ok(parsed.unbind())
}

fn map_guard_feedback_err(proposal_id: &str, err: AdaptiveSessionError) -> PyErr {
    match err {
        AdaptiveSessionError::Protocol(AdaptiveError::UnknownProposal) => PyValueError::new_err(
            format!("proposal_id '{proposal_id}' has no applied execution in this guard"),
        ),
        other => map_session_err(other),
    }
}

fn lock_guard<'a>(
    guard: &'a Mutex<CoreAdaptiveGuard>,
) -> PyResult<MutexGuard<'a, CoreAdaptiveGuard>> {
    guard
        .lock()
        .map_err(|_| PyRuntimeError::new_err("adaptive guard lock poisoned"))
}

/// High-level, batteries-included, thread-safe Python guardrail wrapping
/// `omega_cognitive_kernel::adaptive::AdaptiveGuard`.
///
/// Eliminates manual `request_id`/`proposal_id`/`execution_id` bookkeeping and JSON parsing
/// while preserving the full Adaptive Kernel Protocol v1 contract underneath.
#[pyclass]
pub struct AdaptiveGuard {
    inner: Arc<Mutex<CoreAdaptiveGuard>>,
}

#[pymethods]
impl AdaptiveGuard {
    /// Opens a `Keep`-only guard that freezes parameters at `baseline_params`.
    #[staticmethod]
    #[pyo3(signature = (baseline_params, state_path=None, bounds=None))]
    pub fn keep(
        baseline_params: BTreeMap<String, f64>,
        state_path: Option<PathBuf>,
        bounds: Option<BTreeMap<String, BTreeMap<String, f64>>>,
    ) -> PyResult<Self> {
        let parsed_bounds = bounds.map(parse_bounds_map).transpose()?;
        let inner = CoreAdaptiveGuard::keep(make_store(state_path), baseline_params, parsed_bounds)
            .map_err(map_session_err)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(inner)),
        })
    }

    /// Opens a safe `Shadow` guard: logs proposals without mutating `params()`.
    #[staticmethod]
    #[pyo3(signature = (baseline_params, state_path=None, bounds=None))]
    pub fn shadow(
        baseline_params: BTreeMap<String, f64>,
        state_path: Option<PathBuf>,
        bounds: Option<BTreeMap<String, BTreeMap<String, f64>>>,
    ) -> PyResult<Self> {
        let parsed_bounds = bounds.map(parse_bounds_map).transpose()?;
        let inner =
            CoreAdaptiveGuard::shadow(make_store(state_path), baseline_params, parsed_bounds)
                .map_err(map_session_err)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(inner)),
        })
    }

    /// Opens an explicit `Active` guard that applies and acknowledges bounded snapshots.
    #[staticmethod]
    #[pyo3(signature = (baseline_params, state_path=None, bounds=None))]
    pub fn active(
        baseline_params: BTreeMap<String, f64>,
        state_path: Option<PathBuf>,
        bounds: Option<BTreeMap<String, BTreeMap<String, f64>>>,
    ) -> PyResult<Self> {
        let parsed_bounds = bounds.map(parse_bounds_map).transpose()?;
        let inner =
            CoreAdaptiveGuard::active(make_store(state_path), baseline_params, parsed_bounds)
                .map_err(map_session_err)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(inner)),
        })
    }

    /// Returns a copy of the current host parameters (`baseline` in `keep`/`shadow`).
    pub fn params(&self) -> PyResult<BTreeMap<String, f64>> {
        Ok(lock_guard(&self.inner)?.params().clone())
    }

    /// Clamps `params` against configured `ParameterBound`s relative to `self.params()`.
    pub fn clamp_params(&self, params: BTreeMap<String, f64>) -> PyResult<BTreeMap<String, f64>> {
        lock_guard(&self.inner)?
            .clamp_params(params)
            .map_err(map_session_err)
    }

    /// Proposes a bounded parameter update; in `active` mode, applies and acknowledges it.
    ///
    /// When `clamp=True`, `candidate_params` are clamped to configured bounds before submission.
    /// Returns a Python `dict` with `decision`, `proposal_id`, `applied`, `params`,
    /// `candidate_snapshot`, and `confirmed_policy`.
    #[pyo3(signature = (candidate_params=None, request_digest=None, clamp=false))]
    pub fn propose_and_apply(
        &self,
        py: Python<'_>,
        candidate_params: Option<BTreeMap<String, f64>>,
        request_digest: Option<String>,
        clamp: bool,
    ) -> PyResult<Py<PyAny>> {
        let res = lock_guard(&self.inner)?
            .propose_and_apply(candidate_params, request_digest, clamp)
            .map_err(map_session_err)?;
        let payload =
            serde_json::to_value(&res).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        json_value_to_py(py, &payload)
    }

    /// Records completed external outcome feedback for a previously applied proposal.
    #[pyo3(signature = (proposal_id, reward, error_delta=0.0, risk_delta=0.0))]
    pub fn record_outcome(
        &self,
        py: Python<'_>,
        proposal_id: String,
        reward: f64,
        error_delta: f64,
        risk_delta: f64,
    ) -> PyResult<Py<PyAny>> {
        let receipt = lock_guard(&self.inner)?
            .record_outcome(&proposal_id, reward, error_delta, risk_delta)
            .map_err(|e| map_guard_feedback_err(&proposal_id, e))?;
        let value =
            serde_json::to_value(&receipt).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        json_value_to_py(py, &value)
    }

    /// Reports an unknown external execution outcome, entering `ReconciliationRequired`.
    pub fn record_unknown(&self, py: Python<'_>, proposal_id: String) -> PyResult<Py<PyAny>> {
        let receipt = lock_guard(&self.inner)?
            .record_unknown(&proposal_id)
            .map_err(|e| map_guard_feedback_err(&proposal_id, e))?;
        let value =
            serde_json::to_value(&receipt).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        json_value_to_py(py, &value)
    }

    /// Records a verified `shan_again` witness receipt and anchors proven parameters.
    #[pyo3(signature = (receipt, anchored_params=None))]
    pub fn record_witness(
        &self,
        py: Python<'_>,
        receipt: &Bound<'_, PyAny>,
        anchored_params: Option<BTreeMap<String, f64>>,
    ) -> PyResult<()> {
        let parsed = parse_witness_receipt(py, receipt)?;
        lock_guard(&self.inner)?
            .record_witness(parsed, anchored_params)
            .map_err(map_session_err)
    }

    /// Returns the latest verified `shan_again` anchor parameters, or `None`.
    pub fn witness_anchor_params(&self) -> PyResult<Option<BTreeMap<String, f64>>> {
        Ok(lock_guard(&self.inner)?.witness_anchor_params().cloned())
    }

    /// Returns the append-only list of recorded witness receipt dicts.
    pub fn witness_history(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let value = serde_json::to_value(lock_guard(&self.inner)?.witness_history())
            .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        json_value_to_py(py, &value)
    }

    /// Produces a monotonic recovery recommendation (prefers `witness_anchor_params`, else `baseline_params`).
    #[pyo3(signature = (recovery_params=None))]
    pub fn recommend_recovery(
        &self,
        py: Python<'_>,
        recovery_params: Option<BTreeMap<String, f64>>,
    ) -> PyResult<Py<PyAny>> {
        let rec = lock_guard(&self.inner)?
            .recommend_recovery(recovery_params)
            .map_err(map_session_err)?;
        let value =
            serde_json::to_value(&rec).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        json_value_to_py(py, &value)
    }

    /// Configures hard safety bounds (`{"param": {"min": ..., "max": ..., "max_step_delta": ...}}`).
    pub fn set_bounds(&self, bounds: BTreeMap<String, BTreeMap<String, f64>>) -> PyResult<()> {
        let parsed = parse_bounds_map(bounds)?;
        lock_guard(&self.inner)?
            .set_bounds(parsed)
            .map_err(map_session_err)
    }

    /// Exports Adaptive Kernel Protocol v1 operational metrics in Prometheus text format.
    pub fn to_prometheus_text(&self) -> PyResult<String> {
        Ok(lock_guard(&self.inner)?.to_prometheus_text())
    }

    /// Returns a summary dictionary of guard mode, counters, and current/baseline parameters.
    pub fn stats(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let payload = serde_json::to_value(lock_guard(&self.inner)?.stats())
            .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        json_value_to_py(py, &payload)
    }

    /// Context manager entry returning self.
    pub fn __enter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    /// Context manager exit; does not suppress exceptions.
    #[pyo3(signature = (_exc_type=None, _exc_val=None, _exc_tb=None))]
    pub fn __exit__(
        &self,
        _exc_type: Option<Bound<'_, PyAny>>,
        _exc_val: Option<Bound<'_, PyAny>>,
        _exc_tb: Option<Bound<'_, PyAny>>,
    ) -> bool {
        false
    }
}

/// Thread-safe multi-route namespace manager isolating one `AdaptiveGuard` per scope.
///
/// Backed by Rust core `omega_cognitive_kernel::adaptive::scoped` filename sanitization,
/// per-scope `AdaptiveGuard` state machines, and aggregated Prometheus exposition.
#[pyclass]
pub struct ScopedAdaptiveGuard {
    state_dir: Option<PathBuf>,
    guards: Mutex<BTreeMap<String, Arc<Mutex<CoreAdaptiveGuard>>>>,
}

impl ScopedAdaptiveGuard {
    fn get_scope_handle(&self, scope: &str) -> PyResult<Arc<Mutex<CoreAdaptiveGuard>>> {
        let map = self
            .guards
            .lock()
            .map_err(|_| PyRuntimeError::new_err("scoped guard registry lock poisoned"))?;
        map.get(scope)
            .cloned()
            .ok_or_else(|| PyKeyError::new_err(format!("unregistered guard scope: '{scope}'")))
    }
}

#[pymethods]
impl ScopedAdaptiveGuard {
    /// Creates a `ScopedAdaptiveGuard`, optionally persisting each scope in `state_dir`.
    #[new]
    #[pyo3(signature = (state_dir=None))]
    pub fn new(state_dir: Option<PathBuf>) -> PyResult<Self> {
        omega_cognitive_kernel::adaptive::ScopedAdaptiveGuard::new(state_dir.clone())
            .map_err(map_session_err)?;
        Ok(Self {
            state_dir,
            guards: Mutex::new(BTreeMap::new()),
        })
    }

    /// Creates or reloads an isolated `AdaptiveGuard` for `scope` and returns a live handle.
    #[pyo3(signature = (scope, baseline, mode="shadow", bounds=None))]
    pub fn register(
        &self,
        scope: String,
        baseline: BTreeMap<String, f64>,
        mode: &str,
        bounds: Option<BTreeMap<String, BTreeMap<String, f64>>>,
    ) -> PyResult<AdaptiveGuard> {
        let filename =
            safe_scope_filename(&scope).map_err(|e| PyValueError::new_err(e.to_string()))?;
        let parsed_mode = parse_mode(mode)?;
        let parsed_bounds = bounds.map(parse_bounds_map).transpose()?;
        let mut map = self
            .guards
            .lock()
            .map_err(|_| PyRuntimeError::new_err("scoped guard registry lock poisoned"))?;
        if self.state_dir.is_some() {
            for existing_scope in map.keys() {
                if existing_scope != &scope
                    && safe_scope_filename(existing_scope).ok().as_deref()
                        == Some(filename.as_str())
                {
                    return Err(PyValueError::new_err(format!(
                        "scope '{scope}' collides with existing scope '{existing_scope}' on state file '{filename}'"
                    )));
                }
            }
        }
        let store: Box<dyn StateStore> = match self.state_dir {
            Some(ref dir) => Box::new(FileStateStore::new(dir.join(filename))),
            None => Box::new(MemoryStateStore::new()),
        };
        let core = CoreAdaptiveGuard::open(store, parsed_mode, baseline, parsed_bounds)
            .map_err(map_session_err)?;
        let handle = Arc::new(Mutex::new(core));
        map.insert(scope, Arc::clone(&handle));
        Ok(AdaptiveGuard { inner: handle })
    }

    /// Returns the live `AdaptiveGuard` handle registered under `scope` (raises `KeyError` if missing).
    pub fn guard(&self, scope: &str) -> PyResult<AdaptiveGuard> {
        let handle = self.get_scope_handle(scope)?;
        Ok(AdaptiveGuard { inner: handle })
    }

    /// Removes `scope` from the manager, returning `True` if it was registered.
    pub fn remove(&self, scope: &str) -> PyResult<bool> {
        let mut map = self
            .guards
            .lock()
            .map_err(|_| PyRuntimeError::new_err("scoped guard registry lock poisoned"))?;
        Ok(map.remove(scope).is_some())
    }

    /// Returns all registered scope names in sorted order.
    pub fn scopes(&self) -> PyResult<Vec<String>> {
        let map = self
            .guards
            .lock()
            .map_err(|_| PyRuntimeError::new_err("scoped guard registry lock poisoned"))?;
        Ok(map.keys().cloned().collect())
    }

    /// Returns the current confirmed parameters for `scope`.
    pub fn params(&self, scope: &str) -> PyResult<BTreeMap<String, f64>> {
        let handle = self.get_scope_handle(scope)?;
        let result = lock_guard(&handle)?.params().clone();
        Ok(result)
    }

    /// Configures hard safety bounds for `scope`.
    pub fn set_bounds(
        &self,
        scope: &str,
        bounds: BTreeMap<String, BTreeMap<String, f64>>,
    ) -> PyResult<()> {
        let parsed = parse_bounds_map(bounds)?;
        let handle = self.get_scope_handle(scope)?;
        let mut guard = lock_guard(&handle)?;
        guard.set_bounds(parsed).map_err(map_session_err)
    }

    /// Proposes (and in `active` mode applies) a parameter update for `scope`.
    #[pyo3(signature = (scope, candidate_params=None, request_digest=None, clamp=false))]
    pub fn propose_and_apply(
        &self,
        py: Python<'_>,
        scope: &str,
        candidate_params: Option<BTreeMap<String, f64>>,
        request_digest: Option<String>,
        clamp: bool,
    ) -> PyResult<Py<PyAny>> {
        let handle = self.get_scope_handle(scope)?;
        let res = lock_guard(&handle)?
            .propose_and_apply(candidate_params, request_digest, clamp)
            .map_err(map_session_err)?;
        let payload =
            serde_json::to_value(&res).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        json_value_to_py(py, &payload)
    }

    /// Records completed outcome feedback for a previously applied proposal in `scope`.
    #[pyo3(signature = (scope, proposal_id, reward, error_delta=0.0, risk_delta=0.0))]
    pub fn record_outcome(
        &self,
        py: Python<'_>,
        scope: &str,
        proposal_id: String,
        reward: f64,
        error_delta: f64,
        risk_delta: f64,
    ) -> PyResult<Py<PyAny>> {
        let handle = self.get_scope_handle(scope)?;
        let receipt = lock_guard(&handle)?
            .record_outcome(&proposal_id, reward, error_delta, risk_delta)
            .map_err(|e| map_guard_feedback_err(&proposal_id, e))?;
        let value =
            serde_json::to_value(&receipt).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        json_value_to_py(py, &value)
    }

    /// Reports an unknown external execution outcome for `proposal_id` in `scope`.
    pub fn record_unknown(
        &self,
        py: Python<'_>,
        scope: &str,
        proposal_id: String,
    ) -> PyResult<Py<PyAny>> {
        let handle = self.get_scope_handle(scope)?;
        let receipt = lock_guard(&handle)?
            .record_unknown(&proposal_id)
            .map_err(|e| map_guard_feedback_err(&proposal_id, e))?;
        let value =
            serde_json::to_value(&receipt).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        json_value_to_py(py, &value)
    }

    /// Records a verified `shan_again` witness receipt for `scope` and anchors proven parameters.
    #[pyo3(signature = (scope, receipt, anchored_params=None))]
    pub fn record_witness(
        &self,
        py: Python<'_>,
        scope: &str,
        receipt: &Bound<'_, PyAny>,
        anchored_params: Option<BTreeMap<String, f64>>,
    ) -> PyResult<()> {
        let parsed = parse_witness_receipt(py, receipt)?;
        let handle = self.get_scope_handle(scope)?;
        let res = lock_guard(&handle)?
            .record_witness(parsed, anchored_params)
            .map_err(map_session_err);
        res
    }

    /// Returns the latest verified `shan_again` anchor parameters for `scope`, or `None`.
    pub fn witness_anchor_params(&self, scope: &str) -> PyResult<Option<BTreeMap<String, f64>>> {
        let handle = self.get_scope_handle(scope)?;
        let anchored = lock_guard(&handle)?.witness_anchor_params().cloned();
        Ok(anchored)
    }

    /// Returns the append-only list of recorded witness receipt dicts for `scope`.
    pub fn witness_history(&self, py: Python<'_>, scope: &str) -> PyResult<Py<PyAny>> {
        let handle = self.get_scope_handle(scope)?;
        let value = serde_json::to_value(lock_guard(&handle)?.witness_history())
            .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        json_value_to_py(py, &value)
    }

    /// Produces a monotonic recovery recommendation for `scope`.
    #[pyo3(signature = (scope, recovery_params=None))]
    pub fn recommend_recovery(
        &self,
        py: Python<'_>,
        scope: &str,
        recovery_params: Option<BTreeMap<String, f64>>,
    ) -> PyResult<Py<PyAny>> {
        let handle = self.get_scope_handle(scope)?;
        let rec = lock_guard(&handle)?
            .recommend_recovery(recovery_params)
            .map_err(map_session_err)?;
        let value =
            serde_json::to_value(&rec).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        json_value_to_py(py, &value)
    }

    /// Returns the summary stats dictionary for `scope`.
    pub fn stats(&self, py: Python<'_>, scope: &str) -> PyResult<Py<PyAny>> {
        let handle = self.get_scope_handle(scope)?;
        let payload = serde_json::to_value(lock_guard(&handle)?.stats())
            .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        json_value_to_py(py, &payload)
    }

    /// Returns a mapping of every registered scope to its summary stats dictionary.
    pub fn all_stats(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let entries: Vec<(String, Arc<Mutex<CoreAdaptiveGuard>>)> = {
            let map = self
                .guards
                .lock()
                .map_err(|_| PyRuntimeError::new_err("scoped guard registry lock poisoned"))?;
            map.iter()
                .map(|(k, v)| (k.clone(), Arc::clone(v)))
                .collect()
        };
        let mut stats_map = serde_json::Map::new();
        for (scope, handle) in entries {
            let stats_val = serde_json::to_value(lock_guard(&handle)?.stats())
                .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
            stats_map.insert(scope, stats_val);
        }
        json_value_to_py(py, &serde_json::Value::Object(stats_map))
    }

    /// Aggregates Prometheus exposition across all scopes with `scope="..."` labels.
    pub fn to_prometheus_text(&self) -> PyResult<String> {
        let entries: Vec<(String, Arc<Mutex<CoreAdaptiveGuard>>)> = {
            let map = self
                .guards
                .lock()
                .map_err(|_| PyRuntimeError::new_err("scoped guard registry lock poisoned"))?;
            map.iter()
                .map(|(k, v)| (k.clone(), Arc::clone(v)))
                .collect()
        };
        let mut rendered = Vec::with_capacity(entries.len());
        for (scope, handle) in entries {
            let text = lock_guard(&handle)?.to_prometheus_text();
            rendered.push((scope, text));
        }
        Ok(aggregate_prometheus_text(
            rendered
                .iter()
                .map(|(scope, text)| (scope.as_str(), text.as_str())),
        ))
    }

    /// Context manager entry returning self.
    pub fn __enter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    /// Context manager exit; does not suppress exceptions.
    #[pyo3(signature = (_exc_type=None, _exc_val=None, _exc_tb=None))]
    pub fn __exit__(
        &self,
        _exc_type: Option<Bound<'_, PyAny>>,
        _exc_val: Option<Bound<'_, PyAny>>,
        _exc_tb: Option<Bound<'_, PyAny>>,
    ) -> bool {
        false
    }
}


/// Thread-safe Rust-core error attribution classifier (`none`/`sensor`/`model`/`input`)
/// and `shan`/`not_shan` hysteresis streak tracker.
#[pyclass]
pub struct AttributionTracker {
    inner: Mutex<CoreAttributionTracker>,
}

#[pymethods]
impl AttributionTracker {
    #[new]
    #[pyo3(signature = (
        min_sensor_confidence=0.50,
        healthy_error_threshold=0.35,
        enter_not_shan_streak=2,
        recover_shan_streak=3
    ))]
    pub fn new(
        min_sensor_confidence: f64,
        healthy_error_threshold: f64,
        enter_not_shan_streak: u32,
        recover_shan_streak: u32,
    ) -> PyResult<Self> {
        if !min_sensor_confidence.is_finite() || !healthy_error_threshold.is_finite() {
            return Err(PyValueError::new_err(
                "attribution thresholds must be finite floats",
            ));
        }
        let cfg = AttributionTrackerConfig {
            min_sensor_confidence,
            healthy_error_threshold,
            enter_not_shan_streak,
            recover_shan_streak,
        };
        Ok(Self {
            inner: Mutex::new(CoreAttributionTracker::new(cfg)),
        })
    }

    /// Classifies `(error, sensor_confidence, input_valid)` and advances the `shan`/`not_shan` streak.
    #[pyo3(signature = (error, sensor_confidence=1.0, input_valid=true))]
    pub fn observe(
        &self,
        py: Python<'_>,
        error: f64,
        sensor_confidence: f64,
        input_valid: bool,
    ) -> PyResult<Py<PyAny>> {
        let snap = self
            .inner
            .lock()
            .map_err(|_| PyRuntimeError::new_err("attribution tracker lock poisoned"))?
            .observe_metrics(error, sensor_confidence, input_valid);
        let value =
            serde_json::to_value(&snap).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        json_value_to_py(py, &value)
    }

    /// Sets the external anchor hash attached to emitted witness receipts.
    pub fn set_anchor_hash(&self, anchor_hash: &str) -> PyResult<()> {
        self.inner
            .lock()
            .map_err(|_| PyRuntimeError::new_err("attribution tracker lock poisoned"))?
            .set_anchor_hash(anchor_hash);
        Ok(())
    }

    /// Records a boundary/guard wall hit for the active episode.
    pub fn record_wall_hit(&self, wall: &str) -> PyResult<()> {
        self.inner
            .lock()
            .map_err(|_| PyRuntimeError::new_err("attribution tracker lock poisoned"))?
            .record_wall_hit(wall);
        Ok(())
    }

    /// Marks the active `not_shan` episode as calibrated and verified.
    #[pyo3(signature = (note, verified=true))]
    pub fn mark_calibrated(&self, note: &str, verified: bool) -> PyResult<()> {
        self.inner
            .lock()
            .map_err(|_| PyRuntimeError::new_err("attribution tracker lock poisoned"))?
            .mark_calibrated(note, verified);
        Ok(())
    }

    /// Returns the active regime (`"shan"`, `"not_shan"`, or `"shan_again"`).
    pub fn regime(&self) -> PyResult<&'static str> {
        let r = self
            .inner
            .lock()
            .map_err(|_| PyRuntimeError::new_err("attribution tracker lock poisoned"))?
            .regime();
        Ok(match r {
            HealthRegime::Shan => "shan",
            HealthRegime::NotShan => "not_shan",
            HealthRegime::ShanAgain => "shan_again",
        })
    }

    /// Returns `true` when operating in a steady regime (`"shan"` or `"shan_again"`).
    pub fn is_steady(&self) -> PyResult<bool> {
        Ok(self
            .inner
            .lock()
            .map_err(|_| PyRuntimeError::new_err("attribution tracker lock poisoned"))?
            .is_steady())
    }

    /// Returns the total completed `not_shan` -> `shan_again` witness cycles.
    pub fn witness_cycles(&self) -> PyResult<u32> {
        Ok(self
            .inner
            .lock()
            .map_err(|_| PyRuntimeError::new_err("attribution tracker lock poisoned"))?
            .witness_cycles())
    }

    /// Returns the current consecutive healthy step streak.
    pub fn good_streak(&self) -> PyResult<u32> {
        Ok(self
            .inner
            .lock()
            .map_err(|_| PyRuntimeError::new_err("attribution tracker lock poisoned"))?
            .good_streak())
    }

    /// Returns the current consecutive unhealthy step streak.
    pub fn bad_streak(&self) -> PyResult<u32> {
        Ok(self
            .inner
            .lock()
            .map_err(|_| PyRuntimeError::new_err("attribution tracker lock poisoned"))?
            .bad_streak())
    }
}
