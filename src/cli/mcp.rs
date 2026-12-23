use omega_cognitive_kernel::adaptive::{
    AdaptiveGuard, AdaptiveMode, ParameterBound, ScopedAdaptiveGuard,
};
use omega_cognitive_kernel::l0::AttributionTracker;
use omega_cognitive_kernel::persist::StateStore;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;

const PROTOCOL_VERSION: &str = "2024-11-05";

pub(crate) const DEFAULT_BASELINE_JSON: &str = r#"{"max_concurrency":4.0,"retry_backoff_ms":40.0}"#;

#[derive(Debug, Clone)]
pub(crate) struct McpTemplatePreset {
    pub(crate) name: &'static str,
    pub(crate) summary: &'static str,
    pub(crate) baseline: BTreeMap<String, f64>,
    pub(crate) bounds: BTreeMap<String, ParameterBound>,
}

pub(crate) fn builtin_mcp_templates() -> anyhow::Result<Vec<McpTemplatePreset>> {
    let api_gateway = McpTemplatePreset {
        name: "api-gateway",
        summary: "LLM/API gateway concurrency, retry backoff, and timeout guard",
        baseline: BTreeMap::from([
            ("max_concurrency".to_string(), 4.0),
            ("retry_backoff_ms".to_string(), 100.0),
            ("timeout_ms".to_string(), 5000.0),
        ]),
        bounds: BTreeMap::from([
            (
                "max_concurrency".to_string(),
                ParameterBound::new(1.0, 16.0, Some(2.0))?,
            ),
            (
                "retry_backoff_ms".to_string(),
                ParameterBound::new(50.0, 2000.0, Some(200.0))?,
            ),
            (
                "timeout_ms".to_string(),
                ParameterBound::new(1000.0, 30000.0, Some(2000.0))?,
            ),
        ]),
    };

    let agent_tools = McpTemplatePreset {
        name: "agent-tools",
        summary: "AI agent tool-call rate, batch size, and cooldown budget guard",
        baseline: BTreeMap::from([
            ("max_calls_per_min".to_string(), 20.0),
            ("max_batch_size".to_string(), 5.0),
            ("cooldown_ms".to_string(), 250.0),
        ]),
        bounds: BTreeMap::from([
            (
                "max_calls_per_min".to_string(),
                ParameterBound::new(2.0, 60.0, Some(10.0))?,
            ),
            (
                "max_batch_size".to_string(),
                ParameterBound::new(1.0, 10.0, Some(2.0))?,
            ),
            (
                "cooldown_ms".to_string(),
                ParameterBound::new(100.0, 5000.0, Some(500.0))?,
            ),
        ]),
    };

    let strict_safe = McpTemplatePreset {
        name: "strict-safe",
        summary: "Tight production guard with small step limits and strict error budget",
        baseline: BTreeMap::from([
            ("max_concurrency".to_string(), 2.0),
            ("max_retries".to_string(), 1.0),
            ("error_budget_ratio".to_string(), 0.02),
        ]),
        bounds: BTreeMap::from([
            (
                "max_concurrency".to_string(),
                ParameterBound::new(1.0, 4.0, Some(1.0))?,
            ),
            (
                "max_retries".to_string(),
                ParameterBound::new(0.0, 3.0, Some(1.0))?,
            ),
            (
                "error_budget_ratio".to_string(),
                ParameterBound::new(0.005, 0.05, Some(0.01))?,
            ),
        ]),
    };

    Ok(vec![api_gateway, agent_tools, strict_safe])
}

pub(crate) fn format_mcp_templates_help() -> anyhow::Result<String> {
    let templates = builtin_mcp_templates()?;
    let mut out = String::from(
        "Built-in Omega MCP Guard templates (default mode: shadow):

",
    );
    for preset in &templates {
        out.push_str(&format!(
            "  {} — {}
",
            preset.name, preset.summary
        ));
        out.push_str(&format!(
            "    baseline: {}
",
            serde_json::to_string(&preset.baseline)?
        ));
        out.push_str(&format!(
            "    bounds:   {}
",
            serde_json::to_string(&preset.bounds)?
        ));
        out.push_str(&format!(
            "    launch:   omega-kernel mcp-serve --template {} --mode shadow

",
            preset.name
        ));
    }
    Ok(out)
}

pub(crate) type ResolvedMcpParams = (
    BTreeMap<String, f64>,
    Option<BTreeMap<String, ParameterBound>>,
);

pub(crate) fn resolve_mcp_serve_params(
    template: Option<&str>,
    baseline_json: Option<&str>,
    bounds_json: Option<&str>,
) -> anyhow::Result<ResolvedMcpParams> {
    let (mut baseline, mut bounds) = match template {
        Some(raw_name) => {
            let normalized = raw_name.trim().to_ascii_lowercase();
            let templates = builtin_mcp_templates()?;
            let preset = templates
                .into_iter()
                .find(|p| p.name == normalized)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "unknown --template {raw_name:?}; expected one of: api-gateway, agent-tools, strict-safe"
                    )
                })?;
            (preset.baseline, Some(preset.bounds))
        }
        None => (serde_json::from_str(DEFAULT_BASELINE_JSON)?, None),
    };

    if let Some(raw) = baseline_json {
        baseline = serde_json::from_str(raw)?;
    }
    if let Some(raw) = bounds_json {
        bounds = Some(serde_json::from_str(raw)?);
    }
    Ok((baseline, bounds))
}

fn parse_mode(mode: &str) -> anyhow::Result<AdaptiveMode> {
    match mode.to_ascii_lowercase().as_str() {
        "keep" => Ok(AdaptiveMode::Keep),
        "shadow" => Ok(AdaptiveMode::Shadow),
        "active" => Ok(AdaptiveMode::Active),
        other => anyhow::bail!("unsupported mode {other:?}; expected keep, shadow, or active"),
    }
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "omega_guard_register_scope",
            "description": "Register or reload an isolated AdaptiveGuard scope when running mcp-serve with --state-dir.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": { "type": "string" },
                    "mode": { "type": "string", "enum": ["keep", "shadow", "active"] },
                    "baseline_params": {
                        "type": "object",
                        "additionalProperties": { "type": "number" }
                    },
                    "bounds": {
                        "type": "object",
                        "additionalProperties": {
                            "type": "object",
                            "properties": {
                                "min": { "type": "number" },
                                "max": { "type": "number" },
                                "max_step_delta": { "type": "number" }
                            },
                            "required": ["min", "max"]
                        }
                    }
                },
                "required": ["scope"],
                "additionalProperties": false
            }
        },
        {
            "name": "omega_guard_scopes",
            "description": "List all registered AdaptiveGuard scopes in sorted order.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "omega_guard_status",
            "description": "Return current Adaptive Kernel Protocol v1 mode, confirmed policy, reconciliation status, and record counts (optionally for a specific scope).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": { "type": "string" }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "omega_guard_propose",
            "description": "Propose bounded policy parameter changes; enforces ParameterBound fail-closed (or clamps when clamp=true) and applies automatically in active mode.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": { "type": "string" },
                    "candidate_params": {
                        "type": "object",
                        "additionalProperties": { "type": "number" }
                    },
                    "request_digest": { "type": "string" },
                    "clamp": { "type": "boolean", "default": false }
                },
                "required": ["candidate_params"],
                "additionalProperties": false
            }
        },
        {
            "name": "omega_guard_record_outcome",
            "description": "Record completed or unknown execution feedback for a previously applied proposal_id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": { "type": "string" },
                    "proposal_id": { "type": "string" },
                    "reward": { "type": "number" },
                    "error_delta": { "type": "number", "default": 0.0 },
                    "risk_delta": { "type": "number", "default": 0.0 },
                    "unknown": { "type": "boolean", "default": false }
                },
                "required": ["proposal_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "omega_guard_recommend_recovery",
            "description": "Produce a monotonic versioned recovery recommendation targeting baseline or custom params.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": { "type": "string" },
                    "recovery_params": {
                        "type": "object",
                        "additionalProperties": { "type": "number" }
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "omega_guard_metrics",
            "description": "Export Adaptive Kernel Protocol v1 operational metrics in Prometheus exposition text format (aggregated with scope labels in --state-dir mode).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": { "type": "string" }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "omega_guard_classify",
            "description": "Classify telemetry into none/sensor/model/input error attribution and advance the shan/not_shan hysteresis streak tracker.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "error": { "type": "number" },
                    "sensor_confidence": { "type": "number", "default": 1.0 },
                    "input_valid": { "type": "boolean", "default": true }
                },
                "required": ["error"],
                "additionalProperties": false
            }
        }
    ])
}

fn format_guard_status(guard: &AdaptiveGuard) -> anyhow::Result<String> {
    let st = guard.session().machine().export_state();
    Ok(serde_json::to_string(&json!({
        "mode": st.mode,
        "active_permission_granted": st.active_permission_granted,
        "schema_version": guard.session().schema_version(),
        "revision": st.revision,
        "confirmed_policy": st.confirmed_policy,
        "pending_active_proposal_id": st.pending_active_proposal_id,
        "reconciliation_required": st.reconciliation_required,
        "counts": {
            "proposals": st.proposals.len(),
            "requests": st.requests.len(),
            "feedbacks": st.feedbacks.len(),
            "expired_tombstones": st.expired_tombstones.len(),
        }
    }))?)
}

enum McpBackend {
    Single(Box<AdaptiveGuard>),
    Scoped {
        manager: ScopedAdaptiveGuard,
        default_mode: AdaptiveMode,
        default_baseline: BTreeMap<String, f64>,
        default_bounds: Option<BTreeMap<String, ParameterBound>>,
    },
}

pub(crate) struct NativeMcpServer {
    backend: McpBackend,
    tracker: AttributionTracker,
}

impl NativeMcpServer {
    pub(crate) fn open(
        store: Box<dyn StateStore>,
        mode_str: &str,
        baseline: BTreeMap<String, f64>,
        bounds: Option<BTreeMap<String, ParameterBound>>,
    ) -> anyhow::Result<Self> {
        let mode = parse_mode(mode_str)?;
        let guard = AdaptiveGuard::open(store, mode, baseline, bounds)?;
        Ok(Self {
            backend: McpBackend::Single(Box::new(guard)),
            tracker: AttributionTracker::default(),
        })
    }

    pub(crate) fn open_scoped_with_backend_and_lease(
        state_dir: Option<PathBuf>,
        backend: &str,
        mode_str: &str,
        baseline: BTreeMap<String, f64>,
        bounds: Option<BTreeMap<String, ParameterBound>>,
        lease_manager: Option<omega_cognitive_kernel::ha::LeaseManager>,
    ) -> anyhow::Result<Self> {
        let default_mode = parse_mode(mode_str)?;
        let manager = match backend.to_ascii_lowercase().as_str() {
            "json" => ScopedAdaptiveGuard::new(state_dir)?,
            "sqlite" => {
                #[cfg(feature = "sqlite")]
                {
                    let dir = state_dir.ok_or_else(|| {
                        anyhow::anyhow!("--state-dir-backend sqlite requires --state-dir <DIR>")
                    })?;
                    ScopedAdaptiveGuard::with_sqlite_dir(dir)?
                }
                #[cfg(not(feature = "sqlite"))]
                {
                    let _ = state_dir;
                    anyhow::bail!(
                        "SQLite scoped backend requires building with `--features sqlite` or `--features sqlite-bundled`"
                    );
                }
            }
            other => anyhow::bail!(
                "unsupported --state-dir-backend {other:?}; expected 'json' or 'sqlite'"
            ),
        };
        let manager = match lease_manager {
            Some(lease) => manager.try_with_lease(lease).map_err(|e| {
                anyhow::anyhow!("failed to attach HA lease to ScopedAdaptiveGuard: {e}")
            })?,
            None => manager,
        };
        Ok(Self {
            backend: McpBackend::Scoped {
                manager,
                default_mode,
                default_baseline: baseline,
                default_bounds: bounds,
            },
            tracker: AttributionTracker::default(),
        })
    }

    fn resolve_guard(&self, scope: Option<&str>) -> anyhow::Result<&AdaptiveGuard> {
        match &self.backend {
            McpBackend::Single(guard) => {
                if let Some(name) = scope {
                    anyhow::bail!(
                        "scope '{name}' requested in single-guard mode; start mcp-serve with --state-dir for multi-route scopes"
                    );
                }
                Ok(guard)
            }
            McpBackend::Scoped { manager, .. } => {
                let target = scope.unwrap_or("default");
                manager.guard(target).ok_or_else(|| {
                    anyhow::anyhow!(
                        "unregistered guard scope '{target}'; call omega_guard_register_scope first"
                    )
                })
            }
        }
    }

    pub(crate) fn handle_request(&mut self, req: &Value) -> Option<Value> {
        if !req.is_object() {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": {
                    "code": -32600,
                    "message": "Invalid Request: JSON-RPC payload must be a single object"
                }
            }));
        }
        let req_id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        if req_id.is_none() && method.starts_with("notifications/") {
            return None;
        }
        let id = req_id.unwrap_or(Value::Null);

        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "omega-cognitive-kernel",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tool_definitions() })),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                self.call_tool(name, &args)
            }
            other => {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": format!("Method not found: {other}") }
                }));
            }
        };

        match result {
            Ok(val) => Some(json!({ "jsonrpc": "2.0", "id": id, "result": val })),
            Err(err) => Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32602, "message": err.to_string() }
            })),
        }
    }

    fn call_tool(&mut self, name: &str, args: &Value) -> anyhow::Result<Value> {
        let scope = args.get("scope").and_then(Value::as_str);
        let text = match name {
            "omega_guard_register_scope" => {
                let target = scope.ok_or_else(|| anyhow::anyhow!("missing scope"))?;
                match &mut self.backend {
                    McpBackend::Single(_) => {
                        anyhow::bail!(
                            "omega_guard_register_scope requires starting mcp-serve with --state-dir"
                        );
                    }
                    McpBackend::Scoped {
                        manager,
                        default_mode,
                        default_baseline,
                        default_bounds,
                    } => {
                        let mode = match args.get("mode").and_then(Value::as_str) {
                            Some(raw) => parse_mode(raw)?,
                            None => *default_mode,
                        };
                        let baseline: BTreeMap<String, f64> = match args.get("baseline_params") {
                            Some(v) if !v.is_null() => serde_json::from_value(v.clone())?,
                            _ => default_baseline.clone(),
                        };
                        let bounds: Option<BTreeMap<String, ParameterBound>> =
                            match args.get("bounds") {
                                Some(v) if !v.is_null() => Some(serde_json::from_value(v.clone())?),
                                _ => default_bounds.clone(),
                            };
                        let guard = manager.register(target, baseline, mode, bounds)?;
                        serde_json::to_string(&json!({
                            "scope": target,
                            "stats": guard.stats(),
                        }))?
                    }
                }
            }
            "omega_guard_scopes" => {
                let scopes = match &self.backend {
                    McpBackend::Single(_) => vec!["default".to_string()],
                    McpBackend::Scoped { manager, .. } => manager.scopes(),
                };
                serde_json::to_string(&json!({ "scopes": scopes }))?
            }
            "omega_guard_status" => match (&self.backend, scope) {
                (McpBackend::Scoped { manager, .. }, None) => serde_json::to_string(&json!({
                    "scopes": manager.scopes(),
                    "guards": manager.all_stats(),
                }))?,
                _ => {
                    let guard = self.resolve_guard(scope)?;
                    format_guard_status(guard)?
                }
            },
            "omega_guard_propose" => {
                let candidate: BTreeMap<String, f64> = serde_json::from_value(
                    args.get("candidate_params")
                        .cloned()
                        .ok_or_else(|| anyhow::anyhow!("missing candidate_params"))?,
                )?;
                let digest = args
                    .get("request_digest")
                    .and_then(Value::as_str)
                    .map(String::from);
                let clamp = args.get("clamp").and_then(Value::as_bool).unwrap_or(false);
                let res = match &mut self.backend {
                    McpBackend::Single(guard) => {
                        if scope.is_some() {
                            anyhow::bail!("scope is not supported in single-guard mode");
                        }
                        guard.propose_and_apply(Some(candidate), digest, clamp)?
                    }
                    McpBackend::Scoped {
                        manager,
                        default_mode,
                        default_baseline,
                        default_bounds,
                    } => {
                        let target = scope.unwrap_or("default");
                        if manager.guard(target).is_none() {
                            if scope.is_some() {
                                anyhow::bail!("unregistered guard scope '{target}'");
                            }
                            manager.register(
                                target,
                                default_baseline.clone(),
                                *default_mode,
                                default_bounds.clone(),
                            )?;
                        }
                        manager.propose_and_apply(target, Some(candidate), digest, clamp)?
                    }
                };
                serde_json::to_string(&res)?
            }
            "omega_guard_record_outcome" => {
                let pid = args
                    .get("proposal_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("missing proposal_id"))?;
                let unknown = args
                    .get("unknown")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let reward = args.get("reward").and_then(Value::as_f64).unwrap_or(0.0);
                let error_delta = args
                    .get("error_delta")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let risk_delta = args
                    .get("risk_delta")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let receipt = match &mut self.backend {
                    McpBackend::Single(guard) => {
                        if scope.is_some() {
                            anyhow::bail!("scope is not supported in single-guard mode");
                        }
                        if unknown {
                            guard.record_unknown(pid)?
                        } else {
                            if !args.get("reward").and_then(Value::as_f64).is_some() {
                                anyhow::bail!("missing numeric reward");
                            }
                            guard.record_outcome(pid, reward, error_delta, risk_delta)?
                        }
                    }
                    McpBackend::Scoped { manager, .. } => {
                        let target = scope.unwrap_or("default");
                        if manager.guard(target).is_none() {
                            anyhow::bail!("unregistered guard scope '{target}'");
                        }
                        if unknown {
                            manager.record_unknown(target, pid)?
                        } else {
                            if !args.get("reward").and_then(Value::as_f64).is_some() {
                                anyhow::bail!("missing numeric reward");
                            }
                            manager.record_outcome(target, pid, reward, error_delta, risk_delta)?
                        }
                    }
                };
                serde_json::to_string(&receipt)?
            }
            "omega_guard_recommend_recovery" => {
                let target: Option<BTreeMap<String, f64>> = match args.get("recovery_params") {
                    Some(v) if !v.is_null() => Some(serde_json::from_value(v.clone())?),
                    _ => None,
                };
                let guard = self.resolve_guard(scope)?;
                let rec = guard.recommend_recovery(target)?;
                serde_json::to_string(&rec)?
            }
            "omega_guard_metrics" => match (&self.backend, scope) {
                (McpBackend::Scoped { manager, .. }, None) => manager.to_prometheus_text(),
                _ => {
                    let guard = self.resolve_guard(scope)?;
                    guard.to_prometheus_text()
                }
            },
            "omega_guard_classify" => {
                let error = args
                    .get("error")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| anyhow::anyhow!("missing numeric error"))?;
                let sensor_confidence = args
                    .get("sensor_confidence")
                    .and_then(Value::as_f64)
                    .unwrap_or(1.0);
                let input_valid = args
                    .get("input_valid")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let snap = self
                    .tracker
                    .observe_metrics(error, sensor_confidence, input_valid);
                serde_json::to_string(&snap)?
            }
            other => anyhow::bail!("Unknown tool: {other}"),
        };

        Ok(json!({
            "content": [{ "type": "text", "text": text }],
            "isError": false
        }))
    }

    pub(crate) fn serve_stdio<R: BufRead, W: Write>(
        &mut self,
        mut reader: R,
        mut writer: W,
    ) -> anyhow::Result<()> {
        use crate::cli::helpers::{read_bounded_stdio_line, StdioLine, MAX_STDIO_JSONRPC_BYTES};
        loop {
            let raw = match read_bounded_stdio_line(&mut reader, MAX_STDIO_JSONRPC_BYTES)? {
                StdioLine::Eof => break,
                StdioLine::TooLarge => {
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": {
                            "code": -32600,
                            "message": format!("Request exceeded {MAX_STDIO_JSONRPC_BYTES}-byte safety cap")
                        }
                    });
                    writeln!(writer, "{}", serde_json::to_string(&resp)?)?;
                    writer.flush()?;
                    continue;
                }
                StdioLine::Line(line) => line,
            };
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let resp = match serde_json::from_str::<Value>(trimmed) {
                Ok(req) => self.handle_request(&req),
                Err(err) => Some(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {err}") }
                })),
            };
            if let Some(payload) = resp {
                writeln!(writer, "{}", serde_json::to_string(&payload)?)?;
                writer.flush()?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omega_cognitive_kernel::persist::MemoryStateStore;

    #[test]
    fn builtin_templates_resolve_and_enforce_bounds_fail_closed() {
        for name in ["api-gateway", "agent-tools", "strict-safe"] {
            let (baseline, bounds) =
                resolve_mcp_serve_params(Some(name), None, None).expect("resolve template");
            assert!(!baseline.is_empty());
            let bounds = bounds.expect("template must include bounds");
            assert_eq!(baseline.len(), bounds.len());

            let store = Box::new(MemoryStateStore::new());
            let mut server = NativeMcpServer::open(store, "shadow", baseline.clone(), Some(bounds))
                .expect("open server");
            let first_param = baseline.keys().next().expect("param key").clone();

            // Out-of-bounds jump must be rejected fail-closed.
            let propose_req = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "omega_guard_propose",
                    "arguments": {
                        "candidate_params": { first_param.clone(): 999999.0 }
                    }
                }
            });
            let resp = server.handle_request(&propose_req).expect("response");
            assert!(
                resp.get("error").is_some() || resp["result"]["isError"].as_bool() == Some(true),
                "template {name} must reject out-of-bounds jump: {resp}"
            );
        }
    }

    #[test]
    fn unknown_template_returns_actionable_error() {
        let err = resolve_mcp_serve_params(Some("nonexistent"), None, None)
            .expect_err("unknown template must fail");
        let msg = err.to_string();
        assert!(msg.contains("api-gateway"));
        assert!(msg.contains("agent-tools"));
        assert!(msg.contains("strict-safe"));
    }

    #[test]
    fn format_templates_help_lists_all_three_presets() {
        let text = format_mcp_templates_help().expect("format help");
        for name in ["api-gateway", "agent-tools", "strict-safe"] {
            assert!(text.contains(name), "missing {name} in help output");
        }
    }

    #[test]
    fn default_without_template_preserves_legacy_baseline() {
        let (baseline, bounds) =
            resolve_mcp_serve_params(None, None, None).expect("legacy defaults");
        assert_eq!(baseline.get("max_concurrency"), Some(&4.0));
        assert_eq!(baseline.get("retry_backoff_ms"), Some(&40.0));
        assert!(bounds.is_none());
    }
}
