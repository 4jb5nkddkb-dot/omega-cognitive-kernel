use omega_cognitive_kernel::adaptive::{
    AdaptiveConfig, AdaptiveMode, DurableAdaptiveSession, ExecutionReceipt, FeedbackOutcome,
    FeedbackRequest, ParameterBound, PolicySnapshot, ProposalDecision, ProposalRequest,
};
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

fn parse_guard_seq(id: &str) -> Option<u64> {
    for prefix in ["mcp-prop-", "mcp-req-", "mcp-exec-", "mcp-fb-"] {
        if let Some(rest) = id.strip_prefix(prefix) {
            if let Ok(n) = rest.parse::<u64>() {
                return Some(n);
            }
        }
    }
    None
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
            "description": "Propose bounded policy parameter changes; enforces ParameterBound fail-closed and applies automatically in active mode.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "candidate_params": {
                        "type": "object",
                        "additionalProperties": { "type": "number" }
                    },
                    "request_digest": { "type": "string" }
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
    session: DurableAdaptiveSession,
    mode: AdaptiveMode,
    baseline: BTreeMap<String, f64>,
    next_seq: u64,
    executions_by_proposal: BTreeMap<String, String>,
}

impl NativeMcpServer {
    pub(crate) fn open(
        store: Box<dyn StateStore>,
        mode_str: &str,
        baseline: BTreeMap<String, f64>,
        bounds: Option<BTreeMap<String, ParameterBound>>,
    ) -> anyhow::Result<Self> {
        let mode = parse_mode(mode_str)?;
        let policy = PolicySnapshot::new(0, baseline.clone())?;
        let mut session = match mode {
            AdaptiveMode::Keep => DurableAdaptiveSession::open_keep(store, policy)?,
            AdaptiveMode::Shadow => {
                DurableAdaptiveSession::open_shadow(store, AdaptiveConfig::default(), policy)?
            }
            AdaptiveMode::Active => {
                DurableAdaptiveSession::open_active(store, AdaptiveConfig::default(), policy)?
            }
            _ => anyhow::bail!("unsupported adaptive mode"),
        };
        if let Some(b) = bounds {
            session.set_parameter_bounds(b)?;
        }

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

        Ok(Self {
            session,
            mode,
            baseline,
            next_seq: max_seen.saturating_add(1),
            executions_by_proposal: BTreeMap::new(),
        })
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
                let st = self.session.machine().export_state();
                serde_json::to_string(&json!({
                    "mode": st.mode,
                    "active_permission_granted": st.active_permission_granted,
                    "schema_version": self.session.schema_version(),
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
                let seq = self.next_seq;
                self.next_seq = self.next_seq.saturating_add(1);
                let digest = args
                    .get("request_digest")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .unwrap_or_else(|| format!("mcp-digest-{seq}"));
                let resp = self.session.propose(ProposalRequest {
                    request_id: format!("mcp-req-{seq}"),
                    proposal_id: format!("mcp-prop-{seq}"),
                    request_digest: digest,
                    requested_mode: self.mode,
                    candidate_params: Some(candidate),
                })?;
                let mut applied = false;
                let mut confirmed_val = Value::Null;
                if self.mode == AdaptiveMode::Active
                    && resp.decision == ProposalDecision::ActiveProposal
                {
                    if let (Some(pid), Some(snap)) =
                        (resp.proposal_id.as_ref(), resp.candidate_snapshot.as_ref())
                    {
                        let exec_id = format!("mcp-exec-{seq}");
                        let confirmed = self.session.acknowledge_applied(ExecutionReceipt {
                            proposal_id: pid.clone(),
                            execution_id: exec_id.clone(),
                            applied_params: snap.params.clone(),
                        })?;
                        self.executions_by_proposal.insert(pid.clone(), exec_id);
                        applied = true;
                        confirmed_val = serde_json::to_value(confirmed)?;
                    }
                }
                serde_json::to_string(&json!({
                    "decision": resp.decision,
                    "state": resp.state,
                    "proposal_id": resp.proposal_id,
                    "applied": applied,
                    "params": self.session.confirmed_params(),
                    "confirmed_policy": confirmed_val,
                }))?
            }
            "omega_guard_record_outcome" => {
                let pid = args
                    .get("proposal_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("missing proposal_id"))?
                    .to_string();
                let exec_id = self
                    .executions_by_proposal
                    .get(&pid)
                    .cloned()
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "proposal_id '{pid}' has no applied execution in this server"
                        )
                    })?;
                let seq = self.next_seq;
                self.next_seq = self.next_seq.saturating_add(1);
                let outcome = if args
                    .get("unknown")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    FeedbackOutcome::Unknown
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
                    FeedbackOutcome::Completed {
                        reward,
                        error_delta,
                        risk_delta,
                    }
                };
                let receipt = self.session.feedback(FeedbackRequest {
                    feedback_id: format!("mcp-fb-{seq}"),
                    proposal_id: pid.clone(),
                    execution_id: exec_id,
                    outcome,
                })?;
                self.executions_by_proposal.remove(&pid);
                serde_json::to_string(&receipt)?
            }
            "omega_guard_recommend_recovery" => {
                let target: BTreeMap<String, f64> = match args.get("recovery_params") {
                    Some(v) if !v.is_null() => serde_json::from_value(v.clone())?,
                    _ => self.baseline.clone(),
                };
                let rec = self.session.recommend_recovery(target)?;
                serde_json::to_string(&rec)?
            }
            "omega_guard_metrics" => self.session.to_prometheus_text(),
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
