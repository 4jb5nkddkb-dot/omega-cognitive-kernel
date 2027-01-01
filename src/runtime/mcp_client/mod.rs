//! Outbound MCP tool aggregator with policy enforcement, bounded adaptive rate-limit valves,
//! and write-ahead `fsync` audit logging before every downstream tool invocation.

use crate::error::{OmegaError, Result};
use crate::now_utc;
use crate::runtime::provider::ToolSpec;
use crate::runtime::risk::{CheckpointHook, RiskDecision, ToolRiskMatrix, ToolRiskTier};
use crate::types::UtcTimestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Transport configuration for an outbound MCP server registered in [`McpToolAggregator`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum McpServerTransport {
    /// Local child process speaking line-delimited JSON-RPC 2.0 over stdio.
    Stdio {
        /// Executable name or path.
        command: String,
        /// Command-line arguments passed to the child process.
        #[serde(default)]
        args: Vec<String>,
    },
    /// Remote Streamable HTTP JSON-RPC 2.0 endpoint.
    StreamableHttp {
        /// Target MCP endpoint URL.
        url: String,
        /// Optional `Authorization` header value.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        authorization: Option<String>,
    },
}

/// Gatekeeper policy and bounded adaptive valve settings for one outbound MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerPolicy {
    /// Logical server name referenced by tool calls (e.g. `"filesystem"`, `"github"`).
    pub server_name: String,
    /// Optional explicit allowlist. When non-empty, only listed tools may be invoked.
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    /// Explicit denylist. Always takes precedence over `allowed_tools`.
    #[serde(default)]
    pub denied_tools: Vec<String>,
    /// Baseline maximum tool calls per 60-second sliding window.
    pub max_calls_per_minute: u32,
    /// Lower bound for bounded adaptive valve tightening.
    pub adaptive_valve_min: u32,
    /// Step size applied when tightening on upstream errors or recovering on clean calls.
    pub adaptive_valve_step: u32,
    /// Consecutive upstream failures required before tightening the adaptive valve.
    pub error_threshold: u32,
    /// Optional three-tier risk classification matrix (`read_only` / `reversible_write` / `destructive`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk_matrix: Option<ToolRiskMatrix>,
}

impl McpServerPolicy {
    /// Create a sensible default policy for `server_name`.
    pub fn new(server_name: impl Into<String>) -> Self {
        Self {
            server_name: server_name.into(),
            allowed_tools: Vec::new(),
            denied_tools: Vec::new(),
            max_calls_per_minute: 60,
            adaptive_valve_min: 5,
            adaptive_valve_step: 5,
            error_threshold: 3,
            risk_matrix: None,
        }
    }

    /// Attach a three-tier [`ToolRiskMatrix`] to enforce `read_only`, `reversible_write`
    /// (auto-checkpoint), and `destructive` (HITL approval) guardrails.
    pub fn with_risk_matrix(mut self, matrix: ToolRiskMatrix) -> Self {
        self.risk_matrix = Some(matrix);
        self
    }

    /// Validate policy bounds so the adaptive valve remains strictly bounded.
    pub fn validate(&self) -> Result<()> {
        if self.server_name.trim().is_empty() {
            return Err(OmegaError::Config(
                "McpServerPolicy.server_name must not be empty".into(),
            ));
        }
        if self.max_calls_per_minute == 0 {
            return Err(OmegaError::Config(
                "McpServerPolicy.max_calls_per_minute must be greater than 0".into(),
            ));
        }
        if self.adaptive_valve_min == 0 || self.adaptive_valve_min > self.max_calls_per_minute {
            return Err(OmegaError::Config(
                "McpServerPolicy.adaptive_valve_min must be within 1..=max_calls_per_minute".into(),
            ));
        }
        if self.error_threshold == 0 {
            return Err(OmegaError::Config(
                "McpServerPolicy.error_threshold must be greater than 0".into(),
            ));
        }
        Ok(())
    }

    /// Evaluate whether `tool` is permitted by this server's allow/deny lists.
    pub fn check_tool_allowed(&self, tool: &str) -> std::result::Result<(), String> {
        if self.denied_tools.iter().any(|denied| denied == tool) {
            return Err(format!(
                "tool '{tool}' on server '{}' is explicitly denied by policy",
                self.server_name
            ));
        }
        if !self.allowed_tools.is_empty() && !self.allowed_tools.iter().any(|ok| ok == tool) {
            return Err(format!(
                "tool '{tool}' on server '{}' is not in allowed_tools",
                self.server_name
            ));
        }
        Ok(())
    }
}

/// Write-ahead audit record persisted (`fsync`) before any downstream MCP tool executes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolAuditRecord {
    /// Causal trace identifier from the owning task.
    pub trace_id: Uuid,
    /// Owning runtime task identifier.
    pub task_id: Uuid,
    /// Target MCP server name.
    pub server: String,
    /// Target tool name.
    pub tool: String,
    /// Whether the Gatekeeper policy and rate-limit valve permitted execution.
    pub allowed: bool,
    /// Policy decision or block reason.
    pub reason: String,
    /// Active `effective_max_calls_per_minute` at decision time.
    pub effective_max_calls_per_minute: u32,
    /// UTC timestamp when the audit record was sealed.
    pub recorded_at: UtcTimestamp,
}

/// Low-level transport abstraction for invoking a single MCP server tool.
pub trait McpTransport: Send + Sync {
    /// Execute `tools/call` on `server` with `tool` and JSON `arguments`.
    fn call_tool(&self, server: &str, tool: &str, arguments: &Value) -> Result<Value>;

    /// Query the downstream MCP server for its exposed tools (`tools/list`).
    fn list_tools(&self, _server: &str) -> Result<Vec<ToolSpec>> {
        Ok(Vec::new())
    }
}

mod transport;

pub use transport::parse_mcp_tools_list_result;
#[cfg(feature = "ureq")]
pub use transport::HttpMcpTransport;
#[cfg(any(unix, windows))]
pub use transport::StdioMcpTransport;

struct RegisteredServer {
    policy: McpServerPolicy,
    transport: Arc<dyn McpTransport>,
    effective_max_calls_per_minute: u32,
    consecutive_errors: u32,
    recent_calls: VecDeque<Instant>,
}

/// Multi-server outbound MCP aggregator enforcing Gatekeeper policies, bounded adaptive
/// rate-limit valves, and durable `fsync` write-ahead audit logging.
pub struct McpToolAggregator {
    servers: Mutex<BTreeMap<String, RegisteredServer>>,
    audit_log_path: Option<PathBuf>,
    audit_lock: Mutex<()>,
    checkpoint_hook: Option<Arc<dyn CheckpointHook>>,
}

impl std::fmt::Debug for McpToolAggregator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpToolAggregator")
            .field("audit_log_path", &self.audit_log_path)
            .finish()
    }
}

impl Default for McpToolAggregator {
    fn default() -> Self {
        Self::new(None)
    }
}

impl McpToolAggregator {
    /// Construct a new aggregator with an optional write-ahead JSONL audit log path.
    pub fn new(audit_log_path: Option<PathBuf>) -> Self {
        Self {
            servers: Mutex::new(BTreeMap::new()),
            audit_log_path,
            audit_lock: Mutex::new(()),
            checkpoint_hook: None,
        }
    }

    /// Attach a [`CheckpointHook`] invoked automatically before `reversible_write` tools execute.
    pub fn with_checkpoint_hook(mut self, hook: Arc<dyn CheckpointHook>) -> Self {
        self.checkpoint_hook = Some(hook);
        self
    }

    /// Inspect the effective [`ToolRiskTier`] for `tool` on `server` (defaults to `ReadOnly`
    /// when no risk matrix is configured on the server policy).
    pub fn classify_tool(&self, server: &str, tool: &str) -> Result<ToolRiskTier> {
        let guard = self
            .servers
            .lock()
            .map_err(|_| OmegaError::Persist("MCP aggregator lock poisoned".into()))?;
        let entry = guard
            .get(server)
            .ok_or_else(|| OmegaError::Config(format!("unknown MCP server '{server}'")))?;
        Ok(entry
            .policy
            .risk_matrix
            .as_ref()
            .map_or(ToolRiskTier::ReadOnly, |m| m.classify(server, tool)))
    }

    /// Register a downstream MCP server with its policy and transport.
    pub fn register_server(
        &self,
        policy: McpServerPolicy,
        transport: Arc<dyn McpTransport>,
    ) -> Result<()> {
        policy.validate()?;
        let effective = policy.max_calls_per_minute;
        let name = policy.server_name.clone();
        let mut guard = self
            .servers
            .lock()
            .map_err(|_| OmegaError::Persist("MCP aggregator lock poisoned".into()))?;
        guard.insert(
            name,
            RegisteredServer {
                policy,
                transport,
                effective_max_calls_per_minute: effective,
                consecutive_errors: 0,
                recent_calls: VecDeque::new(),
            },
        );
        Ok(())
    }

    /// Inspect the current effective rate limit for `server`.
    pub fn effective_rate_limit(&self, server: &str) -> Option<u32> {
        self.servers
            .lock()
            .ok()?
            .get(server)
            .map(|entry| entry.effective_max_calls_per_minute)
    }

    /// Discover policy-allowed tools across all registered MCP servers via `tools/list`.
    ///
    /// Unreachable servers are logged and skipped so one offline server does not block
    /// discovery for healthy servers.
    pub fn discover_tools(&self) -> Vec<ToolSpec> {
        let snapshot: Vec<(String, McpServerPolicy, Arc<dyn McpTransport>)> = {
            let guard = self.servers.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .map(|(name, entry)| {
                    (
                        name.clone(),
                        entry.policy.clone(),
                        Arc::clone(&entry.transport),
                    )
                })
                .collect()
        };

        let mut discovered = Vec::new();
        for (server_name, policy, transport) in snapshot {
            match transport.list_tools(&server_name) {
                Ok(tools) => {
                    for mut tool in tools {
                        if policy.check_tool_allowed(&tool.name).is_ok() {
                            tool.server = server_name.clone();
                            discovered.push(tool);
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        server = %server_name,
                        error = %err,
                        "failed to discover MCP tools via tools/list"
                    );
                }
            }
        }
        discovered
    }

    /// Restore a server's adaptive valve back to its baseline `max_calls_per_minute`.
    pub fn reset_valve(&self, server: &str) -> Result<()> {
        let mut guard = self
            .servers
            .lock()
            .map_err(|_| OmegaError::Persist("MCP aggregator lock poisoned".into()))?;
        let entry = guard
            .get_mut(server)
            .ok_or_else(|| OmegaError::Config(format!("unknown MCP server '{server}'")))?;
        entry.effective_max_calls_per_minute = entry.policy.max_calls_per_minute;
        entry.consecutive_errors = 0;
        Ok(())
    }

    fn persist_audit_record(&self, record: &ToolAuditRecord) -> Result<()> {
        let Some(path) = &self.audit_log_path else {
            return Ok(());
        };
        let _audit_guard = self
            .audit_lock
            .lock()
            .map_err(|_| OmegaError::Persist("MCP audit log lock poisoned".into()))?;
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            crate::private_fs::create_dir_all(parent)
                .map_err(|error| OmegaError::Persist(format!("create audit dir: {error}")))?;
        }
        let mut file = crate::private_fs::open_options()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|error| OmegaError::Persist(format!("open MCP audit log: {error}")))?;
        let line = serde_json::to_string(record)
            .map_err(|error| OmegaError::Persist(format!("serialize MCP audit record: {error}")))?;
        writeln!(file, "{line}")
            .map_err(|error| OmegaError::Persist(format!("write MCP audit record: {error}")))?;
        file.sync_all()
            .map_err(|error| OmegaError::Persist(format!("fsync MCP audit log: {error}")))?;
        Ok(())
    }

    /// Invoke `tool` on `server` after verifying policy + adaptive valve and syncing the
    /// write-ahead audit log to disk.
    pub fn invoke(
        &self,
        trace_id: Uuid,
        task_id: Uuid,
        server: &str,
        tool: &str,
        arguments: &Value,
    ) -> Result<Value> {
        self.invoke_with_approval(trace_id, task_id, server, tool, arguments, None)
    }

    /// Invoke `tool` on `server`, optionally supplying a verified HITL `approval_ticket_id`
    /// to authorize a `destructive` tool call.
    pub fn invoke_with_approval(
        &self,
        trace_id: Uuid,
        task_id: Uuid,
        server: &str,
        tool: &str,
        arguments: &Value,
        approval_ticket_id: Option<Uuid>,
    ) -> Result<Value> {
        let (result, _checkpoint_id) = self.invoke_with_approval_and_checkpoint(
            trace_id,
            task_id,
            server,
            tool,
            arguments,
            approval_ticket_id,
        );
        result
    }

    /// Trigger rollback on the attached [`CheckpointHook`] for `checkpoint_id`.
    ///
    /// Fails closed when no hook is attached: returning success without
    /// restoring anything would misreport a failed reversible write as rolled back.
    pub fn rollback_checkpoint(&self, checkpoint_id: Uuid, reason: &str) -> Result<()> {
        match &self.checkpoint_hook {
            Some(hook) => hook.rollback_checkpoint(checkpoint_id, reason),
            None => Err(OmegaError::ExecutionBlocked(format!(
                "no CheckpointHook attached; cannot roll back checkpoint {checkpoint_id} (reason={reason:?})"
            ))),
        }
    }

    /// Invoke `tool` on `server` and return both the tool outcome and any pre-execution
    /// `checkpoint_id` created for a `reversible_write` tool.
    pub fn invoke_with_approval_and_checkpoint(
        &self,
        trace_id: Uuid,
        task_id: Uuid,
        server: &str,
        tool: &str,
        arguments: &Value,
        approval_ticket_id: Option<Uuid>,
    ) -> (Result<Value>, Option<Uuid>) {
        let mut created_checkpoint = None;
        let res = self.invoke_inner(
            trace_id,
            task_id,
            server,
            tool,
            arguments,
            approval_ticket_id,
            &mut created_checkpoint,
        );
        (res, created_checkpoint)
    }

    #[allow(clippy::too_many_arguments)]
    fn invoke_inner(
        &self,
        trace_id: Uuid,
        task_id: Uuid,
        server: &str,
        tool: &str,
        arguments: &Value,
        approval_ticket_id: Option<Uuid>,
        created_checkpoint: &mut Option<Uuid>,
    ) -> Result<Value> {
        let (transport, decision_record, block_error) = {
            let mut guard = self
                .servers
                .lock()
                .map_err(|_| OmegaError::Persist("MCP aggregator lock poisoned".into()))?;
            let Some(entry) = guard.get_mut(server) else {
                let reason = format!("MCP server '{server}' is not registered");
                let record = ToolAuditRecord {
                    trace_id,
                    task_id,
                    server: server.to_string(),
                    tool: tool.to_string(),
                    allowed: false,
                    reason: reason.clone(),
                    effective_max_calls_per_minute: 0,
                    recorded_at: now_utc(),
                };
                drop(guard);
                self.persist_audit_record(&record)?;
                return Err(OmegaError::ExecutionBlocked(reason));
            };

            let effective = entry.effective_max_calls_per_minute;
            let risk_decision = entry
                .policy
                .risk_matrix
                .as_ref()
                .map(|m| m.evaluate(server, tool));
            if let Err(reason) = entry.policy.check_tool_allowed(tool) {
                let record = ToolAuditRecord {
                    trace_id,
                    task_id,
                    server: server.to_string(),
                    tool: tool.to_string(),
                    allowed: false,
                    reason: reason.clone(),
                    effective_max_calls_per_minute: effective,
                    recorded_at: now_utc(),
                };
                (None, record, Some(OmegaError::ExecutionBlocked(reason)))
            } else if let Some(RiskDecision::RequireApproval { reason }) = risk_decision {
                if let Some(ticket_id) = approval_ticket_id {
                    let record = ToolAuditRecord {
                        trace_id,
                        task_id,
                        server: server.to_string(),
                        tool: tool.to_string(),
                        allowed: true,
                        reason: format!("allowed_with_approval:{ticket_id}"),
                        effective_max_calls_per_minute: effective,
                        recorded_at: now_utc(),
                    };
                    (Some(Arc::clone(&entry.transport)), record, None)
                } else {
                    let record = ToolAuditRecord {
                        trace_id,
                        task_id,
                        server: server.to_string(),
                        tool: tool.to_string(),
                        allowed: false,
                        reason: reason.clone(),
                        effective_max_calls_per_minute: effective,
                        recorded_at: now_utc(),
                    };
                    (None, record, Some(OmegaError::ExecutionBlocked(reason)))
                }
            } else if matches!(risk_decision, Some(RiskDecision::AllowWithCheckpoint))
                && self.checkpoint_hook.is_none()
            {
                let reason = format!(
                    "checkpoint_required: reversible_write tool '{server}/{tool}' cannot run without a CheckpointHook"
                );
                let record = ToolAuditRecord {
                    trace_id,
                    task_id,
                    server: server.to_string(),
                    tool: tool.to_string(),
                    allowed: false,
                    reason: reason.clone(),
                    effective_max_calls_per_minute: effective,
                    recorded_at: now_utc(),
                };
                (None, record, Some(OmegaError::ExecutionBlocked(reason)))
            } else {
                let now = Instant::now();
                let window = Duration::from_secs(60);
                while let Some(front) = entry.recent_calls.front() {
                    if now.duration_since(*front) >= window {
                        entry.recent_calls.pop_front();
                    } else {
                        break;
                    }
                }
                if entry.recent_calls.len() >= effective as usize {
                    let reason = format!(
                        "rate limit exceeded for server '{server}' ({effective} calls/min)"
                    );
                    let record = ToolAuditRecord {
                        trace_id,
                        task_id,
                        server: server.to_string(),
                        tool: tool.to_string(),
                        allowed: false,
                        reason: reason.clone(),
                        effective_max_calls_per_minute: effective,
                        recorded_at: now_utc(),
                    };
                    (None, record, Some(OmegaError::ExecutionBlocked(reason)))
                } else {
                    entry.recent_calls.push_back(now);
                    let record = ToolAuditRecord {
                        trace_id,
                        task_id,
                        server: server.to_string(),
                        tool: tool.to_string(),
                        allowed: true,
                        reason: "allowed".into(),
                        effective_max_calls_per_minute: effective,
                        recorded_at: now_utc(),
                    };
                    (Some(Arc::clone(&entry.transport)), record, None)
                }
            }
        };

        // Fail-closed: seal the write-ahead audit entry on disk BEFORE executing the tool.
        self.persist_audit_record(&decision_record)?;

        if let Some(err) = block_error {
            return Err(err);
        }

        let transport = transport.ok_or_else(|| {
            OmegaError::Config(format!("MCP server '{server}' missing transport"))
        })?;
        if self.classify_tool(server, tool)? == ToolRiskTier::ReversibleWrite {
            if let Some(hook) = &self.checkpoint_hook {
                let cp_id = hook.create_checkpoint(trace_id, task_id, server, tool, arguments)?;
                *created_checkpoint = Some(cp_id);
            }
        }
        let outcome = transport.call_tool(server, tool, arguments);

        // Update bounded adaptive valve based on upstream outcome.
        if let Ok(mut guard) = self.servers.lock() {
            if let Some(entry) = guard.get_mut(server) {
                match &outcome {
                    Ok(_) => {
                        entry.consecutive_errors = 0;
                        if entry.effective_max_calls_per_minute < entry.policy.max_calls_per_minute
                        {
                            entry.effective_max_calls_per_minute = entry
                                .effective_max_calls_per_minute
                                .saturating_add(entry.policy.adaptive_valve_step)
                                .min(entry.policy.max_calls_per_minute);
                        }
                    }
                    Err(_) => {
                        entry.consecutive_errors = entry.consecutive_errors.saturating_add(1);
                        if entry.consecutive_errors >= entry.policy.error_threshold {
                            entry.effective_max_calls_per_minute = entry
                                .effective_max_calls_per_minute
                                .saturating_sub(entry.policy.adaptive_valve_step)
                                .max(entry.policy.adaptive_valve_min);
                        }
                    }
                }
            }
        }

        outcome
    }
}

#[cfg(test)]
mod tests;
