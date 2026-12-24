use crate::error::{PyResult, PythonBindingError};
use omega_cognitive_kernel::agent::{
    audit_synthesized_source, ActionRiskTier, AutonomyContext, AutonomyLease, AutonomyPolicy,
    CompositePerception, HashedNgramEmbedder, HybridMemoryStore, NegativeConstraint, PlanGraph,
    RegisteredTool, RepoPerceptionAdapter, ToolRegistry, WorldState, DEFAULT_MIN_SENSOR_CONFIDENCE,
};
use omega_cognitive_kernel::contracts::AutonomyLevel;
use pyo3::prelude::*;
use serde_json::{json, Value};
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

struct AgentRuntimeV6Inner {
    policy: AutonomyPolicy,
    signing_secret: Option<Vec<u8>>,
    memory_store_path: PathBuf,
    memory: HybridMemoryStore,
    embedder: HashedNgramEmbedder,
}

/// High-level `v6.0` Bounded Autonomous Agent runtime bridge for Python callers.
///
/// Defaults to [`AutonomyLevel::L2BoundedReversible`], persists hybrid memory /
/// negative constraints atomically under `state_dir`, and exposes PlanGraph
/// validation, Git WorldState perception, Top-K semantic tool selection, and
/// fail-closed synthesized-code static auditing.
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
}
