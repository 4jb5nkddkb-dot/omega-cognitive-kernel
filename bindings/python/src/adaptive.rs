use omega_cognitive_kernel::adaptive::{
    AdaptiveConfig, AdaptiveMode, AdaptiveSessionError, DurableAdaptiveSession, ExecutionReceipt,
    FeedbackOutcome, FeedbackRequest, PolicySnapshot, ProposalRequest,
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
