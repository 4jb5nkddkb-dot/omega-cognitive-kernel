//! Fail-closed Model Context Protocol (MCP) tool ecosystem adapter (`v6.5` Phase 3).
//!
//! Connects external MCP servers (local `stdio` JSON-RPC 2.0 subprocesses or
//! Streamable HTTP JSON-RPC endpoints under `http-llm`) into [`ToolRegistry`]
//! and [`ToolInvoker`] with strict security guarantees:
//! - **Fail-closed risk classification:** every discovered MCP tool defaults to
//!   [`ActionRiskTier::Destructive`] (requiring HITL under default `L2BoundedReversible`)
//!   unless explicitly classified by operator [`McpToolPolicy`] (or opted into
//!   `readOnlyHint` promotion).
//! - **Zero ambient secret leakage:** `StdioMcpTransport` clears child environments
//!   and forwards only a minimal safe baseline + explicit operator env vars.
//! - **Bounded I/O & timeouts:** caps response payloads (512 KiB), discovered tool
//!   counts (256), and per-RPC wall-clock timeouts; `HttpMcpTransport` enforces
//!   HTTPS on non-loopback hosts, disables redirects, and redacts auth tokens.

use crate::autonomy::{ActionRiskTier, AutonomyContext, AutonomyDecision, AutonomyPolicy};
use crate::memory::Embedder;
use crate::orchestrator::{RegisteredTool, ToolInvoker, ToolRegistry};
use omega_core::{AutonomyLevel, OmegaError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Default per-RPC timeout in seconds for MCP `tools/list` and `tools/call`.
pub const DEFAULT_MCP_TIMEOUT_SECS: u64 = 15;
/// Hard ceiling on tools registered from a single MCP server.
pub const MAX_MCP_TOOLS_PER_SERVER: usize = 256;
/// Hard ceiling on a single JSON-RPC response payload (512 KiB).
pub const MAX_MCP_RESPONSE_BYTES: usize = 512 * 1024;
/// MCP protocol version advertised during JSON-RPC `initialize`.
pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";

/// Safe baseline environment variables forwarded to local `stdio` MCP subprocesses.
const ALLOWED_MCP_STDIO_ENV_VARS: &[&str] = &[
    "PATH",
    "HOME",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
    "NODE_PATH",
    "VIRTUAL_ENV",
];

/// Standard MCP tool behavior annotations (untrusted hints from the remote server).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpToolAnnotations {
    /// Server claim that the tool does not mutate external state.
    #[serde(default, rename = "readOnlyHint")]
    pub read_only_hint: Option<bool>,
    /// Server claim that the tool may perform destructive/irreversible changes.
    #[serde(default, rename = "destructiveHint")]
    pub destructive_hint: Option<bool>,
    /// Server claim that repeated calls have no additional side effect.
    #[serde(default, rename = "idempotentHint")]
    pub idempotent_hint: Option<bool>,
    /// Server claim that the tool interacts with external/open-world systems.
    #[serde(default, rename = "openWorldHint")]
    pub open_world_hint: Option<bool>,
}

/// Raw tool descriptor discovered via MCP `tools/list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpDiscoveredTool {
    /// MCP tool name on the remote server.
    pub name: String,
    /// Human-readable tool description.
    #[serde(default)]
    pub description: String,
    /// JSON Schema for tool arguments.
    #[serde(default = "default_object_schema", rename = "inputSchema")]
    pub input_schema: Value,
    /// Untrusted server-provided annotations.
    #[serde(default)]
    pub annotations: McpToolAnnotations,
}

fn default_object_schema() -> Value {
    json!({ "type": "object", "properties": {} })
}

/// Fail-closed operator policy governing how discovered MCP tools are classified and gated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpToolPolicy {
    /// Fallback risk tier assigned to unclassified tools (default: [`ActionRiskTier::Destructive`]).
    pub default_tier: ActionRiskTier,
    /// When `true`, tools declaring `readOnlyHint: true` (and not `destructiveHint: true`)
    /// are classified as [`ActionRiskTier::Read`]. Defaults to `false` (fail-closed).
    pub trust_read_only_hint: bool,
    /// Explicit per-tool risk tier assignments configured by the operator.
    #[serde(default)]
    pub tool_tier_overrides: BTreeMap<String, ActionRiskTier>,
    /// Explicit tool blocklist excluded from discovery and blocked on invocation.
    #[serde(default)]
    pub denied_tools: BTreeSet<String>,
}

impl Default for McpToolPolicy {
    fn default() -> Self {
        Self {
            default_tier: ActionRiskTier::Destructive,
            trust_read_only_hint: false,
            tool_tier_overrides: BTreeMap::new(),
            denied_tools: BTreeSet::new(),
        }
    }
}

impl McpToolPolicy {
    /// Creates a fail-closed default policy (`default_tier = Destructive`, `trust_read_only_hint = false`).
    pub fn fail_closed() -> Self {
        Self::default()
    }

    /// Explicitly marks `tool_name` with the given [`ActionRiskTier`].
    pub fn with_tool_tier(mut self, tool_name: impl Into<String>, tier: ActionRiskTier) -> Self {
        self.tool_tier_overrides.insert(tool_name.into(), tier);
        self
    }

    /// Explicitly blocks `tool_name` from discovery and invocation.
    pub fn deny_tool(mut self, tool_name: impl Into<String>) -> Self {
        self.denied_tools.insert(tool_name.into());
        self
    }

    /// Opts into trusting MCP `readOnlyHint: true` annotations (still fails closed if `destructiveHint: true`).
    pub fn with_trust_read_only_hint(mut self, trust: bool) -> Self {
        self.trust_read_only_hint = trust;
        self
    }

    /// Classifies a discovered MCP tool into an effective [`ActionRiskTier`], or `None` if denied.
    pub fn classify(&self, tool: &McpDiscoveredTool) -> Option<ActionRiskTier> {
        if self.denied_tools.contains(&tool.name) {
            return None;
        }
        if let Some(&explicit) = self.tool_tier_overrides.get(&tool.name) {
            return Some(explicit);
        }
        if tool.annotations.destructive_hint == Some(true) {
            return Some(ActionRiskTier::Destructive);
        }
        if self.trust_read_only_hint && tool.annotations.read_only_hint == Some(true) {
            return Some(ActionRiskTier::Read);
        }
        Some(self.default_tier)
    }
}

/// Low-level JSON-RPC 2.0 transport backing [`McpToolBridge`].
pub trait McpTransport: Send + Sync {
    /// Logical MCP server identifier (used as namespace in `mcp::<server>::<tool>`).
    fn server_name(&self) -> &str;

    /// Executes a single JSON-RPC 2.0 method call and returns the `result` JSON value.
    fn rpc_call(&self, method: &str, params: Value) -> Result<Value>;
}

/// Validates a logical MCP server namespace identifier.
pub fn validate_mcp_server_name(name: &str) -> Result<()> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(OmegaError::Config(format!(
            "invalid MCP server name '{name}' (expected 1..=64 [A-Za-z0-9._-])"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
mod transport;

#[cfg(feature = "http-llm")]
pub use transport::HttpMcpTransport;
pub use transport::StdioMcpTransport;

/// Fail-closed bridge connecting an [`McpTransport`] to [`ToolRegistry`] and [`ToolInvoker`].
pub struct McpToolBridge {
    transport: Arc<dyn McpTransport>,
    policy: McpToolPolicy,
    default_autonomy: AutonomyPolicy,
    registered_tiers: RwLock<BTreeMap<String, ActionRiskTier>>,
}

impl McpToolBridge {
    /// Creates a new MCP tool bridge with default `L2BoundedReversible` autonomy governance.
    pub fn new(transport: Arc<dyn McpTransport>, policy: McpToolPolicy) -> Self {
        Self {
            transport,
            policy,
            default_autonomy: AutonomyPolicy::with_level(AutonomyLevel::L2BoundedReversible),
            registered_tiers: RwLock::new(BTreeMap::new()),
        }
    }

    /// Overrides the default [`AutonomyPolicy`] used when invoked via [`ToolInvoker`].
    pub fn with_autonomy_policy(mut self, autonomy: AutonomyPolicy) -> Self {
        self.default_autonomy = autonomy;
        self
    }

    /// Formats the canonical qualified tool ID (`mcp::<server>::<tool>`).
    pub fn qualified_tool_id(&self, tool_name: &str) -> String {
        format!("mcp::{}::{tool_name}", self.transport.server_name())
    }

    /// Discovers tools from the MCP server via `tools/list`, classifies each tool fail-closed
    /// under [`McpToolPolicy`], and registers allowed tools into `registry`.
    pub fn discover_and_register(
        &self,
        registry: &mut ToolRegistry,
        embedder: &dyn Embedder,
    ) -> Result<Vec<RegisteredTool>> {
        let result = self.transport.rpc_call("tools/list", json!({}))?;
        let raw_tools = result
            .get("tools")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                OmegaError::ExecutionBlocked(format!(
                    "MCP server '{}' tools/list response missing 'tools' array",
                    self.transport.server_name()
                ))
            })?;

        let mut registered = Vec::new();
        let mut tier_map = match self.registered_tiers.write() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };

        for raw in raw_tools.iter().take(MAX_MCP_TOOLS_PER_SERVER) {
            let discovered: McpDiscoveredTool =
                serde_json::from_value(raw.clone()).map_err(|e| {
                    OmegaError::ExecutionBlocked(format!(
                        "malformed tool descriptor from MCP server '{}': {e}",
                        self.transport.server_name()
                    ))
                })?;
            if discovered.name.trim().is_empty() {
                continue;
            }
            let Some(risk_tier) = self.policy.classify(&discovered) else {
                continue;
            };
            let tool_id = self.qualified_tool_id(&discovered.name);
            let tool = RegisteredTool {
                tool_id: tool_id.clone(),
                server: self.transport.server_name().to_string(),
                name: discovered.name.clone(),
                description: discovered.description.clone(),
                tags: vec![
                    "mcp".into(),
                    self.transport.server_name().to_string(),
                    risk_tier.to_string(),
                ],
                risk_tier,
                input_schema: discovered.input_schema,
                synthesized: false,
                source_sha256: None,
                revoked: false,
                embedding: Vec::new(),
            };
            registry.register(tool.clone(), embedder)?;
            tier_map.insert(tool_id, risk_tier);
            registered.push(tool);
        }

        Ok(registered)
    }

    /// Invokes a discovered MCP tool after enforcing [`AutonomyPolicy`] fail-closed.
    pub fn invoke_governed(
        &self,
        tool_id: &str,
        arguments: &Value,
        autonomy: &mut AutonomyPolicy,
        lease_secret: Option<&[u8]>,
    ) -> Result<String> {
        let prefix = format!("mcp::{}::", self.transport.server_name());
        let Some(tool_name) = tool_id.strip_prefix(&prefix) else {
            return Err(OmegaError::ExecutionBlocked(format!(
                "tool '{tool_id}' does not belong to MCP server '{}'",
                self.transport.server_name()
            )));
        };
        if self.policy.denied_tools.contains(tool_name) {
            return Err(OmegaError::ExecutionBlocked(format!(
                "MCP tool '{tool_id}' is explicitly denied by McpToolPolicy"
            )));
        }

        let risk_tier = {
            let guard = match self.registered_tiers.read() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.get(tool_id).copied().ok_or_else(|| {
                OmegaError::ExecutionBlocked(format!(
                    "MCP tool '{tool_id}' is not registered (fail-closed; run discover_and_register first)"
                ))
            })?
        };

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let ctx = AutonomyContext {
            scope: format!("mcp:{}/{tool_name}", self.transport.server_name()),
            risk_tier,
            // External MCP tools do not provide local file-byte rollback checkpoints.
            has_rollback_checkpoint: false,
            in_hard_sandbox: false,
            now_epoch_secs: now,
        };
        match autonomy.evaluate(&ctx, lease_secret) {
            AutonomyDecision::Allow => {}
            AutonomyDecision::RequireHitl { reason } => {
                return Err(OmegaError::ExecutionBlocked(format!(
                    "HITL approval required for MCP tool '{tool_id}' (tier={risk_tier}): {reason}"
                )));
            }
            AutonomyDecision::Deny { reason } => {
                return Err(OmegaError::ExecutionBlocked(format!(
                    "MCP tool '{tool_id}' denied by AutonomyPolicy (tier={risk_tier}): {reason}"
                )));
            }
        }

        let result = self.transport.rpc_call(
            "tools/call",
            json!({
                "name": tool_name,
                "arguments": arguments,
            }),
        )?;

        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let rendered = format_mcp_call_result(&result);
        if is_error {
            return Err(OmegaError::ExecutionBlocked(format!(
                "MCP tool '{tool_id}' reported error: {}",
                truncate_detail(&rendered, 512)
            )));
        }
        Ok(rendered)
    }
}

impl ToolInvoker for McpToolBridge {
    fn invoke(&self, tool_id: &str, arguments: &Value) -> Result<String> {
        let mut policy = self.default_autonomy.clone();
        self.invoke_governed(tool_id, arguments, &mut policy, None)
    }
}

fn format_mcp_call_result(result: &Value) -> String {
    if let Some(items) = result.get("content").and_then(Value::as_array) {
        let mut texts = Vec::new();
        for item in items {
            if let Some(t) = item.get("text").and_then(Value::as_str) {
                texts.push(t.to_string());
            } else {
                texts.push(item.to_string());
            }
        }
        if !texts.is_empty() {
            return texts.join("\n");
        }
    }
    result.to_string()
}

fn truncate_detail(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push_str("...");
    out
}
