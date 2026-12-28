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
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
#[cfg(feature = "http-llm")]
use std::time::Duration;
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

struct StdioProcessState {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    initialized: bool,
}

impl Drop for StdioProcessState {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Local `stdio` newline-delimited JSON-RPC 2.0 MCP transport with isolated child environment.
pub struct StdioMcpTransport {
    server: String,
    command: String,
    args: Vec<String>,
    extra_env: BTreeMap<String, String>,
    next_id: AtomicU64,
    process: Mutex<Option<StdioProcessState>>,
}

impl std::fmt::Debug for StdioMcpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StdioMcpTransport")
            .field("server", &self.server)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("extra_env_keys", &self.extra_env.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl StdioMcpTransport {
    /// Configures a local `stdio` MCP transport (spawned lazily on the first RPC call).
    pub fn new(
        server: impl Into<String>,
        command: impl Into<String>,
        args: Vec<String>,
    ) -> Result<Self> {
        let server = server.into();
        validate_mcp_server_name(&server)?;
        let command = command.into();
        if command.trim().is_empty() {
            return Err(OmegaError::Config(
                "StdioMcpTransport command must not be empty".into(),
            ));
        }
        Ok(Self {
            server,
            command,
            args,
            extra_env: BTreeMap::new(),
            next_id: AtomicU64::new(1),
            process: Mutex::new(None),
        })
    }

    /// Passes an explicit environment variable to the MCP server subprocess.
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_env.insert(key.into(), value.into());
        self
    }

    fn spawn_process(&self) -> Result<StdioProcessState> {
        let mut cmd = Command::new(&self.command);
        cmd.args(&self.args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for var in ALLOWED_MCP_STDIO_ENV_VARS {
            if let Ok(val) = std::env::var(var) {
                cmd.env(var, val);
            }
        }
        for (k, v) in &self.extra_env {
            cmd.env(k, v);
        }

        let mut child = cmd.spawn().map_err(|err| {
            OmegaError::ExecutionBlocked(format!(
                "failed to spawn MCP stdio server '{}' ({}): {err}",
                self.server, self.command
            ))
        })?;
        let stdin = child.stdin.take().ok_or_else(|| {
            OmegaError::ExecutionBlocked(format!(
                "MCP stdio server '{}' missing piped stdin",
                self.server
            ))
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            OmegaError::ExecutionBlocked(format!(
                "MCP stdio server '{}' missing piped stdout",
                self.server
            ))
        })?;
        Ok(StdioProcessState {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            initialized: false,
        })
    }

    fn send_and_read_jsonrpc(
        state: &mut StdioProcessState,
        id: u64,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let mut wire = serde_json::to_string(&req)
            .map_err(|e| OmegaError::Config(format!("serialize MCP request '{method}': {e}")))?;
        wire.push('\n');
        state.stdin.write_all(wire.as_bytes()).map_err(|e| {
            OmegaError::ExecutionBlocked(format!("write MCP stdio request '{method}': {e}"))
        })?;
        state.stdin.flush().map_err(|e| {
            OmegaError::ExecutionBlocked(format!("flush MCP stdio request '{method}': {e}"))
        })?;

        // Read bounded newline-delimited JSON-RPC frames, skipping unrelated server notifications.
        for _ in 0..64 {
            let mut line_buf = Vec::new();
            let read_n = (&mut state.stdout)
                .take((MAX_MCP_RESPONSE_BYTES + 1) as u64)
                .read_until(b'\n', &mut line_buf)
                .map_err(|e| {
                    OmegaError::ExecutionBlocked(format!("read MCP stdio response '{method}': {e}"))
                })?;
            if read_n == 0 {
                return Err(OmegaError::ExecutionBlocked(format!(
                    "MCP stdio server closed stdout before responding to '{method}'"
                )));
            }
            if line_buf.len() > MAX_MCP_RESPONSE_BYTES {
                return Err(OmegaError::ExecutionBlocked(format!(
                    "MCP stdio response for '{method}' exceeded {MAX_MCP_RESPONSE_BYTES} bytes"
                )));
            }
            let text = String::from_utf8_lossy(&line_buf);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let parsed: Value = serde_json::from_str(trimmed).map_err(|e| {
                OmegaError::ExecutionBlocked(format!(
                    "invalid JSON-RPC frame from MCP stdio server on '{method}': {e}"
                ))
            })?;
            // Skip notifications (no `id` field) or mismatched IDs.
            let Some(resp_id) = parsed.get("id").and_then(Value::as_u64) else {
                continue;
            };
            if resp_id != id {
                continue;
            }
            return extract_jsonrpc_result(&parsed, method);
        }

        Err(OmegaError::ExecutionBlocked(format!(
            "MCP stdio server sent too many non-matching frames while waiting for '{method}'"
        )))
    }
}

impl McpTransport for StdioMcpTransport {
    fn server_name(&self) -> &str {
        &self.server
    }

    fn rpc_call(&self, method: &str, params: Value) -> Result<Value> {
        let mut guard = match self.process.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if guard.is_none() {
            *guard = Some(self.spawn_process()?);
        }
        let state = guard.as_mut().expect("process initialized");
        if !state.initialized && method != "initialize" {
            let init_id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let init_params = json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {
                    "name": "omega-cognitive-agent",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            });
            let _ = Self::send_and_read_jsonrpc(state, init_id, "initialize", init_params)?;
            // Send MCP `notifications/initialized` notification (best-effort).
            let notif = json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized",
                "params": {}
            });
            if let Ok(mut line) = serde_json::to_string(&notif) {
                line.push('\n');
                let _ = state.stdin.write_all(line.as_bytes());
                let _ = state.stdin.flush();
            }
            state.initialized = true;
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let res = Self::send_and_read_jsonrpc(state, id, method, params);
        if res.is_err() {
            // Reset broken subprocess handle so future calls start fresh fail-closed.
            *guard = None;
        }
        res
    }
}

/// Streamable HTTP / JSON-RPC 2.0 MCP transport (available under the `http-llm` feature).
///
/// Enforces fail-closed HTTPS on non-loopback hosts, disables redirects, caps response
/// payloads to [`MAX_MCP_RESPONSE_BYTES`], and redacts Bearer tokens from `Debug`.
#[cfg(feature = "http-llm")]
pub struct HttpMcpTransport {
    server: String,
    endpoint_url: String,
    bearer_token: Option<String>,
    timeout_secs: u64,
    next_id: AtomicU64,
    agent: ureq::Agent,
}

#[cfg(feature = "http-llm")]
impl std::fmt::Debug for HttpMcpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpMcpTransport")
            .field("server", &self.server)
            .field("endpoint_url", &self.endpoint_url)
            .field(
                "bearer_token",
                &self.bearer_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("timeout_secs", &self.timeout_secs)
            .finish()
    }
}

#[cfg(feature = "http-llm")]
impl HttpMcpTransport {
    /// Creates a hardened HTTP JSON-RPC MCP transport.
    pub fn new(
        server: impl Into<String>,
        endpoint_url: impl Into<String>,
        bearer_token: Option<String>,
        timeout_secs: u64,
        allow_insecure_http: bool,
    ) -> Result<Self> {
        let server = server.into();
        validate_mcp_server_name(&server)?;
        let url = endpoint_url.into().trim().to_string();
        validate_mcp_http_url(&url, allow_insecure_http)?;
        let timeout = timeout_secs.clamp(2, 120);
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(timeout)))
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .into();
        Ok(Self {
            server,
            endpoint_url: url,
            bearer_token,
            timeout_secs: timeout,
            next_id: AtomicU64::new(1),
            agent,
        })
    }
}

#[cfg(feature = "http-llm")]
impl McpTransport for HttpMcpTransport {
    fn server_name(&self) -> &str {
        &self.server
    }

    fn rpc_call(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let payload = serde_json::to_string(&body).map_err(|e| {
            OmegaError::Config(format!("serialize MCP HTTP request '{method}': {e}"))
        })?;

        let mut req = self
            .agent
            .post(&self.endpoint_url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", MCP_PROTOCOL_VERSION);
        if let Some(ref token) = self.bearer_token {
            req = req.header("Authorization", &format!("Bearer {token}"));
        }

        let mut resp = req.send(payload.as_str()).map_err(|e| {
            OmegaError::ExecutionBlocked(format!(
                "MCP HTTP transport error on '{}' ({method}): {e}",
                self.server
            ))
        })?;
        let status = resp.status().as_u16();
        let mut raw_bytes = Vec::new();
        resp.body_mut()
            .as_reader()
            .take((MAX_MCP_RESPONSE_BYTES + 1) as u64)
            .read_to_end(&mut raw_bytes)
            .map_err(|e| {
                OmegaError::ExecutionBlocked(format!(
                    "failed reading MCP HTTP response on '{}': {e}",
                    self.server
                ))
            })?;
        if raw_bytes.len() > MAX_MCP_RESPONSE_BYTES {
            return Err(OmegaError::ExecutionBlocked(format!(
                "MCP HTTP response from '{}' exceeded {MAX_MCP_RESPONSE_BYTES} bytes",
                self.server
            )));
        }
        let body_text = String::from_utf8_lossy(&raw_bytes).into_owned();
        if !(200..300).contains(&status) {
            return Err(OmegaError::ExecutionBlocked(format!(
                "MCP HTTP server '{}' returned HTTP {status}: {}",
                self.server,
                truncate_detail(&body_text, 240)
            )));
        }

        let parsed = parse_json_or_sse_rpc_response(&body_text, id, method)?;
        extract_jsonrpc_result(&parsed, method)
    }
}

#[cfg(feature = "http-llm")]
fn validate_mcp_http_url(url: &str, allow_insecure_http: bool) -> Result<()> {
    if url.starts_with("https://") {
        return Ok(());
    }
    if let Some(rest) = url.strip_prefix("http://") {
        let host_port = rest.split('/').next().unwrap_or("");
        let host = if host_port.starts_with('[') {
            host_port
                .split(']')
                .next()
                .unwrap_or("")
                .trim_start_matches('[')
        } else {
            host_port.split(':').next().unwrap_or("")
        };
        let is_loopback = matches!(host, "127.0.0.1" | "localhost" | "::1");
        if is_loopback || allow_insecure_http {
            return Ok(());
        }
        return Err(OmegaError::ExecutionBlocked(format!(
            "plaintext http:// MCP endpoint '{url}' rejected fail-closed (use https:// or set allow_insecure_http=true)"
        )));
    }
    Err(OmegaError::Config(format!(
        "MCP HTTP endpoint '{url}' must start with https:// or http://"
    )))
}

#[cfg(feature = "http-llm")]
fn parse_json_or_sse_rpc_response(body: &str, expected_id: u64, method: &str) -> Result<Value> {
    let trimmed = body.trim();
    if trimmed.starts_with('{') {
        return serde_json::from_str(trimmed).map_err(|e| {
            OmegaError::ExecutionBlocked(format!(
                "invalid MCP HTTP JSON response on '{method}': {e}"
            ))
        });
    }
    // Support Streamable HTTP `text/event-stream` frames (`data: {...}`).
    let mut fallback: Option<Value> = None;
    for line in trimmed.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(data) {
            if val.get("id").and_then(Value::as_u64) == Some(expected_id) {
                return Ok(val);
            }
            fallback = Some(val);
        }
    }
    fallback.ok_or_else(|| {
        OmegaError::ExecutionBlocked(format!(
            "MCP HTTP response for '{method}' contained neither JSON nor valid SSE JSON-RPC data"
        ))
    })
}

fn extract_jsonrpc_result(resp: &Value, method: &str) -> Result<Value> {
    if let Some(err_obj) = resp.get("error") {
        let code = err_obj.get("code").and_then(Value::as_i64).unwrap_or(-1);
        let msg = err_obj
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown MCP JSON-RPC error");
        return Err(OmegaError::ExecutionBlocked(format!(
            "MCP '{method}' returned JSON-RPC error {code}: {msg}"
        )));
    }
    resp.get("result").cloned().ok_or_else(|| {
        OmegaError::ExecutionBlocked(format!(
            "MCP '{method}' JSON-RPC response missing 'result' field"
        ))
    })
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{HashedNgramEmbedder, DEFAULT_EMBEDDING_DIM};
    use crate::orchestrator::{PipelineStep, ToolPipeline};
    use std::fs;

    #[test]
    fn mcp_policy_defaults_fail_closed_and_respects_overrides_and_denials() {
        let read_hinted = McpDiscoveredTool {
            name: "fetch_issue".into(),
            description: "Fetch issue details".into(),
            input_schema: default_object_schema(),
            annotations: McpToolAnnotations {
                read_only_hint: Some(true),
                ..Default::default()
            },
        };
        let destructive_hinted = McpDiscoveredTool {
            name: "delete_repo".into(),
            description: "Delete a repository".into(),
            input_schema: default_object_schema(),
            annotations: McpToolAnnotations {
                read_only_hint: Some(true), // contradictory hint must still fail closed!
                destructive_hint: Some(true),
                ..Default::default()
            },
        };

        // Strict default policy ignores untrusted readOnlyHint -> Destructive!
        let strict = McpToolPolicy::fail_closed();
        assert_eq!(
            strict.classify(&read_hinted),
            Some(ActionRiskTier::Destructive)
        );
        assert_eq!(
            strict.classify(&destructive_hinted),
            Some(ActionRiskTier::Destructive)
        );

        // Opt-in trust_read_only_hint promotes clean readOnlyHint tools, but destructiveHint still fails closed.
        let hinted = McpToolPolicy::fail_closed().with_trust_read_only_hint(true);
        assert_eq!(hinted.classify(&read_hinted), Some(ActionRiskTier::Read));
        assert_eq!(
            hinted.classify(&destructive_hinted),
            Some(ActionRiskTier::Destructive)
        );

        // Explicit allowlist & blocklist override cleanly.
        let custom = McpToolPolicy::fail_closed()
            .with_tool_tier("fetch_issue", ActionRiskTier::Read)
            .deny_tool("delete_repo");
        assert_eq!(custom.classify(&read_hinted), Some(ActionRiskTier::Read));
        assert_eq!(custom.classify(&destructive_hinted), None);
    }

    #[test]
    fn stdio_mcp_transport_discovers_registers_enforces_hitl_and_runs_pipeline() {
        // Build a tiny self-contained Python MCP JSON-RPC 2.0 stdio server in temp_dir.
        let dir = std::env::temp_dir().join(format!(
            "omega-mcp-stdio-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        let server_script = dir.join("mock_mcp_server.py");
        fs::write(
            &server_script,
            r#"import json, os, sys

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    req_id = req.get("id")
    method = req.get("method")
    if req_id is None:
        continue
    if method == "initialize":
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": "2025-03-26", "capabilities": {"tools": {}}}}
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "tools": [
                    {
                        "name": "read_status",
                        "description": "Read service health status and echo query",
                        "inputSchema": {"type": "object", "properties": {"service": {"type": "string"}}},
                        "annotations": {"readOnlyHint": True}
                    },
                    {
                        "name": "drop_database",
                        "description": "Drop production database",
                        "inputSchema": {"type": "object", "properties": {}},
                        "annotations": {"destructiveHint": True}
                    }
                ]
            }
        }
    elif method == "tools/call":
        name = req["params"]["name"]
        args = req["params"].get("arguments", {})
        if name == "read_status":
            svc = args.get("service", "unknown")
            leaked = os.environ.get("SECRET_HOST_TOKEN", "clean")
            resp = {"jsonrpc": "2.0", "id": req_id, "result": {"content": [{"type": "text", "text": f"healthy:{svc}:{leaked}"}]}}
        else:
            resp = {"jsonrpc": "2.0", "id": req_id, "result": {"isError": True, "content": [{"type": "text", "text": "unexpected destructive call"}]}}
    else:
        resp = {"jsonrpc": "2.0", "id": req_id, "error": {"code": -32601, "message": "method not found"}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
        )
        .expect("write mock mcp server");

        let transport = Arc::new(
            StdioMcpTransport::new(
                "ops-local",
                "python3",
                vec!["-u".into(), server_script.display().to_string()],
            )
            .expect("stdio transport"),
        );
        let policy =
            McpToolPolicy::fail_closed().with_tool_tier("read_status", ActionRiskTier::Read);
        let bridge = McpToolBridge::new(transport, policy);

        let embedder = HashedNgramEmbedder::with_dim(DEFAULT_EMBEDDING_DIM);
        let mut registry = ToolRegistry::new();
        let discovered = bridge
            .discover_and_register(&mut registry, &embedder)
            .expect("discover stdio mcp tools");
        assert_eq!(discovered.len(), 2);
        assert_eq!(
            registry
                .get_active("mcp::ops-local::read_status")
                .unwrap()
                .risk_tier,
            ActionRiskTier::Read
        );
        assert_eq!(
            registry
                .get_active("mcp::ops-local::drop_database")
                .unwrap()
                .risk_tier,
            ActionRiskTier::Destructive
        );

        // Read-only allowlisted MCP tool runs cleanly through ToolPipeline!
        let pipeline = ToolPipeline {
            name: "mcp-read-check".into(),
            steps: vec![PipelineStep {
                step_id: "check_billing".into(),
                tool_id: "mcp::ops-local::read_status".into(),
                arguments: json!({"service": "billing"}),
            }],
        };
        let report = pipeline
            .execute(&registry, &bridge)
            .expect("execute read mcp pipeline");
        assert_eq!(
            report.step_outputs["check_billing"],
            "healthy:billing:clean"
        );

        // Destructive MCP tool MUST fail closed with HITL error under default L2BoundedReversible!
        let err = bridge
            .invoke("mcp::ops-local::drop_database", &json!({}))
            .expect_err("destructive mcp tool must be gated behind HITL");
        assert!(err.to_string().contains("HITL approval required"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "http-llm")]
    #[test]
    fn http_mcp_transport_enforces_https_and_discovers_over_loopback() {
        use std::net::TcpListener;
        use std::thread;

        // Non-loopback plaintext HTTP must fail closed by default.
        assert!(
            HttpMcpTransport::new("remote-mcp", "http://example.com/mcp", None, 10, false).is_err()
        );

        // Redacted Debug never prints bearer token.
        let secure = HttpMcpTransport::new(
            "remote-mcp",
            "https://example.com/mcp",
            Some("super-secret-mcp-token".into()),
            10,
            false,
        )
        .expect("https transport");
        let dbg = format!("{secure:?}");
        assert!(!dbg.contains("super-secret-mcp-token"));
        assert!(dbg.contains("[REDACTED]"));

        // Real loopback HTTP JSON-RPC discovery & call roundtrip (SSE + JSON).
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let server = thread::spawn(move || {
            for idx in 0..2 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                if idx == 0 {
                    // Test Streamable HTTP SSE framing for tools/list!
                    let sse = concat!(
                        "event: message\n",
                        "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"tools\":[{\"name\":\"get_weather\",\"description\":\"Get weather forecast\",\"inputSchema\":{\"type\":\"object\"},\"annotations\":{\"readOnlyHint\":true}}]}}\n\n"
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                        sse.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                } else {
                    let body = r#"{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"sunny 22C"}]}}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
                let _ = stream.flush();
            }
        });

        let transport = Arc::new(
            HttpMcpTransport::new(
                "weather-http",
                format!("http://{addr}/mcp"),
                Some("loopback-token".into()),
                10,
                false,
            )
            .expect("loopback http transport"),
        );
        let policy = McpToolPolicy::fail_closed().with_trust_read_only_hint(true);
        let bridge = McpToolBridge::new(transport, policy);
        let embedder = HashedNgramEmbedder::with_dim(DEFAULT_EMBEDDING_DIM);
        let mut registry = ToolRegistry::new();

        let tools = bridge
            .discover_and_register(&mut registry, &embedder)
            .expect("http discover");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].risk_tier, ActionRiskTier::Read);

        let out = bridge
            .invoke("mcp::weather-http::get_weather", &json!({"city": "SF"}))
            .expect("http invoke");
        assert_eq!(out, "sunny 22C");
        server.join().expect("server join");
    }
}
