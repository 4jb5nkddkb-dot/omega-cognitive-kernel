use crate::error::{PyResult, PythonBindingError};
use omega_cognitive_kernel::agent::{
    apply_unified_diff, audit_synthesized_source, build_pr_summary_markdown,
    build_repo_bugfix_plan, build_repo_map, collect_follow_up_context, create_github_pr,
    deny_repo_fix_hitl, discover_mcp_tools, init_git_repository, probe_available_sandboxes,
    render_top_view, ActionRiskTier, AutonomyContext, AutonomyLease, AutonomyPolicy,
    CommandSandbox, CompositePerception, GitHubPrCreateOptions, GitRepoHandler,
    HashedNgramEmbedder, HybridMemoryStore, McpDiscoverOptions, NegativeConstraint, PlanExecutor,
    PlanFileStore, PlanGraph, PlanRunReport, PlanStore, ReasoningBackend, ReasoningRequest,
    ReasoningResponse, ReasoningRole, ReasoningRouter, RegisteredTool, RepoFixAction,
    RepoMapOptions, RepoPerceptionAdapter, SandboxConfig, SandboxMode, ToolRegistry, WorldState,
    DEFAULT_MIN_SENSOR_CONFIDENCE, DEFAULT_REPO_MAP_MAX_BYTES, DEFAULT_REPO_MAP_MAX_FILES,
    DEFAULT_REPO_MAP_MAX_SYMBOLS_PER_FILE,
};
use omega_cognitive_kernel::contracts::AutonomyLevel;
use omega_cognitive_kernel::error::OmegaError;
use pyo3::prelude::*;
use pyo3::types::PyDict;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

fn json_value_to_py(py: Python<'_>, value: &Value) -> PyResult<Py<PyAny>> {
    let raw = serde_json::to_string(value).map_err(PythonBindingError::Serde)?;
    let json_mod = py
        .import("json")
        .map_err(|e| PythonBindingError::InvalidArgument(format!("import json: {e}")))?;
    let parsed = json_mod
        .call_method1("loads", (raw,))
        .map_err(|e| PythonBindingError::InvalidArgument(format!("json.loads: {e}")))?;
    Ok(parsed.unbind())
}

fn parse_autonomy_level(raw: &str) -> PyResult<AutonomyLevel> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "l0" | "l0_observe" => Ok(AutonomyLevel::L0Observe),
        "l1" | "l1_suggest" => Ok(AutonomyLevel::L1Suggest),
        "l2" | "l2_bounded_reversible" => Ok(AutonomyLevel::L2BoundedReversible),
        "l3" | "l3_scoped_autonomous" => Ok(AutonomyLevel::L3ScopedAutonomous),
        "l4" | "l4_sandbox_unattended" => Ok(AutonomyLevel::L4SandboxUnattended),
        other => Err(PythonBindingError::InvalidArgument(format!(
            "unknown autonomy_level '{other}'; expected one of: l0_observe, l1_suggest, l2_bounded_reversible, l3_scoped_autonomous, l4_sandbox_unattended"
        ))),
    }
}

fn parse_risk_tier(raw: &str) -> PyResult<ActionRiskTier> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "read" => Ok(ActionRiskTier::Read),
        "click_safe" | "clicksafe" => Ok(ActionRiskTier::ClickSafe),
        "reversible_write" | "reversiblewrite" => Ok(ActionRiskTier::ReversibleWrite),
        "destructive" => Ok(ActionRiskTier::Destructive),
        other => Err(PythonBindingError::InvalidArgument(format!(
            "unknown risk_tier '{other}'; expected one of: read, click_safe, reversible_write, destructive"
        ))),
    }
}

fn current_epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn collect_watched_files(graph: &PlanGraph) -> Vec<String> {
    let mut watched_set = BTreeSet::new();
    for node in graph.nodes.values() {
        if let Ok(
            RepoFixAction::InspectFile { relative_path, .. }
            | RepoFixAction::ApplySearchReplace { relative_path, .. },
        ) = RepoFixAction::from_intent_json(&node.intent)
        {
            watched_set.insert(relative_path);
        }
    }
    watched_set.into_iter().collect()
}

/// Bridges a Python callable `(role, system_prompt, user_prompt, repair_feedback)`
/// into the Rust [`ReasoningBackend`] trait without adding native HTTP/TLS crates.
struct PyCallbackReasoningBackend {
    name: String,
    callback: Py<PyAny>,
}

impl PyCallbackReasoningBackend {
    fn new(name: impl Into<String>, callback: Py<PyAny>) -> Self {
        Self {
            name: name.into(),
            callback,
        }
    }
}

impl ReasoningBackend for PyCallbackReasoningBackend {
    fn backend_name(&self) -> &str {
        &self.name
    }

    fn complete(
        &self,
        request: &ReasoningRequest,
    ) -> omega_cognitive_kernel::error::Result<ReasoningResponse> {
        Python::attach(|py| {
            let result = self
                .callback
                .bind(py)
                .call1((
                    request.role.as_str(),
                    request.system_prompt.as_str(),
                    request.user_prompt.as_str(),
                    request.repair_feedback.as_deref(),
                ))
                .map_err(|err| {
                    OmegaError::ExecutionBlocked(format!(
                        "Python reasoning callback '{}' raised error: {err}",
                        self.name
                    ))
                })?;

            if let Ok(text) = result.extract::<String>() {
                return Ok(ReasoningResponse {
                    content: text,
                    tokens_used: 0,
                    cost_micros: 0,
                });
            }

            if let Ok(dict) = result.cast::<PyDict>() {
                if let Ok(Some(content_obj)) = dict.get_item("content") {
                    let content = if let Ok(s) = content_obj.extract::<String>() {
                        s
                    } else {
                        let json_mod = py.import("json").map_err(|e| {
                            OmegaError::ExecutionBlocked(format!("import json failed: {e}"))
                        })?;
                        json_mod
                            .call_method1("dumps", (content_obj,))
                            .and_then(|v| v.extract::<String>())
                            .map_err(|e| {
                                OmegaError::ExecutionBlocked(format!(
                                    "failed to serialize callback content field: {e}"
                                ))
                            })?
                    };
                    let tokens_used = dict
                        .get_item("tokens_used")
                        .ok()
                        .flatten()
                        .and_then(|v| v.extract::<u64>().ok())
                        .unwrap_or(0);
                    let cost_micros = dict
                        .get_item("cost_micros")
                        .ok()
                        .flatten()
                        .and_then(|v| v.extract::<u64>().ok())
                        .unwrap_or(0);
                    return Ok(ReasoningResponse {
                        content,
                        tokens_used,
                        cost_micros,
                    });
                }
            }

            // Fallback: JSON-serialize arbitrary Python dict/list return values directly.
            let json_mod = py
                .import("json")
                .map_err(|e| OmegaError::ExecutionBlocked(format!("import json failed: {e}")))?;
            let content = json_mod
                .call_method1("dumps", (result,))
                .and_then(|v| v.extract::<String>())
                .map_err(|e| {
                    OmegaError::ExecutionBlocked(format!(
                        "Python reasoning callback '{}' must return str or JSON-serializable dict: {e}",
                        self.name
                    ))
                })?;
            Ok(ReasoningResponse {
                content,
                tokens_used: 0,
                cost_micros: 0,
            })
        })
    }
}

fn py_obj_to_plan_run_report(py: Python<'_>, obj: &Bound<'_, PyAny>) -> PyResult<PlanRunReport> {
    if let Ok(raw_json) = obj.extract::<String>() {
        return serde_json::from_str(&raw_json).map_err(PythonBindingError::Serde);
    }
    let json_mod = py
        .import("json")
        .map_err(|e| PythonBindingError::InvalidArgument(format!("import json: {e}")))?;
    let serialized = json_mod
        .call_method1("dumps", (obj,))
        .and_then(|v| v.extract::<String>())
        .map_err(|e| {
            PythonBindingError::InvalidArgument(format!(
                "report must be a PlanRunReport dict or JSON string: {e}"
            ))
        })?;
    serde_json::from_str(&serialized).map_err(PythonBindingError::Serde)
}

fn build_python_router(
    planner_fn: Option<Py<PyAny>>,
    verifier_fn: Option<Py<PyAny>>,
    max_tokens: Option<u64>,
    max_cost_micros: Option<u64>,
) -> ReasoningRouter {
    let mut router = ReasoningRouter::new();
    if let Some(planner) = planner_fn {
        let backend = Arc::new(PyCallbackReasoningBackend::new("py-planner", planner));
        router.register_backend(ReasoningRole::Planner, Arc::clone(&backend) as _);
        router.register_backend(ReasoningRole::Fast, backend);
    }
    if let Some(verifier) = verifier_fn {
        let backend = Arc::new(PyCallbackReasoningBackend::new("py-verifier", verifier));
        router.register_backend(ReasoningRole::Verifier, backend);
    }
    if let Some(cap) = max_tokens {
        router = router.with_max_total_tokens(cap);
    }
    if let Some(cap) = max_cost_micros {
        router = router.with_max_total_cost_micros(cap);
    }
    router
}

struct AgentRuntimeV6Inner {
    policy: AutonomyPolicy,
    signing_secret: Option<Vec<u8>>,
    state_dir: PathBuf,
    memory_store_path: PathBuf,
    memory: HybridMemoryStore,
    embedder: HashedNgramEmbedder,
}

/// High-level `v6` Bounded Autonomous Agent runtime bridge for Python callers.
///
/// Defaults to [`AutonomyLevel::L2BoundedReversible`], persists hybrid memory /
/// negative constraints atomically under `state_dir`, and exposes PlanGraph
/// validation, Git WorldState perception, real repo-fix execution with Python
/// planner/verifier callbacks, HITL approve/deny resume, Top-K semantic tool
/// selection, and fail-closed synthesized-code static auditing.
#[pyclass]
pub struct AgentRuntimeV6 {
    inner: Arc<Mutex<AgentRuntimeV6Inner>>,
}

impl AgentRuntimeV6 {
    fn lock_inner(&self) -> PyResult<std::sync::MutexGuard<'_, AgentRuntimeV6Inner>> {
        self.inner.lock().map_err(|_| {
            PythonBindingError::InvalidArgument("AgentRuntimeV6 lock poisoned".to_string())
        })
    }
}

#[pymethods]
impl AgentRuntimeV6 {
    /// Creates or loads an [`AgentRuntimeV6`] rooted at `state_dir`.
    #[new]
    #[pyo3(signature = (state_dir = None, autonomy_level = "l2_bounded_reversible"))]
    pub fn new(state_dir: Option<PathBuf>, autonomy_level: &str) -> PyResult<Self> {
        let level = parse_autonomy_level(autonomy_level)?;
        let base_dir = state_dir.unwrap_or_else(|| PathBuf::from(".omega-runtime"));
        let memory_store_path = base_dir.join("hybrid_memory.json");
        let memory = HybridMemoryStore::load_from(&memory_store_path)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(AgentRuntimeV6Inner {
                policy: AutonomyPolicy::with_level(level),
                signing_secret: None,
                state_dir: base_dir,
                memory_store_path,
                memory,
                embedder: HashedNgramEmbedder::default(),
            })),
        })
    }

    /// Returns the active `snake_case` autonomy level (default `"l2_bounded_reversible"`).
    pub fn autonomy_level(&self) -> PyResult<&'static str> {
        let inner = self.lock_inner()?;
        Ok(inner.policy.level.as_str())
    }

    /// Issues and attaches a signed [`AutonomyLease`] for `L3`/`L4` scoped execution.
    #[pyo3(signature = (lease_id, max_level, allowed_scopes, ttl_secs, max_steps, max_cost_micros, signing_secret))]
    #[allow(clippy::too_many_arguments)]
    pub fn attach_lease(
        &self,
        py: Python<'_>,
        lease_id: &str,
        max_level: &str,
        allowed_scopes: Vec<String>,
        ttl_secs: u64,
        max_steps: u64,
        max_cost_micros: u64,
        signing_secret: &[u8],
    ) -> PyResult<Py<PyAny>> {
        let level = parse_autonomy_level(max_level)?;
        let now = current_epoch_secs();
        let expires = now.saturating_add(ttl_secs.max(1));
        let lease = AutonomyLease::issue(
            lease_id,
            level,
            allowed_scopes,
            now,
            expires,
            max_steps,
            max_cost_micros,
            signing_secret,
        )?;
        let value = {
            let mut inner = self.lock_inner()?;
            inner
                .policy
                .attach_lease(lease.clone(), signing_secret, now)?;
            inner.signing_secret = Some(signing_secret.to_vec());
            serde_json::to_value(&lease)?
        };
        json_value_to_py(py, &value)
    }

    /// Evaluates a candidate action against the `v6.0` [`AutonomyPolicy`].
    #[pyo3(signature = (risk_tier, scope, has_checkpoint = false, in_hard_sandbox = false))]
    pub fn evaluate_autonomy(
        &self,
        py: Python<'_>,
        risk_tier: &str,
        scope: &str,
        has_checkpoint: bool,
        in_hard_sandbox: bool,
    ) -> PyResult<Py<PyAny>> {
        let tier = parse_risk_tier(risk_tier)?;
        let value = {
            let mut inner = self.lock_inner()?;
            let ctx = AutonomyContext {
                scope: scope.to_string(),
                risk_tier: tier,
                has_rollback_checkpoint: has_checkpoint,
                in_hard_sandbox,
                now_epoch_secs: current_epoch_secs(),
            };
            let secret = inner.signing_secret.clone();
            let decision = inner.policy.evaluate(&ctx, secret.as_deref());
            serde_json::to_value(&decision)?
        };
        json_value_to_py(py, &value)
    }

    /// Engages the emergency fail-closed kill switch immediately.
    pub fn trip_kill_switch(&self, reason: &str) -> PyResult<()> {
        let mut inner = self.lock_inner()?;
        inner.policy.trip_kill_switch(reason);
        Ok(())
    }

    /// Validates a serialized `PlanGraph` JSON string and returns topological order + ready nodes.
    pub fn validate_plan_json(&self, py: Python<'_>, plan_json: &str) -> PyResult<Py<PyAny>> {
        let mut graph: PlanGraph = serde_json::from_str(plan_json)?;
        let order = graph.validate()?;
        graph.refresh_readiness();
        let ready = graph.ready_node_ids();
        let payload = json!({
            "valid": true,
            "goal_id": graph.goal.goal_id,
            "autonomy_level": graph.goal.autonomy_level.as_str(),
            "topological_order": order,
            "ready_nodes": ready,
        });
        json_value_to_py(py, &payload)
    }

    /// Builds a standard `v6` North Star repo bug-fix `PlanGraph` JSON string
    /// (`repro -> inspect -> patch -> verify_tests -> git_push`).
    #[pyo3(signature = (goal_id, objective, target_file, initial_search, initial_replace, test_command, max_replans = 2))]
    #[allow(clippy::too_many_arguments)]
    pub fn build_repo_bugfix_plan(
        &self,
        goal_id: &str,
        objective: &str,
        target_file: &str,
        initial_search: &str,
        initial_replace: &str,
        test_command: Vec<String>,
        max_replans: u32,
    ) -> PyResult<String> {
        let graph = build_repo_bugfix_plan(
            goal_id,
            objective,
            target_file,
            initial_search,
            initial_replace,
            test_command,
            max_replans,
        )?;
        serde_json::to_string_pretty(&graph).map_err(PythonBindingError::Serde)
    }

    /// Executes a serialized `PlanGraph` JSON against a real Git repository under
    /// the active `AutonomyPolicy`, with checkpoint rollback, `WorldState` drift
    /// detection, persisted `HybridMemoryStore`, fail-closed cumulative token/cost
    /// budgets, pluggable OS/container command sandboxing, and optional Python
    /// planner/verifier callbacks for bounded local replanning.
    #[pyo3(signature = (repo_root, plan_json, state_path = None, autonomy_level = None, planner_fn = None, verifier_fn = None, skip_verifier = false, max_tokens = None, max_cost_micros = None, sandbox_mode = "strict", sandbox_image = None, sandbox_allow_network = false))]
    #[allow(clippy::too_many_arguments)]
    pub fn run_repo_fix_plan(
        &self,
        py: Python<'_>,
        repo_root: PathBuf,
        plan_json: &str,
        state_path: Option<PathBuf>,
        autonomy_level: Option<&str>,
        planner_fn: Option<Py<PyAny>>,
        verifier_fn: Option<Py<PyAny>>,
        skip_verifier: bool,
        max_tokens: Option<u64>,
        max_cost_micros: Option<u64>,
        sandbox_mode: &str,
        sandbox_image: Option<&str>,
        sandbox_allow_network: bool,
    ) -> PyResult<Py<PyAny>> {
        let graph: PlanGraph = serde_json::from_str(plan_json)?;
        let override_level = autonomy_level.map(parse_autonomy_level).transpose()?;
        let mode = SandboxMode::parse(sandbox_mode)?;
        let mut sandbox_cfg =
            SandboxConfig::with_mode(mode).with_allow_network(sandbox_allow_network);
        if let Some(img) = sandbox_image.map(str::trim).filter(|s| !s.is_empty()) {
            sandbox_cfg = sandbox_cfg.with_docker_image(img);
        }
        sandbox_cfg.validate()?;

        let (resolved_state, memory_path, policy, signing_secret, memory_snapshot) = {
            let inner = self.lock_inner()?;
            let mut pol = inner.policy.clone();
            if let Some(lvl) = override_level {
                if !pol.kill_switch_tripped {
                    pol.level = lvl;
                }
            }
            if let Some(cap) = max_cost_micros {
                pol.max_cost_micros = cap.max(1);
            }
            (
                state_path.unwrap_or_else(|| inner.state_dir.join("plan_state.json")),
                inner.memory_store_path.clone(),
                pol,
                inner.signing_secret.clone(),
                inner.memory.clone(),
            )
        };

        let router = Arc::new(build_python_router(
            planner_fn,
            verifier_fn,
            max_tokens,
            max_cost_micros,
        ));
        let mem_arc = Arc::new(Mutex::new(memory_snapshot));
        let mem_arc_for_run = Arc::clone(&mem_arc);

        let report: PlanRunReport = py.detach(move || -> PyResult<PlanRunReport> {
            let sandbox = CommandSandbox::resolve(sandbox_cfg)?;
            let watched = collect_watched_files(&graph);
            let store = Arc::new(PlanFileStore::new(&resolved_state));
            let handler = Arc::new(GitRepoHandler::new(&repo_root)?.with_sandbox(sandbox));
            let perception = Arc::new(
                CompositePerception::new()
                    .add_adapter(Arc::new(RepoPerceptionAdapter::new(&repo_root, watched)?)),
            );
            let mut executor = PlanExecutor::new(store, handler, router, policy)
                .with_perception(perception)
                .with_memory_store(Arc::clone(&mem_arc_for_run))
                .with_require_verifier_for_replan(!skip_verifier);
            if let Some(secret) = signing_secret {
                executor = executor.with_lease_secret(secret);
            }
            let res = executor.run(graph)?;
            let guard = match mem_arc_for_run.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.save_to(&memory_path)?;
            Ok(res)
        })?;

        // Sync updated memory store back into the live AgentRuntimeV6 handle.
        {
            let updated_mem = match mem_arc.lock() {
                Ok(g) => g.clone(),
                Err(p) => p.into_inner().clone(),
            };
            let mut inner = self.lock_inner()?;
            inner.memory = updated_mem;
        }

        let value = serde_json::to_value(&report)?;
        json_value_to_py(py, &value)
    }

    /// Approves a paused `WaitingApproval` HITL node in the persisted `PlanGraph`
    /// state file, executes it, and resumes the remaining DAG.
    #[pyo3(signature = (repo_root, approve_node_id, state_path = None, planner_fn = None, verifier_fn = None, skip_verifier = false, max_tokens = None, max_cost_micros = None, sandbox_mode = "strict", sandbox_image = None, sandbox_allow_network = false))]
    #[allow(clippy::too_many_arguments)]
    pub fn resume_hitl(
        &self,
        py: Python<'_>,
        repo_root: PathBuf,
        approve_node_id: &str,
        state_path: Option<PathBuf>,
        planner_fn: Option<Py<PyAny>>,
        verifier_fn: Option<Py<PyAny>>,
        skip_verifier: bool,
        max_tokens: Option<u64>,
        max_cost_micros: Option<u64>,
        sandbox_mode: &str,
        sandbox_image: Option<&str>,
        sandbox_allow_network: bool,
    ) -> PyResult<Py<PyAny>> {
        let node_id = approve_node_id.to_string();
        let mode = SandboxMode::parse(sandbox_mode)?;
        let mut sandbox_cfg =
            SandboxConfig::with_mode(mode).with_allow_network(sandbox_allow_network);
        if let Some(img) = sandbox_image.map(str::trim).filter(|s| !s.is_empty()) {
            sandbox_cfg = sandbox_cfg.with_docker_image(img);
        }
        sandbox_cfg.validate()?;

        let (resolved_state, memory_path, policy, signing_secret, memory_snapshot) = {
            let inner = self.lock_inner()?;
            let mut pol = inner.policy.clone();
            if let Some(cap) = max_cost_micros {
                pol.max_cost_micros = cap.max(1);
            }
            (
                state_path.unwrap_or_else(|| inner.state_dir.join("plan_state.json")),
                inner.memory_store_path.clone(),
                pol,
                inner.signing_secret.clone(),
                inner.memory.clone(),
            )
        };

        let router = Arc::new(build_python_router(
            planner_fn,
            verifier_fn,
            max_tokens,
            max_cost_micros,
        ));
        let mem_arc = Arc::new(Mutex::new(memory_snapshot));
        let mem_arc_for_run = Arc::clone(&mem_arc);

        let report: PlanRunReport = py.detach(move || -> PyResult<PlanRunReport> {
            let sandbox = CommandSandbox::resolve(sandbox_cfg)?;
            let store = Arc::new(PlanFileStore::new(&resolved_state));
            let Some(graph) = store.load()? else {
                return Err(PythonBindingError::InvalidArgument(format!(
                    "no persisted PlanGraph found at '{}'",
                    resolved_state.display()
                )));
            };
            let watched = collect_watched_files(&graph);
            let handler = Arc::new(GitRepoHandler::new(&repo_root)?.with_sandbox(sandbox));
            let perception = Arc::new(
                CompositePerception::new()
                    .add_adapter(Arc::new(RepoPerceptionAdapter::new(&repo_root, watched)?)),
            );
            let mut executor = PlanExecutor::new(store, handler, router, policy)
                .with_perception(perception)
                .with_memory_store(Arc::clone(&mem_arc_for_run))
                .with_require_verifier_for_replan(!skip_verifier);
            if let Some(secret) = signing_secret {
                executor = executor.with_lease_secret(secret);
            }
            let res = executor.resume_after_hitl_approval(&node_id, true)?;
            let guard = match mem_arc_for_run.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.save_to(&memory_path)?;
            Ok(res)
        })?;

        {
            let updated_mem = match mem_arc.lock() {
                Ok(g) => g.clone(),
                Err(p) => p.into_inner().clone(),
            };
            let mut inner = self.lock_inner()?;
            inner.memory = updated_mem;
        }

        let value = serde_json::to_value(&report)?;
        json_value_to_py(py, &value)
    }

    /// Explicitly denies a paused `WaitingApproval` HITL node and freezes downstream
    /// nodes fail-closed without executing it.
    #[pyo3(signature = (deny_node_id, reason = "denied by operator", state_path = None))]
    pub fn deny_hitl(
        &self,
        py: Python<'_>,
        deny_node_id: &str,
        reason: &str,
        state_path: Option<PathBuf>,
    ) -> PyResult<Py<PyAny>> {
        let resolved_state = match state_path {
            Some(p) => p,
            None => self.lock_inner()?.state_dir.join("plan_state.json"),
        };
        let report = deny_repo_fix_hitl(&resolved_state, deny_node_id, reason)?;
        let value = serde_json::to_value(&report)?;
        json_value_to_py(py, &value)
    }

    /// Renders an ASCII DAG overview of a persisted `PlanGraph` and optional repo `WorldState` fingerprint.
    #[pyo3(signature = (state_path = None, repo_root = None))]
    pub fn render_top_view(
        &self,
        py: Python<'_>,
        state_path: Option<PathBuf>,
        repo_root: Option<PathBuf>,
    ) -> PyResult<String> {
        let resolved_state = match state_path {
            Some(p) => p,
            None => self.lock_inner()?.state_dir.join("plan_state.json"),
        };
        py.detach(move || {
            render_top_view(&resolved_state, repo_root.as_deref()).map_err(PythonBindingError::from)
        })
    }

    /// Captures a live `WorldState` snapshot and SHA-256 fingerprint for a Git repository.
    #[pyo3(signature = (repo_root, watched_files = None))]
    pub fn inspect_repo_world(
        &self,
        py: Python<'_>,
        repo_root: PathBuf,
        watched_files: Option<Vec<String>>,
    ) -> PyResult<Py<PyAny>> {
        let payload = py.detach(move || -> PyResult<Value> {
            let adapter =
                RepoPerceptionAdapter::new(&repo_root, watched_files.unwrap_or_default())?;
            let perception = CompositePerception::new().add_adapter(Arc::new(adapter));
            let mut state = WorldState::new();
            let _ = perception.refresh_world(&mut state, DEFAULT_MIN_SENSOR_CONFIDENCE)?;
            Ok(json!({
                "revision": state.revision,
                "fingerprint": state.fingerprint(),
                "facts": state.facts,
            }))
        })?;
        json_value_to_py(py, &payload)
    }

    /// Records a durable [`NegativeConstraint`] failure lesson and persists the memory store atomically.
    pub fn record_negative_constraint(
        &self,
        scope: &str,
        pattern_summary: &str,
        avoid_instruction: &str,
    ) -> PyResult<()> {
        let mut inner = self.lock_inner()?;
        inner.memory.record_negative_constraint(NegativeConstraint {
            constraint_id: format!("nc-{}", Uuid::new_v4()),
            scope: scope.to_string(),
            pattern_summary: pattern_summary.to_string(),
            avoid_instruction: avoid_instruction.to_string(),
            created_at_epoch_secs: current_epoch_secs(),
            hit_count: 1,
        });
        let path = inner.memory_store_path.clone();
        inner.memory.save_to(&path)?;
        Ok(())
    }

    /// Returns up to `limit` [`NegativeConstraint`] dicts matching `context`.
    #[pyo3(signature = (context, limit = 5))]
    pub fn matching_constraints(
        &self,
        py: Python<'_>,
        context: &str,
        limit: usize,
    ) -> PyResult<Py<PyAny>> {
        let value = {
            let inner = self.lock_inner()?;
            let matched = inner.memory.matching_constraints(context, limit);
            serde_json::to_value(&matched)?
        };
        json_value_to_py(py, &value)
    }

    /// Runs offline sleep-phase memory consolidation and persists the compacted store atomically.
    pub fn consolidate_memory(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let value = {
            let mut inner = self.lock_inner()?;
            let summary = inner.memory.consolidate(current_epoch_secs());
            let path = inner.memory_store_path.clone();
            inner.memory.save_to(&path)?;
            serde_json::to_value(&summary)?
        };
        json_value_to_py(py, &value)
    }

    /// Selects the Top-K most relevant tools from a JSON array of `RegisteredTool` objects.
    #[pyo3(signature = (tools_json, intent, top_k = 5))]
    pub fn select_top_k_tools(
        &self,
        py: Python<'_>,
        tools_json: &str,
        intent: &str,
        top_k: usize,
    ) -> PyResult<Py<PyAny>> {
        let tools: Vec<RegisteredTool> = serde_json::from_str(tools_json)?;
        let value = {
            let inner = self.lock_inner()?;
            let mut registry = ToolRegistry::new();
            for tool in tools {
                registry.register(tool, &inner.embedder)?;
            }
            let selected = registry.select_top_k(intent, top_k, &inner.embedder);
            serde_json::to_value(&selected)?
        };
        json_value_to_py(py, &value)
    }

    /// Runs the fail-closed static security audit used by `SkillSynthesizer` on candidate code.
    pub fn audit_synthesized_source(
        &self,
        py: Python<'_>,
        source_code: &str,
    ) -> PyResult<Py<PyAny>> {
        let payload = match audit_synthesized_source(source_code) {
            Ok(()) => json!({ "safe": true, "reason": null }),
            Err(err) => json!({ "safe": false, "reason": err.to_string() }),
        };
        json_value_to_py(py, &payload)
    }

    /// Safely initializes a non-Git local folder as a Git repository with an initial
    /// baseline commit so checkpoint rollback works immediately, returning the branch name.
    pub fn init_git_repository(&self, py: Python<'_>, dir: PathBuf) -> PyResult<String> {
        py.detach(move || init_git_repository(&dir).map_err(PythonBindingError::from))
    }

    /// Collects a bounded follow-up context block (current branch, `git status`, recent
    /// diff, and optional prior run outcome) for multi-turn refinements on the same branch.
    #[pyo3(signature = (repo_root, prior_objective = None, prior_report = None))]
    pub fn collect_follow_up_context(
        &self,
        py: Python<'_>,
        repo_root: PathBuf,
        prior_objective: Option<String>,
        prior_report: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<String> {
        let parsed_report = match prior_report {
            Some(obj) => Some(py_obj_to_plan_run_report(py, obj)?),
            None => None,
        };
        py.detach(move || {
            collect_follow_up_context(
                &repo_root,
                prior_objective.as_deref(),
                parsed_report.as_ref(),
            )
            .map_err(PythonBindingError::from)
        })
    }

    /// Builds a ready-to-paste Markdown Pull Request description summarizing a completed
    /// repository fix run (`report` may be the `dict` returned by `run_repo_fix_plan` or a JSON string).
    #[pyo3(signature = (repo_root, report, objective, test_command = None))]
    pub fn build_pr_summary_markdown(
        &self,
        py: Python<'_>,
        repo_root: PathBuf,
        report: &Bound<'_, PyAny>,
        objective: &str,
        test_command: Option<Vec<String>>,
    ) -> PyResult<String> {
        let parsed_report = py_obj_to_plan_run_report(py, report)?;
        let objective_owned = objective.to_string();
        let cmd = test_command.unwrap_or_default();
        Ok(py.detach(move || {
            build_pr_summary_markdown(&repo_root, &parsed_report, &objective_owned, &cmd)
        }))
    }

    /// Connects to a local stdio MCP server, discovers its tools fail-closed, and returns
    /// a governance report dict (`server`, `autonomy_level`, `registered_count`, `tools`).
    #[pyo3(signature = (server_name, command, args = None, allow_read_tools = None, deny_tools = None, trust_read_only_hint = false, autonomy_level = None))]
    #[allow(clippy::too_many_arguments)]
    pub fn discover_mcp_stdio_tools(
        &self,
        py: Python<'_>,
        server_name: &str,
        command: &str,
        args: Option<Vec<String>>,
        allow_read_tools: Option<Vec<String>>,
        deny_tools: Option<Vec<String>>,
        trust_read_only_hint: bool,
        autonomy_level: Option<&str>,
    ) -> PyResult<Py<PyAny>> {
        let level = match autonomy_level {
            Some(raw) => parse_autonomy_level(raw)?,
            None => self.lock_inner()?.policy.level,
        };
        let opts = McpDiscoverOptions {
            server_name: server_name.to_string(),
            stdio_command: Some(command.to_string()),
            stdio_args: args.unwrap_or_default(),
            http_url: None,
            bearer_token: None,
            bearer_token_env: None,
            allow_insecure_http: false,
            timeout_secs: omega_cognitive_kernel::agent::DEFAULT_MCP_TIMEOUT_SECS,
            allow_read_tools: allow_read_tools.unwrap_or_default(),
            deny_tools: deny_tools.unwrap_or_default(),
            trust_read_only_hint,
            level,
        };
        let report =
            py.detach(move || discover_mcp_tools(&opts).map_err(PythonBindingError::from))?;
        let value = serde_json::to_value(&report)?;
        json_value_to_py(py, &value)
    }

    /// Probes available OS/container hard-sandbox backends (`bwrap`, `seatbelt`, `docker`)
    /// on the current host and returns a capability report dict.
    pub fn probe_available_sandboxes(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let report = py.detach(probe_available_sandboxes);
        let value = serde_json::to_value(&report)?;
        json_value_to_py(py, &value)
    }

    /// Builds a ranked, byte-bounded multi-language repository symbol map (`Rust`, `Python`,
    /// `JS/TS`, `Go`) for `repo_root` and returns the structured map dict (including `rendered`).
    #[pyo3(signature = (repo_root, subdir = None, focus_text = None, max_files = DEFAULT_REPO_MAP_MAX_FILES, max_symbols_per_file = DEFAULT_REPO_MAP_MAX_SYMBOLS_PER_FILE, max_bytes = DEFAULT_REPO_MAP_MAX_BYTES))]
    #[allow(clippy::too_many_arguments)]
    pub fn build_repo_map(
        &self,
        py: Python<'_>,
        repo_root: PathBuf,
        subdir: Option<String>,
        focus_text: Option<String>,
        max_files: usize,
        max_symbols_per_file: usize,
        max_bytes: usize,
    ) -> PyResult<Py<PyAny>> {
        let opts = RepoMapOptions {
            subdir,
            focus_text,
            max_files,
            max_symbols_per_file,
            max_bytes,
            ..RepoMapOptions::default()
        };
        let map =
            py.detach(move || build_repo_map(&repo_root, &opts).map_err(PythonBindingError::from))?;
        let value = serde_json::to_value(&map)?;
        json_value_to_py(py, &value)
    }

    /// Applies a strict single-file unified diff (`@@ ... @@`) in-memory and returns
    /// `{content, hunks_applied, lines_added, lines_removed}`.
    pub fn apply_unified_diff(
        &self,
        py: Python<'_>,
        original: &str,
        unified_diff: &str,
    ) -> PyResult<Py<PyAny>> {
        let res = apply_unified_diff(original, unified_diff).map_err(PythonBindingError::from)?;
        let value = json!({
            "content": res.content,
            "hunks_applied": res.hunks_applied,
            "lines_added": res.lines_added,
            "lines_removed": res.lines_removed,
        });
        json_value_to_py(py, &value)
    }

    /// Previews (`dry_run=True` default) or creates a GitHub Pull Request via direct `gh pr create`
    /// argv. Live execution (`dry_run=False`) fails closed unless `confirmed=True` is explicitly set.
    #[pyo3(signature = (repo_root, title = None, body = None, base = None, head = None, draft = false, dry_run = true, confirmed = false))]
    #[allow(clippy::too_many_arguments)]
    pub fn create_github_pr(
        &self,
        py: Python<'_>,
        repo_root: PathBuf,
        title: Option<String>,
        body: Option<String>,
        base: Option<String>,
        head: Option<String>,
        draft: bool,
        dry_run: bool,
        confirmed: bool,
    ) -> PyResult<Py<PyAny>> {
        let opts = GitHubPrCreateOptions {
            title,
            body,
            base,
            head,
            draft,
            dry_run,
            confirmed,
        };
        let report = py.detach(move || {
            create_github_pr(&repo_root, &opts).map_err(PythonBindingError::from)
        })?;
        let value = serde_json::to_value(&report)?;
        json_value_to_py(py, &value)
    }
}
