use omega_cognitive_kernel::adaptive::{AdaptiveGuard, AdaptiveMode, ParameterBound};
use omega_cognitive_kernel::persist::StateStore;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};

const PROTOCOL_VERSION: &str = "2024-11-05";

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
            "name": "omega_guard_status",
            "description": "Return current Adaptive Kernel Protocol v1 mode, confirmed policy, reconciliation status, and record counts.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "omega_guard_propose",
            "description": "Propose bounded policy parameter changes; enforces ParameterBound fail-closed (or clamps when clamp=true) and applies automatically in active mode.",
            "inputSchema": {
                "type": "object",
                "properties": {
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
            "description": "Export Adaptive Kernel Protocol v1 operational metrics in Prometheus exposition text format.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }
    ])
}

pub(crate) struct NativeMcpServer {
    guard: AdaptiveGuard,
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
        Ok(Self { guard })
    }

    pub(crate) fn handle_request(&mut self, req: &Value) -> Option<Value> {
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
        let text = match name {
            "omega_guard_status" => {
                let st = self.guard.session().machine().export_state();
                serde_json::to_string(&json!({
                    "mode": st.mode,
                    "active_permission_granted": st.active_permission_granted,
                    "schema_version": self.guard.session().schema_version(),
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
                }))?
            }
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
                let res = self
                    .guard
                    .propose_and_apply(Some(candidate), digest, clamp)?;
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
                let receipt = if unknown {
                    self.guard.record_unknown(pid)?
                } else {
                    let reward = args
                        .get("reward")
                        .and_then(Value::as_f64)
                        .ok_or_else(|| anyhow::anyhow!("missing numeric reward"))?;
                    let error_delta = args
                        .get("error_delta")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    let risk_delta = args
                        .get("risk_delta")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    self.guard
                        .record_outcome(pid, reward, error_delta, risk_delta)?
                };
                serde_json::to_string(&receipt)?
            }
            "omega_guard_recommend_recovery" => {
                let target: Option<BTreeMap<String, f64>> = match args.get("recovery_params") {
                    Some(v) if !v.is_null() => Some(serde_json::from_value(v.clone())?),
                    _ => None,
                };
                let rec = self.guard.recommend_recovery(target)?;
                serde_json::to_string(&rec)?
            }
            "omega_guard_metrics" => self.guard.to_prometheus_text(),
            other => anyhow::bail!("Unknown tool: {other}"),
        };

        Ok(json!({
            "content": [{ "type": "text", "text": text }],
            "isError": false
        }))
    }

    pub(crate) fn serve_stdio<R: BufRead, W: Write>(
        &mut self,
        reader: R,
        mut writer: W,
    ) -> anyhow::Result<()> {
        for line in reader.lines() {
            let raw = line?;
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
