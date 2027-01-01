//! `AgentRuntimeV8` Python SDK (`v8.0` Phase 1):
//! - Durable multi-repository autonomous fleet queue (`FleetJobStore`)
//! - Bounded concurrent `FleetScheduler` with per-repo exclusive locks, global KillSwitch,
//!   and cumulative fleet token/cost budget caps.

use crate::agent_v7::json_value_to_py;
use crate::error::{PyResult, PythonBindingError};
use omega_cognitive_kernel::agent::{
    parse_autonomy_level, FederatedAgentRegistry, FederatedDispatchRequest,
    FederatedGovernancePolicy, FederatedPeerSpec, FleetExecutionOutput, FleetJobEngine,
    FleetJobExecutor, FleetJobPriority, FleetJobSpec, FleetJobStore, FleetScheduler,
    FleetSchedulerConfig,
};
use omega_cognitive_kernel::contracts::AutonomyLevel;
use omega_cognitive_kernel::error::OmegaError;
use pyo3::prelude::*;
use pyo3::types::PyDict;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// High-level `v8.0` Autonomous Fleet & Federated Control Plane facade for Python.
#[pyclass]
pub struct AgentRuntimeV8 {
    store: Arc<FleetJobStore>,
    federation: Arc<FederatedAgentRegistry>,
    default_level: AutonomyLevel,
    kill_switch: Arc<AtomicBool>,
}

#[pymethods]
impl AgentRuntimeV8 {
    /// Opens or creates a durable `FleetJobStore` at `store_path` with a Federated A2A registry.
    #[new]
    #[pyo3(signature = (
        store_path,
        autonomy_level = "l2_bounded_reversible",
        require_multi_role_audit = false,
        require_hard_sandbox = false
    ))]
    pub fn new(
        store_path: PathBuf,
        autonomy_level: &str,
        require_multi_role_audit: bool,
        require_hard_sandbox: bool,
    ) -> PyResult<Self> {
        crate::warn_deprecated_runtime("AgentRuntimeV8");
        let level = parse_autonomy_level(autonomy_level).map_err(PythonBindingError::from)?;
        let store = Arc::new(FleetJobStore::open(&store_path).map_err(PythonBindingError::from)?);
        let federation = Arc::new(FederatedAgentRegistry::new(FederatedGovernancePolicy {
            require_multi_role_audit,
            require_hard_sandbox,
            ..FederatedGovernancePolicy::default()
        }));
        Ok(Self {
            store,
            federation,
            default_level: level,
            kill_switch: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Returns the configured default autonomy level string.
    #[getter]
    pub fn autonomy_level(&self) -> &'static str {
        self.default_level.as_str()
    }

    /// Returns `True` when the global Fleet KillSwitch is tripped.
    #[getter]
    pub fn kill_switch_tripped(&self) -> bool {
        self.kill_switch.load(Ordering::SeqCst)
    }

    /// Trips the global Fleet KillSwitch fail-closed, halting running & queued jobs.
    pub fn fleet_trip_kill_switch(&self) {
        self.kill_switch.store(true, Ordering::SeqCst);
    }

    /// Clears the global Fleet KillSwitch after operator verification.
    pub fn fleet_reset_kill_switch(&self) {
        self.kill_switch.store(false, Ordering::SeqCst);
    }

    /// Enqueues a new repository job into the durable fleet queue.
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (
        job_id,
        repo_root,
        objective,
        test_command,
        engine = "multi_role",
        priority = "normal",
        max_turns = 8,
        sandbox_mode = "strict",
        max_tokens = None,
        max_cost_micros = None,
        autonomy_level = None,
        max_retries = 1
    ))]
    pub fn fleet_enqueue(
        &self,
        py: Python<'_>,
        job_id: String,
        repo_root: PathBuf,
        objective: String,
        test_command: Vec<String>,
        engine: &str,
        priority: &str,
        max_turns: usize,
        sandbox_mode: &str,
        max_tokens: Option<u64>,
        max_cost_micros: Option<u64>,
        autonomy_level: Option<&str>,
        max_retries: u32,
    ) -> PyResult<Py<PyAny>> {
        let engine = FleetJobEngine::parse(engine).map_err(PythonBindingError::from)?;
        let priority = FleetJobPriority::parse(priority).map_err(PythonBindingError::from)?;
        let level = match autonomy_level {
            Some(raw) => parse_autonomy_level(raw).map_err(PythonBindingError::from)?,
            None => self.default_level,
        };
        let spec = FleetJobSpec {
            job_id,
            repo_root,
            objective,
            test_command,
            engine,
            autonomy_level: level,
            priority,
            max_turns,
            max_tokens,
            max_cost_micros,
            sandbox_mode: sandbox_mode.to_string(),
            max_retries,
        };
        let store = Arc::clone(&self.store);
        let record = py.detach(move || store.enqueue(spec).map_err(PythonBindingError::from))?;
        let val = serde_json::to_value(&record)?;
        json_value_to_py(py, &val)
    }

    /// Lists all persisted fleet jobs ordered by priority and creation time.
    pub fn fleet_list(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let store = Arc::clone(&self.store);
        let items = py.detach(move || store.list());
        let val = serde_json::to_value(&items)?;
        json_value_to_py(py, &val)
    }

    /// Fetches a single fleet job record by `job_id`, or `None` if absent.
    pub fn fleet_get(&self, py: Python<'_>, job_id: String) -> PyResult<Option<Py<PyAny>>> {
        let store = Arc::clone(&self.store);
        let item = py.detach(move || store.get(&job_id));
        match item {
            Some(rec) => {
                let val = serde_json::to_value(&rec)?;
                Ok(Some(json_value_to_py(py, &val)?))
            }
            None => Ok(None),
        }
    }

    /// Returns aggregate fleet queue status counts.
    pub fn fleet_summary(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let store = Arc::clone(&self.store);
        let summary = py.detach(move || store.summary());
        let val = serde_json::to_value(&summary)?;
        json_value_to_py(py, &val)
    }

    /// Cancels a non-terminal fleet job fail-closed.
    #[pyo3(signature = (job_id, reason = "canceled by operator"))]
    pub fn fleet_cancel(
        &self,
        py: Python<'_>,
        job_id: String,
        reason: &str,
    ) -> PyResult<Py<PyAny>> {
        let store = Arc::clone(&self.store);
        let reason_owned = reason.to_string();
        let rec = py.detach(move || {
            store
                .cancel(&job_id, &reason_owned)
                .map_err(PythonBindingError::from)
        })?;
        let val = serde_json::to_value(&rec)?;
        json_value_to_py(py, &val)
    }

    /// Recovers any crash-interrupted `Running` jobs back into `Queued` (or `Failed` past retries).
    pub fn fleet_recover(&self, py: Python<'_>) -> PyResult<usize> {
        let store = Arc::clone(&self.store);
        py.detach(move || {
            store
                .recover_interrupted_jobs()
                .map_err(PythonBindingError::from)
        })
    }

    /// Drains pending fleet jobs concurrently using a Python executor callback.
    ///
    /// `executor_callback(job_dict)` must return a `dict` with keys:
    /// `succeeded` (`bool`), optional `tokens_used` (`int`), `cost_micros` (`int`),
    /// `audit_chain_hash` (`str | None`), `summary` (`str`), `error` (`str | None`).
    #[pyo3(signature = (
        executor_callback,
        max_concurrency = 2,
        max_fleet_tokens = None,
        max_fleet_cost_micros = None
    ))]
    pub fn fleet_run_batch_callback(
        &self,
        py: Python<'_>,
        executor_callback: Py<PyAny>,
        max_concurrency: usize,
        max_fleet_tokens: Option<u64>,
        max_fleet_cost_micros: Option<u64>,
    ) -> PyResult<Py<PyAny>> {
        let store = Arc::clone(&self.store);
        let kill_switch = Arc::clone(&self.kill_switch);
        let cb = Arc::new(executor_callback);
        let executor: FleetJobExecutor = Arc::new(move |job, _hooks| {
            let job_val = serde_json::to_value(job)
                .map_err(|e| OmegaError::Config(format!("serialize fleet job: {e}")))?;
            Python::attach(|py| {
                let py_job = json_value_to_py(py, &job_val).map_err(|e| {
                    OmegaError::Config(format!("convert fleet job to Python dict: {e}"))
                })?;
                let res = cb.call1(py, (py_job,)).map_err(|e| {
                    OmegaError::ExecutionBlocked(format!("Python fleet executor failed: {e}"))
                })?;
                let dict = res.bind(py).cast::<PyDict>().map_err(|_| {
                    OmegaError::Config("Python fleet executor must return a dict".into())
                })?;
                let succeeded: bool = dict
                    .get_item("succeeded")
                    .ok()
                    .flatten()
                    .and_then(|v| v.extract().ok())
                    .unwrap_or(false);
                let tokens_used: u64 = dict
                    .get_item("tokens_used")
                    .ok()
                    .flatten()
                    .and_then(|v| v.extract().ok())
                    .unwrap_or(0);
                let cost_micros: u64 = dict
                    .get_item("cost_micros")
                    .ok()
                    .flatten()
                    .and_then(|v| v.extract().ok())
                    .unwrap_or(0);
                let audit_chain_hash: Option<String> = dict
                    .get_item("audit_chain_hash")
                    .ok()
                    .flatten()
                    .and_then(|v| v.extract().ok());
                let summary: String = dict
                    .get_item("summary")
                    .ok()
                    .flatten()
                    .and_then(|v| v.extract().ok())
                    .unwrap_or_else(|| "completed".into());
                let error: Option<String> = dict
                    .get_item("error")
                    .ok()
                    .flatten()
                    .and_then(|v| v.extract().ok());
                Ok(FleetExecutionOutput {
                    succeeded,
                    tokens_used,
                    cost_micros,
                    audit_chain_hash,
                    summary,
                    error,
                })
            })
        });
        let report = py.detach(move || {
            let sched = FleetScheduler::new(
                store,
                FleetSchedulerConfig {
                    max_concurrency,
                    max_fleet_tokens,
                    max_fleet_cost_micros,
                    llm: None,
                },
            )
            .with_kill_switch(kill_switch);
            sched
                .run_pending_batch(Some(executor))
                .map_err(PythonBindingError::from)
        })?;
        let val: Value = serde_json::to_value(&report)?;
        json_value_to_py(py, &val)
    }

    /// Registers a remote federated A2A peer (env-var token name only; rejects raw secrets fail-closed).
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (
        peer_id,
        base_url,
        bearer_token_env = None,
        priority = 100,
        timeout_secs = 15,
        allow_insecure_http = false
    ))]
    pub fn federation_register_peer(
        &self,
        py: Python<'_>,
        peer_id: String,
        base_url: String,
        bearer_token_env: Option<String>,
        priority: u32,
        timeout_secs: u64,
        allow_insecure_http: bool,
    ) -> PyResult<Py<PyAny>> {
        let reg = Arc::clone(&self.federation);
        let rec = py.detach(move || {
            reg.register_peer(FederatedPeerSpec {
                peer_id,
                base_url,
                bearer_token_env,
                timeout_secs,
                allow_insecure_http,
                priority,
            })
            .map_err(PythonBindingError::from)
        })?;
        let val = serde_json::to_value(&rec)?;
        json_value_to_py(py, &val)
    }

    /// Removes a federated peer by ID.
    pub fn federation_remove_peer(&self, peer_id: &str) -> bool {
        self.federation.remove_peer(peer_id)
    }

    /// Lists all registered federated peers ordered by priority descending.
    pub fn federation_list_peers(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let reg = Arc::clone(&self.federation);
        let peers = py.detach(move || reg.list_peers());
        let val = serde_json::to_value(&peers)?;
        json_value_to_py(py, &val)
    }

    /// Discovers one registered peer's `/.well-known/agent.json` and verifies governance policy.
    pub fn federation_discover_peer(&self, py: Python<'_>, peer_id: String) -> PyResult<Py<PyAny>> {
        let reg = Arc::clone(&self.federation);
        let rec = py.detach(move || {
            reg.discover_peer(&peer_id)
                .map_err(PythonBindingError::from)
        })?;
        let val = serde_json::to_value(&rec)?;
        json_value_to_py(py, &val)
    }

    /// Discovers all registered peers and verifies governance policy fail-closed.
    pub fn federation_discover_all(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let reg = Arc::clone(&self.federation);
        let recs = py.detach(move || reg.discover_all().map_err(PythonBindingError::from))?;
        let val = serde_json::to_value(&recs)?;
        json_value_to_py(py, &val)
    }

    /// Dispatches a skill-routed A2A `tasks/send` request with SHA-256 chain verification & failover.
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (
        task_id,
        prompt,
        skill_id = None,
        session_id = None,
        preferred_peer_id = None,
        allow_failover = true
    ))]
    pub fn federation_dispatch(
        &self,
        py: Python<'_>,
        task_id: String,
        prompt: String,
        skill_id: Option<String>,
        session_id: Option<String>,
        preferred_peer_id: Option<String>,
        allow_failover: bool,
    ) -> PyResult<Py<PyAny>> {
        let reg = Arc::clone(&self.federation);
        let rep = py.detach(move || {
            reg.dispatch_task(&FederatedDispatchRequest {
                task_id,
                skill_id,
                prompt,
                session_id,
                preferred_peer_id,
                allow_failover,
            })
            .map_err(PythonBindingError::from)
        })?;
        let val = serde_json::to_value(&rep)?;
        json_value_to_py(py, &val)
    }

    /// Saves peer specifications (never raw tokens) atomically (`0o600` on Unix).
    pub fn federation_save_peers(&self, py: Python<'_>, path: PathBuf) -> PyResult<()> {
        let reg = Arc::clone(&self.federation);
        py.detach(move || reg.save_peers_file(&path).map_err(PythonBindingError::from))
    }

    /// Loads and validates peer specifications from disk fail-closed.
    pub fn federation_load_peers(&self, py: Python<'_>, path: PathBuf) -> PyResult<usize> {
        let reg = Arc::clone(&self.federation);
        py.detach(move || reg.load_peers_file(&path).map_err(PythonBindingError::from))
    }

    /// Returns a unified `v8.1` Control Tower summary dict across Fleet & Federation.
    pub fn tower_summary(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let hub = omega_cognitive_kernel::agent::CollabHub::new(
            omega_cognitive_kernel::agent::AutonomyPolicy {
                level: self.default_level,
                kill_switch_tripped: self.kill_switch.load(Ordering::SeqCst),
                ..Default::default()
            },
            None,
        );
        let tower = Arc::new(
            omega_cognitive_kernel::agent::ControlTowerState::new(
                Some(Arc::clone(&self.store)),
                Some(Arc::clone(&self.federation)),
            )
            .with_fleet_kill_switch(Arc::clone(&self.kill_switch)),
        );
        hub.attach_control_tower(tower);
        let val = omega_cognitive_kernel::agent::build_tower_summary_json(&hub);
        json_value_to_py(py, &val)
    }

    /// Renders the dark-mode, zero-JS, CSP-hardened HTML Control Tower snapshot.
    #[pyo3(signature = (refresh_secs = None))]
    pub fn tower_render_html(&self, refresh_secs: Option<u64>) -> String {
        let hub = omega_cognitive_kernel::agent::CollabHub::new(
            omega_cognitive_kernel::agent::AutonomyPolicy {
                level: self.default_level,
                kill_switch_tripped: self.kill_switch.load(Ordering::SeqCst),
                ..Default::default()
            },
            None,
        );
        let tower = Arc::new(
            omega_cognitive_kernel::agent::ControlTowerState::new(
                Some(Arc::clone(&self.store)),
                Some(Arc::clone(&self.federation)),
            )
            .with_fleet_kill_switch(Arc::clone(&self.kill_switch)),
        );
        hub.attach_control_tower(tower);
        omega_cognitive_kernel::agent::control_tower::render_control_tower_html_with_refresh(
            &hub,
            refresh_secs,
        )
    }
}
