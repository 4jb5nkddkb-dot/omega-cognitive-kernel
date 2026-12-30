//! MCP transports (`StdioMcpTransport` and optional `HttpMcpTransport` under `http-llm`).

#[cfg(feature = "http-llm")]
use super::truncate_detail;
use super::{
    validate_mcp_server_name, McpTransport, ALLOWED_MCP_STDIO_ENV_VARS, MAX_MCP_RESPONSE_BYTES,
    MCP_PROTOCOL_VERSION,
};
use omega_core::{OmegaError, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
#[cfg(feature = "http-llm")]
use std::time::Duration;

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
/// payloads to [`MAX_MCP_RESPONSE_BYTES`], tracks `Mcp-Session-Id` across requests per
/// MCP `2025-03-26` Streamable HTTP, and redacts Bearer tokens from `Debug`.
#[cfg(feature = "http-llm")]
pub struct HttpMcpTransport {
    server: String,
    endpoint_url: String,
    bearer_token: Option<String>,
    timeout_secs: u64,
    next_id: AtomicU64,
    session_id: std::sync::RwLock<Option<String>>,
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
            .field("has_session_id", &self.session_id().is_some())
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
            session_id: std::sync::RwLock::new(None),
            agent,
        })
    }

    /// Returns the currently negotiated `Mcp-Session-Id`, if any.
    pub fn session_id(&self) -> Option<String> {
        self.session_id.read().ok().and_then(|guard| guard.clone())
    }

    /// Runs the stateful MCP `2025-03-26` Streamable HTTP handshake (`initialize` +
    /// `notifications/initialized`), capturing any `Mcp-Session-Id` returned by the server.
    pub fn initialize_session(&self) -> Result<Value> {
        let result = self.rpc_call(
            "initialize",
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {
                    "name": "omega-cognitive-agent",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }),
        )?;
        let notif = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
            "params": {}
        });
        if let Ok(payload) = serde_json::to_string(&notif) {
            let mut req = self
                .agent
                .post(&self.endpoint_url)
                .header("Content-Type", "application/json")
                .header("Accept", "application/json, text/event-stream")
                .header("MCP-Protocol-Version", MCP_PROTOCOL_VERSION);
            if let Some(ref token) = self.bearer_token {
                req = req.header("Authorization", &format!("Bearer {token}"));
            }
            if let Some(ref sid) = self.session_id() {
                req = req.header("Mcp-Session-Id", sid);
            }
            let _ = req.send(payload.as_str());
        }
        Ok(result)
    }

    fn record_session_id(&self, raw: &str) {
        let trimmed = raw.trim();
        if !trimmed.is_empty()
            && trimmed.len() <= 256
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_graphic() && b != b'\r' && b != b'\n')
        {
            if let Ok(mut guard) = self.session_id.write() {
                *guard = Some(trimmed.to_string());
            }
        }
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
        if let Some(ref sid) = self.session_id() {
            req = req.header("Mcp-Session-Id", sid);
        }

        let mut resp = req.send(payload.as_str()).map_err(|e| {
            OmegaError::ExecutionBlocked(format!(
                "MCP HTTP transport error on '{}' ({method}): {e}",
                self.server
            ))
        })?;
        let status = resp.status().as_u16();
        if let Some(sid_hdr) = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            self.record_session_id(sid_hdr);
        }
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
pub(super) fn validate_mcp_http_url(url: &str, allow_insecure_http: bool) -> Result<()> {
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
pub(super) fn parse_json_or_sse_rpc_response(
    body: &str,
    expected_id: u64,
    method: &str,
) -> Result<Value> {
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
