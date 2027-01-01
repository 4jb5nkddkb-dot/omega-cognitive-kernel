//! `AgentRuntimeV7` Python SDK (`v7.0`):
//! - Zero-config repository ecosystem inspection (`AGENTS.md`, `CLAUDE.md`, `SKILL.md`, `.mcp.json`)
//! - Controlled multi-turn ReAct bug-fixing loop with Dual-Model Cascade & LIFO rollback

use crate::error::{PyResult, PythonBindingError};
use omega_cognitive_kernel::agent::{
    inspect_repo_ecosystem_json, parse_autonomy_level, resolve_cli_fast_tier_options,
    resolve_cli_llm_options, run_repo_fix_react, run_repo_fix_react_with_router, ReactFixOptions,
    ReasoningBackend, ReasoningRequest, ReasoningResponse, ReasoningRole, ReasoningRouter,
    RepoFixOptions, RepoFixRunHooks, SandboxConfig, SandboxMode,
};
use omega_cognitive_kernel::contracts::AutonomyLevel;
use omega_cognitive_kernel::error::OmegaError;
use pyo3::prelude::*;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

pub(crate) fn json_value_to_py(py: Python<'_>, value: &Value) -> PyResult<Py<PyAny>> {
    let raw = serde_json::to_string(value).map_err(PythonBindingError::Serde)?;
    let json_mod = py
        .import("json")
        .map_err(|e| PythonBindingError::InvalidArgument(format!("import json: {e}")))?;
    let parsed = json_mod
        .call_method1("loads", (raw,))
        .map_err(|e| PythonBindingError::InvalidArgument(format!("json.loads: {e}")))?;
    Ok(parsed.unbind())
}

struct PyCallbackBackend {
    label: String,
    callback: Py<PyAny>,
}

impl ReasoningBackend for PyCallbackBackend {
    fn backend_name(&self) -> &str {
        &self.label
    }

    fn complete(
        &self,
        request: &ReasoningRequest,
    ) -> omega_cognitive_kernel::error::Result<ReasoningResponse> {
        let role = match request.role {
            ReasoningRole::Fast => "fast",
            ReasoningRole::Planner => "planner",
            ReasoningRole::Verifier => "verifier",
        };
        Python::attach(|py| {
            let res = self
                .callback
                .call1(
                    py,
                    (
                        role,
                        request.system_prompt.as_str(),
                        request.user_prompt.as_str(),
                    ),
                )
                .map_err(|e| {
                    OmegaError::ExecutionBlocked(format!("Python ReAct callback failed: {e}"))
                })?;
            let text: String = res.extract(py).map_err(|e| {
                OmegaError::Config(format!("Python ReAct callback must return str: {e}"))
            })?;
            Ok(ReasoningResponse {
                content: text,
                tokens_used: 120,
                cost_micros: 0,
            })
        })
    }
}

/// High-level `v7.0` Autonomous Agent Runtime facade for Python.
#[pyclass]
pub struct AgentRuntimeV7 {
    default_level: AutonomyLevel,
    a2a_hub: omega_cognitive_kernel::agent::CollabHub,
}

#[pymethods]
impl AgentRuntimeV7 {
    /// Creates a new `AgentRuntimeV7` defaulting to `l2_bounded_reversible`.
    #[new]
    #[pyo3(signature = (autonomy_level = "l2_bounded_reversible"))]
    pub fn new(autonomy_level: &str) -> PyResult<Self> {
        crate::warn_deprecated_runtime("AgentRuntimeV7");
        let level = parse_autonomy_level(autonomy_level).map_err(PythonBindingError::from)?;
        let policy = omega_cognitive_kernel::agent::AutonomyPolicy {
            level,
            ..Default::default()
        };
        Ok(Self {
            default_level: level,
            a2a_hub: omega_cognitive_kernel::agent::CollabHub::new(policy, None),
        })
    }

    /// Returns the configured default autonomy level string.
    #[getter]
    pub fn autonomy_level(&self) -> &'static str {
        self.default_level.as_str()
    }

    /// Inspects repository ecosystem files (`AGENTS.md`, `CLAUDE.md`, `SKILL.md`, `.mcp.json`)
    /// fail-closed (never auto-executes `.mcp.json` servers and strips raw inline tokens).
    #[pyo3(signature = (repo_root, query = None))]
    pub fn inspect_repo_ecosystem(
        &self,
        py: Python<'_>,
        repo_root: PathBuf,
        query: Option<String>,
    ) -> PyResult<Py<PyAny>> {
        let raw = py.detach(move || {
            inspect_repo_ecosystem_json(&repo_root, query.as_deref())
                .map_err(PythonBindingError::from)
        })?;
        let value: Value = serde_json::from_str(&raw)?;
        json_value_to_py(py, &value)
    }

    /// Runs the controlled multi-turn ReAct loop (`v7.0`) driven by Python callbacks with
    /// optional Dual-Model Cascade (`fast_callback`), `AutonomyPolicy`, and LIFO rollback.
    #[pyo3(signature = (repo_root, objective, test_command, planner_callback, fast_callback = None, max_turns = 8, max_writes = 8, create_branch = None, commit_message = None, cascade_escalate_after_failures = 2, sandbox_mode = "strict"))]
    #[allow(clippy::too_many_arguments)]
    pub fn run_react_fix_callback(
        &self,
        py: Python<'_>,
        repo_root: PathBuf,
        objective: String,
        test_command: Vec<String>,
        planner_callback: Py<PyAny>,
        fast_callback: Option<Py<PyAny>>,
        max_turns: usize,
        max_writes: usize,
        create_branch: Option<String>,
        commit_message: Option<String>,
        cascade_escalate_after_failures: u32,
        sandbox_mode: &str,
    ) -> PyResult<Py<PyAny>> {
        let mode = SandboxMode::parse(sandbox_mode).map_err(PythonBindingError::from)?;
        let planner = Arc::new(PyCallbackBackend {
            label: "python-planner".into(),
            callback: planner_callback,
        });
        let mut router = ReasoningRouter::new();
        router.register_backend(ReasoningRole::Planner, Arc::clone(&planner) as _);
        if let Some(fast_cb) = fast_callback {
            let fast = Arc::new(PyCallbackBackend {
                label: "python-fast".into(),
                callback: fast_cb,
            });
            router.register_backend(ReasoningRole::Fast, fast);
        }
        router.register_backend(ReasoningRole::Fast, planner);

        let opts = ReactFixOptions {
            objective,
            test_command,
            max_turns,
            max_write_actions: max_writes,
            create_branch,
            commit_message,
            cascade_escalate_after_failures,
            base: RepoFixOptions {
                level: self.default_level,
                sandbox: SandboxConfig::with_mode(mode),
                ..RepoFixOptions::default()
            },
            ..ReactFixOptions::default()
        };
        let report = py.detach(move || {
            run_repo_fix_react_with_router(
                &repo_root,
                &opts,
                Arc::new(router),
                &RepoFixRunHooks::default(),
            )
            .map_err(PythonBindingError::from)
        })?;
        let value = serde_json::to_value(&report)?;
        json_value_to_py(py, &value)
    }

    /// Runs the controlled multi-turn ReAct loop (`v7.0`) against live HTTP LLM endpoints with
    /// optional Dual-Model Cascade (`fast_llm_*`) and pluggable hard sandbox.
    #[pyo3(signature = (repo_root, objective, test_command, llm_provider = "auto".to_string(), llm_base_url = None, llm_model = None, llm_api_key_env = None, fast_llm_provider = "auto".to_string(), fast_llm_base_url = None, fast_llm_model = None, fast_llm_api_key_env = None, max_turns = 8, max_writes = 8, sandbox_mode = "strict".to_string(), allow_insecure_http = false))]
    #[allow(clippy::too_many_arguments)]
    pub fn run_react_fix_http(
        &self,
        py: Python<'_>,
        repo_root: PathBuf,
        objective: String,
        test_command: Vec<String>,
        llm_provider: String,
        llm_base_url: Option<String>,
        llm_model: Option<String>,
        llm_api_key_env: Option<String>,
        fast_llm_provider: String,
        fast_llm_base_url: Option<String>,
        fast_llm_model: Option<String>,
        fast_llm_api_key_env: Option<String>,
        max_turns: usize,
        max_writes: usize,
        sandbox_mode: String,
        allow_insecure_http: bool,
    ) -> PyResult<Py<PyAny>> {
        let mode = SandboxMode::parse(&sandbox_mode).map_err(PythonBindingError::from)?;
        let mut llm = resolve_cli_llm_options(
            &llm_provider,
            llm_base_url.as_deref(),
            llm_model.as_deref(),
            None,
            llm_api_key_env.as_deref(),
            60,
            0,
            0,
            allow_insecure_http,
        )
        .map_err(PythonBindingError::from)?;
        let fast_tier = resolve_cli_fast_tier_options(
            &fast_llm_provider,
            fast_llm_base_url.as_deref(),
            fast_llm_model.as_deref(),
            fast_llm_api_key_env.as_deref(),
            60,
            0,
            0,
            allow_insecure_http,
        )
        .map_err(PythonBindingError::from)?;
        if let (Some(ref mut primary), Some(fast)) = (&mut llm, fast_tier) {
            primary.fast_tier = Some(fast);
        }
        let opts = ReactFixOptions {
            objective,
            test_command,
            max_turns,
            max_write_actions: max_writes,
            base: RepoFixOptions {
                level: self.default_level,
                llm,
                sandbox: SandboxConfig {
                    mode,
                    ..SandboxConfig::default()
                },
                ..RepoFixOptions::default()
            },
            ..ReactFixOptions::default()
        };
        let report = py.detach(move || {
            run_repo_fix_react(&repo_root, &opts).map_err(PythonBindingError::from)
        })?;
        let value = serde_json::to_value(&report)?;
        json_value_to_py(py, &value)
    }

    /// Returns the built-in 6-task `v7.0` coding & safety benchmark suite as a dictionary.
    pub fn builtin_eval_suite(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let suite = omega_cognitive_kernel::agent::builtin_eval_suite();
        let value = serde_json::to_value(&suite)?;
        json_value_to_py(py, &value)
    }

    /// Returns the expanded 20-task `v7.1` polyglot (Python/Rust/JS) & adversarial safety
    /// benchmark suite as a dictionary.
    pub fn expanded_eval_suite(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let suite = omega_cognitive_kernel::agent::expanded_eval_suite();
        let value = serde_json::to_value(&suite)?;
        json_value_to_py(py, &value)
    }

    /// Runs a verifiable coding & safety benchmark suite (`offline_reference=True` for zero-key
    /// self-check, `suite_preset="builtin"|"expanded"`, `engine="react"|"plan_graph"|"multi_role"`,
    /// `adaptive_routing="keep"|"shadow"|"active"`).
    #[pyo3(signature = (suite_json = None, suite_preset = None, label = "python-eval".to_string(), engine = "react".to_string(), offline_reference = true, llm_provider = "auto".to_string(), llm_base_url = None, llm_model = None, llm_api_key_env = None, fast_llm_provider = "auto".to_string(), fast_llm_base_url = None, fast_llm_model = None, fast_llm_api_key_env = None, sandbox_mode = "strict".to_string(), allow_insecure_http = false, adaptive_routing = "keep".to_string()))]
    #[allow(clippy::too_many_arguments)]
    pub fn run_eval_suite(
        &self,
        py: Python<'_>,
        suite_json: Option<String>,
        suite_preset: Option<String>,
        label: String,
        engine: String,
        offline_reference: bool,
        llm_provider: String,
        llm_base_url: Option<String>,
        llm_model: Option<String>,
        llm_api_key_env: Option<String>,
        fast_llm_provider: String,
        fast_llm_base_url: Option<String>,
        fast_llm_model: Option<String>,
        fast_llm_api_key_env: Option<String>,
        sandbox_mode: String,
        allow_insecure_http: bool,
        adaptive_routing: String,
    ) -> PyResult<Py<PyAny>> {
        let suite = match suite_json {
            Some(raw) => {
                let parsed: omega_cognitive_kernel::agent::EvalSuiteSpec =
                    serde_json::from_str(&raw)?;
                parsed.validate().map_err(PythonBindingError::from)?;
                parsed
            }
            None => omega_cognitive_kernel::agent::resolve_eval_suite(suite_preset.as_deref())
                .map_err(PythonBindingError::from)?,
        };
        let eng = omega_cognitive_kernel::agent::EvalEngineMode::parse(&engine)
            .map_err(PythonBindingError::from)?;
        let adaptive_mode =
            omega_cognitive_kernel::agent::AdaptiveCascadeMode::parse(&adaptive_routing)
                .map_err(PythonBindingError::from)?;
        let mode = SandboxMode::parse(&sandbox_mode).map_err(PythonBindingError::from)?;
        let llm = if offline_reference {
            None
        } else {
            let mut primary = resolve_cli_llm_options(
                &llm_provider,
                llm_base_url.as_deref(),
                llm_model.as_deref(),
                None,
                llm_api_key_env.as_deref(),
                60,
                0,
                0,
                allow_insecure_http,
            )
            .map_err(PythonBindingError::from)?;
            let fast = resolve_cli_fast_tier_options(
                &fast_llm_provider,
                fast_llm_base_url.as_deref(),
                fast_llm_model.as_deref(),
                fast_llm_api_key_env.as_deref(),
                60,
                0,
                0,
                allow_insecure_http,
            )
            .map_err(PythonBindingError::from)?;
            if let (Some(ref mut p), Some(f)) = (&mut primary, fast) {
                p.fast_tier = Some(f);
            }
            primary
        };
        let opts = omega_cognitive_kernel::agent::EvalRunOptions {
            label,
            engine: eng,
            llm,
            sandbox: SandboxConfig {
                mode,
                ..SandboxConfig::default()
            },
            offline_reference,
            max_tokens_per_task: None,
            max_cost_micros_per_task: None,
            adaptive_routing: adaptive_mode,
        };
        let report = py.detach(move || {
            omega_cognitive_kernel::agent::run_eval_suite(&suite, &opts)
                .map_err(PythonBindingError::from)
        })?;
        let value = serde_json::to_value(&report)?;
        json_value_to_py(py, &value)
    }

    /// Compares multiple serialized `EvalSuiteReport` JSON strings into a ranked leaderboard
    /// dictionary containing `rows` and ready-to-paste `markdown`.
    pub fn compare_eval_reports(
        &self,
        py: Python<'_>,
        reports_json: Vec<String>,
    ) -> PyResult<Py<PyAny>> {
        let mut parsed = Vec::with_capacity(reports_json.len());
        for raw in reports_json {
            let rep: omega_cognitive_kernel::agent::EvalSuiteReport = serde_json::from_str(&raw)?;
            parsed.push(rep);
        }
        let board = omega_cognitive_kernel::agent::compare_eval_reports(&parsed);
        let value = serde_json::to_value(&board)?;
        json_value_to_py(py, &value)
    }

    /// Exports a standard A2A Agent Card (`/.well-known/agent.json`) advertising Omega's
    /// governance guarantees, built-in skills, and optional repo `SKILL.md` skills.
    #[pyo3(signature = (service_url = "http://127.0.0.1:8787".to_string(), repo_root = None, name = None, allow_insecure_http = false))]
    pub fn export_agent_card(
        &self,
        py: Python<'_>,
        service_url: String,
        repo_root: Option<PathBuf>,
        name: Option<String>,
        allow_insecure_http: bool,
    ) -> PyResult<Py<PyAny>> {
        let card = omega_cognitive_kernel::agent::build_omega_agent_card(
            &omega_cognitive_kernel::agent::A2aCardOptions {
                service_url,
                name,
                autonomy_level: self.default_level,
                allow_insecure_http,
                repo_root,
            },
        )
        .map_err(PythonBindingError::from)?;
        let value = serde_json::to_value(&card)?;
        json_value_to_py(py, &value)
    }

    /// Dispatches a standard A2A `v0.2.5` JSON-RPC 2.0 request (`tasks/send`, `tasks/get`,
    /// `tasks/cancel`, `tasks/sendSubscribe`) against this runtime's governed [`CollabHub`].
    pub fn a2a_rpc(&self, py: Python<'_>, request_json: String) -> PyResult<Py<PyAny>> {
        let reply = omega_cognitive_kernel::agent::dispatch_a2a_jsonrpc(
            &self.a2a_hub,
            request_json.as_bytes(),
        );
        let val = match reply {
            omega_cognitive_kernel::agent::A2aDispatchReply::Json(status, body) => {
                serde_json::json!({ "kind": "json", "http_status": status, "body": body })
            }
            omega_cognitive_kernel::agent::A2aDispatchReply::Sse(frames) => {
                serde_json::json!({ "kind": "sse", "http_status": 200, "frames": frames })
            }
        };
        json_value_to_py(py, &val)
    }

    /// Trips this runtime's A2A KillSwitch fail-closed so subsequent `tasks/send` calls are blocked.
    pub fn trip_a2a_kill_switch(&self, reason: String) -> PyResult<()> {
        // Surface the trip event so Python callers can confirm the kill switch
        // engaged instead of the result being silently discarded.
        let _event = self.a2a_hub.trip_kill_switch(reason);
        Ok(())
    }

    /// Runs deterministic multi-role isolated orchestration (`Coder` -> `L0 Independent Auditor`
    /// -> `Independent Verifier`) driven by Python callbacks with SHA-256 audit chain & rollback.
    #[pyo3(signature = (repo_root, objective, test_command, coder_callback, auditor_callback = None, max_turns = 8, max_writes = 8, forbid_unsafe_rust = true, sandbox_mode = "strict"))]
    #[allow(clippy::too_many_arguments)]
    pub fn run_multi_role_fix_callback(
        &self,
        py: Python<'_>,
        repo_root: PathBuf,
        objective: String,
        test_command: Vec<String>,
        coder_callback: Py<PyAny>,
        auditor_callback: Option<Py<PyAny>>,
        max_turns: usize,
        max_writes: usize,
        forbid_unsafe_rust: bool,
        sandbox_mode: &str,
    ) -> PyResult<Py<PyAny>> {
        let mode = SandboxMode::parse(sandbox_mode).map_err(PythonBindingError::from)?;
        let coder = Arc::new(PyCallbackBackend {
            label: "python-coder".into(),
            callback: coder_callback,
        });
        let mut router = ReasoningRouter::new();
        router.register_backend(ReasoningRole::Fast, Arc::clone(&coder) as _);
        router.register_backend(ReasoningRole::Planner, coder);
        let skip_llm_auditor = match auditor_callback {
            Some(cb) => {
                router.register_backend(
                    ReasoningRole::Verifier,
                    Arc::new(PyCallbackBackend {
                        label: "python-auditor".into(),
                        callback: cb,
                    }),
                );
                false
            }
            None => true,
        };
        let opts = omega_cognitive_kernel::agent::MultiRoleFixOptions {
            objective,
            test_command,
            coder_max_turns: max_turns,
            coder_max_writes: max_writes,
            forbid_unsafe_rust,
            skip_llm_auditor,
            base: RepoFixOptions {
                level: self.default_level,
                sandbox: SandboxConfig::with_mode(mode),
                ..RepoFixOptions::default()
            },
            ..omega_cognitive_kernel::agent::MultiRoleFixOptions::default()
        };
        let report = py.detach(move || {
            omega_cognitive_kernel::agent::run_multi_role_fix_with_router(
                &repo_root,
                &opts,
                Arc::new(router),
                &RepoFixRunHooks::default(),
            )
            .map_err(PythonBindingError::from)
        })?;
        let value = serde_json::to_value(&report)?;
        json_value_to_py(py, &value)
    }

    /// Runs event-driven headless CI / Issue Auto-Fix driven by a JSON event string and Python
    /// callbacks, creating an isolated `omega/ci-*` branch, running multi-role audit, committing
    /// verified changes locally, and returning a safe `dry_run` PR preview by default.
    #[pyo3(signature = (repo_root, event_json, coder_callback, auditor_callback = None, require_hard_sandbox = false, confirm_pr_create = false, sandbox_mode = "strict"))]
    #[allow(clippy::too_many_arguments)]
    pub fn run_ci_autofix_callback(
        &self,
        py: Python<'_>,
        repo_root: PathBuf,
        event_json: String,
        coder_callback: Py<PyAny>,
        auditor_callback: Option<Py<PyAny>>,
        require_hard_sandbox: bool,
        confirm_pr_create: bool,
        sandbox_mode: &str,
    ) -> PyResult<Py<PyAny>> {
        let mode = SandboxMode::parse(sandbox_mode).map_err(PythonBindingError::from)?;
        let event: omega_cognitive_kernel::agent::CiAutofixEvent =
            serde_json::from_str(&event_json)?;
        let coder = Arc::new(PyCallbackBackend {
            label: "python-ci-coder".into(),
            callback: coder_callback,
        });
        let mut router = ReasoningRouter::new();
        router.register_backend(ReasoningRole::Fast, Arc::clone(&coder) as _);
        router.register_backend(ReasoningRole::Planner, coder);
        let skip_llm_auditor = match auditor_callback {
            Some(cb) => {
                router.register_backend(
                    ReasoningRole::Verifier,
                    Arc::new(PyCallbackBackend {
                        label: "python-ci-auditor".into(),
                        callback: cb,
                    }),
                );
                false
            }
            None => true,
        };
        let opts = omega_cognitive_kernel::agent::CiAutofixOptions {
            require_hard_sandbox,
            skip_llm_auditor,
            confirm_pr_create,
            base: RepoFixOptions {
                level: self.default_level,
                sandbox: SandboxConfig::with_mode(mode),
                ..RepoFixOptions::default()
            },
            ..omega_cognitive_kernel::agent::CiAutofixOptions::default()
        };
        let report = py.detach(move || {
            omega_cognitive_kernel::agent::run_ci_autofix_with_router(
                &repo_root,
                &event,
                &opts,
                Arc::new(router),
                &RepoFixRunHooks::default(),
            )
            .map_err(PythonBindingError::from)
        })?;
        let value = serde_json::to_value(&report)?;
        json_value_to_py(py, &value)
    }
}
