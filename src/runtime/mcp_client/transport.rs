//! Outbound MCP JSON-RPC 2.0 transports (`stdio` subprocess and Streamable HTTP).

use super::McpTransport;
use crate::error::{OmegaError, Result};
use crate::runtime::provider::ToolSpec;
use serde_json::{json, Value};
#[cfg(any(unix, windows))]
use std::io::Write;
#[cfg(any(unix, windows))]
use std::sync::{Arc, Mutex};
#[cfg(feature = "ureq")]
use std::time::Duration;

/// Parse an MCP `tools/list` JSON-RPC `result` object into [`ToolSpec`] entries.
pub fn parse_mcp_tools_list_result(server: &str, result: &Value) -> Result<Vec<ToolSpec>> {
    let Some(tools) = result.get("tools").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut specs = Vec::with_capacity(tools.len());
    for entry in tools {
        let Some(name) = entry.get("name").and_then(Value::as_str) else {
            continue;
        };
        let trimmed = name.trim();
        if trimmed.is_empty() {
            continue;
        }
        let description = entry
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let input_schema = entry
            .get("inputSchema")
            .or_else(|| entry.get("input_schema"))
            .cloned()
            .unwrap_or_else(|| json!({"type": "object"}));
        specs.push(ToolSpec {
            server: server.to_string(),
            name: trimmed.to_string(),
            description,
            input_schema,
        });
    }
    Ok(specs)
}

/// Streamable HTTP JSON-RPC 2.0 [`McpTransport`] using `ureq`.
#[cfg(feature = "ureq")]
#[derive(Clone)]
pub struct HttpMcpTransport {
    url: String,
    authorization: Option<String>,
    timeout_secs: u64,
}

#[cfg(feature = "ureq")]
impl std::fmt::Debug for HttpMcpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpMcpTransport")
            .field("url", &self.url)
            .field(
                "authorization",
                &self.authorization.as_ref().map(|_| "<redacted>"),
            )
            .field("timeout_secs", &self.timeout_secs)
            .finish()
    }
}

#[cfg(feature = "ureq")]
impl HttpMcpTransport {
    /// Create a Streamable HTTP MCP transport targeting `url`.
    pub fn new(url: impl Into<String>, authorization: Option<String>, timeout_secs: u64) -> Self {
        Self {
            url: url.into(),
            authorization,
            timeout_secs: timeout_secs.max(1),
        }
    }
}

#[cfg(feature = "ureq")]
impl HttpMcpTransport {
    fn send_jsonrpc(&self, method: &str, params: Value) -> Result<Value> {
        let parsed = url::Url::parse(self.url.trim()).map_err(|_| {
            OmegaError::Config(
                "HttpMcpTransport URL must be a valid http:// or https:// URL".into(),
            )
        })?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(OmegaError::Config(
                "HttpMcpTransport URL must use http:// or https:// with a host".into(),
            ));
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(OmegaError::Config(
                "HttpMcpTransport URL must not embed credentials in userinfo".into(),
            ));
        }
        let is_https = parsed.scheme() == "https";
        let payload = json!({
            "jsonrpc": "2.0",
            "id": crate::new_uuid().to_string(),
            "method": method,
            "params": params,
        });
        crate::ensure_ureq_tls_provider();
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(self.timeout_secs)))
            .https_only(is_https)
            .max_redirects(0)
            .build()
            .new_agent();
        let mut req = agent
            .post(&self.url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json");
        if let Some(auth) = &self.authorization {
            req = req.header("Authorization", auth);
        }
        let body_str = serde_json::to_string(&payload).map_err(|error| {
            OmegaError::Other(anyhow::anyhow!(
                "failed to serialize MCP HTTP JSON-RPC request: {error}"
            ))
        })?;
        let mut resp = req.send(body_str.as_str()).map_err(|error| {
            OmegaError::Other(anyhow::anyhow!(
                "MCP HTTP {method} to {} failed: {error}",
                self.url
            ))
        })?;
        const MAX_MCP_HTTP_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;
        let raw_text = resp
            .body_mut()
            .with_config()
            .limit(MAX_MCP_HTTP_RESPONSE_BYTES)
            .read_to_string()
            .map_err(|error| {
                OmegaError::Other(anyhow::anyhow!(
                    "failed to read MCP HTTP JSON-RPC response body: {error}"
                ))
            })?;
        let body: Value = serde_json::from_str(&raw_text).map_err(|error| {
            OmegaError::Other(anyhow::anyhow!(
                "failed to decode MCP HTTP JSON-RPC response: {error}"
            ))
        })?;
        if let Some(err) = body.get("error") {
            return Err(OmegaError::Other(anyhow::anyhow!(
                "upstream MCP error: {err}"
            )));
        }
        Ok(body.get("result").cloned().unwrap_or(Value::Null))
    }
}

#[cfg(feature = "ureq")]
impl McpTransport for HttpMcpTransport {
    fn call_tool(&self, _server: &str, tool: &str, arguments: &Value) -> Result<Value> {
        self.send_jsonrpc(
            "tools/call",
            json!({
                "name": tool,
                "arguments": arguments,
            }),
        )
    }

    fn list_tools(&self, server: &str) -> Result<Vec<ToolSpec>> {
        let result = self.send_jsonrpc("tools/list", json!({}))?;
        parse_mcp_tools_list_result(server, &result)
    }
}

#[cfg(any(unix, windows))]
struct StdioMcpSession {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    reader: std::io::BufReader<std::process::ChildStdout>,
    next_id: u64,
}

#[cfg(any(unix, windows))]
impl Drop for StdioMcpSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Subprocess stdio JSON-RPC 2.0 [`McpTransport`] (Unix/Windows only).
///
/// Maintains a persistent, initialized child process across calls and automatically
/// respawns on broken pipe or unexpected EOF.
#[cfg(any(unix, windows))]
#[derive(Clone)]
pub struct StdioMcpTransport {
    command: String,
    args: Vec<String>,
    session: Arc<Mutex<Option<StdioMcpSession>>>,
}

#[cfg(any(unix, windows))]
impl std::fmt::Debug for StdioMcpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StdioMcpTransport")
            .field("command", &self.command)
            .field("args", &self.args)
            .finish()
    }
}

#[cfg(any(unix, windows))]
impl StdioMcpTransport {
    /// Create a stdio MCP transport that spawns `command` with `args`.
    pub fn new(command: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            command: command.into(),
            args,
            session: Arc::new(Mutex::new(None)),
        }
    }
}

#[cfg(any(unix, windows))]
impl StdioMcpTransport {
    const MAX_STDIO_MCP_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

    fn write_jsonrpc(stdin: &mut std::process::ChildStdin, payload: &Value) -> Result<()> {
        let line = serde_json::to_string(payload).map_err(|error| {
            OmegaError::Other(anyhow::anyhow!("serialize stdio MCP request: {error}"))
        })?;
        writeln!(stdin, "{line}").map_err(|error| {
            OmegaError::Other(anyhow::anyhow!("write stdio MCP request: {error}"))
        })?;
        stdin.flush().map_err(|error| {
            OmegaError::Other(anyhow::anyhow!("flush stdio MCP request: {error}"))
        })?;
        Ok(())
    }

    fn read_bounded_line(
        reader: &mut std::io::BufReader<std::process::ChildStdout>,
        buf: &mut Vec<u8>,
        max_bytes: usize,
    ) -> Result<usize> {
        use std::io::BufRead;
        buf.clear();
        let mut total = 0usize;
        loop {
            let available = reader.fill_buf().map_err(|error| {
                OmegaError::Other(anyhow::anyhow!("read stdio MCP response: {error}"))
            })?;
            if available.is_empty() {
                return Ok(total);
            }
            if let Some(pos) = available.iter().position(|&b| b == b'\n') {
                let take = pos + 1;
                if total.saturating_add(take) > max_bytes {
                    return Err(OmegaError::Other(anyhow::anyhow!(
                        "stdio MCP response exceeded {max_bytes} byte safety limit"
                    )));
                }
                buf.extend_from_slice(&available[..take]);
                reader.consume(take);
                return Ok(total + take);
            }
            let len = available.len();
            if total.saturating_add(len) > max_bytes {
                return Err(OmegaError::Other(anyhow::anyhow!(
                    "stdio MCP response exceeded {max_bytes} byte safety limit"
                )));
            }
            buf.extend_from_slice(available);
            reader.consume(len);
            total += len;
        }
    }

    fn read_response_for_id(
        reader: &mut std::io::BufReader<std::process::ChildStdout>,
        expected_id: u64,
    ) -> Result<Value> {
        let expected_str = expected_id.to_string();
        let mut line_buf = Vec::new();
        let mut roundtrip_bytes = 0usize;
        loop {
            let n = Self::read_bounded_line(
                reader,
                &mut line_buf,
                Self::MAX_STDIO_MCP_RESPONSE_BYTES.saturating_sub(roundtrip_bytes),
            )?;
            roundtrip_bytes = roundtrip_bytes.saturating_add(n);
            if n == 0 {
                return Err(OmegaError::Other(anyhow::anyhow!(
                    "stdio MCP server closed stdout before responding to request id {expected_id}"
                )));
            }
            let line_str = std::str::from_utf8(&line_buf).map_err(|error| {
                OmegaError::Other(anyhow::anyhow!(
                    "stdio MCP response is not valid UTF-8: {error}"
                ))
            })?;
            let trimmed = line_str.trim();
            if trimmed.is_empty() {
                continue;
            }
            let msg: Value = serde_json::from_str(trimmed).map_err(|error| {
                OmegaError::Other(anyhow::anyhow!(
                    "parse stdio MCP JSON-RPC response failed: {error}"
                ))
            })?;
            let id_matches = msg.get("id").is_some_and(|id| {
                id.as_u64() == Some(expected_id) || id.as_str() == Some(expected_str.as_str())
            });
            if id_matches {
                return Ok(msg);
            }
            if msg.get("id").is_none() || msg.get("id") == Some(&Value::Null) {
                if msg.get("method").is_some() && msg.get("error").is_none() {
                    // Ignore JSON-RPC server notifications (e.g. progress/logging).
                    continue;
                }
                if let Some(err) = msg.get("error") {
                    return Err(OmegaError::Other(anyhow::anyhow!(
                        "upstream stdio MCP error: {err}"
                    )));
                }
            }
        }
    }

    fn spawn_and_initialize(&self) -> Result<StdioMcpSession> {
        use std::io::BufReader;
        use std::process::{Command, Stdio};

        let mut child = Command::new(&self.command)
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| {
                OmegaError::Other(anyhow::anyhow!(
                    "failed to spawn stdio MCP server '{}': {error}",
                    self.command
                ))
            })?;

        let stdin = child.stdin.take().ok_or_else(|| {
            let _ = child.kill();
            let _ = child.wait();
            OmegaError::Other(anyhow::anyhow!("stdio MCP server missing stdin pipe"))
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            let _ = child.kill();
            let _ = child.wait();
            OmegaError::Other(anyhow::anyhow!("stdio MCP server missing stdout pipe"))
        })?;

        let mut session = StdioMcpSession {
            child,
            stdin,
            reader: BufReader::new(stdout),
            next_id: 1,
        };

        // 1. Perform MCP initialize handshake (required by standard Python/Node MCP SDK servers).
        let init_request = json!({
            "jsonrpc": "2.0",
            "id": 0,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {
                    "name": "omega-cognitive-kernel",
                    "version": env!("CARGO_PKG_VERSION"),
                },
            },
        });
        Self::write_jsonrpc(&mut session.stdin, &init_request)?;
        let init_response = Self::read_response_for_id(&mut session.reader, 0)?;
        if let Some(err) = init_response.get("error") {
            let is_method_not_found = err.get("code").and_then(|c| c.as_i64()) == Some(-32601);
            if !is_method_not_found {
                return Err(OmegaError::Other(anyhow::anyhow!(
                    "upstream stdio MCP initialize error: {err}"
                )));
            }
        } else {
            // 2. Acknowledge initialization before issuing tools/list or tools/call.
            let initialized_notification = json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized",
            });
            Self::write_jsonrpc(&mut session.stdin, &initialized_notification)?;
        }

        Ok(session)
    }

    fn send_on_session(
        session: &mut StdioMcpSession,
        method: &str,
        params: &Value,
    ) -> Result<Value> {
        let req_id = session.next_id;
        session.next_id = session.next_id.saturating_add(1);
        let request = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": method,
            "params": params,
        });
        Self::write_jsonrpc(&mut session.stdin, &request)?;
        let body = Self::read_response_for_id(&mut session.reader, req_id)?;
        if let Some(err) = body.get("error") {
            return Err(OmegaError::Other(anyhow::anyhow!(
                "upstream stdio MCP error: {err}"
            )));
        }
        Ok(body.get("result").cloned().unwrap_or(Value::Null))
    }

    fn send_jsonrpc(&self, method: &str, params: Value) -> Result<Value> {
        let mut guard = self
            .session
            .lock()
            .map_err(|_| OmegaError::Other(anyhow::anyhow!("stdio MCP session mutex poisoned")))?;

        let had_existing_session = guard.is_some();
        if guard.is_none() {
            *guard = Some(self.spawn_and_initialize()?);
        }

        let res = {
            let session = guard.as_mut().expect("session just initialized");
            Self::send_on_session(session, method, &params)
        };

        match res {
            Ok(val) => Ok(val),
            Err(err) => {
                // Drop dead/errored session (kills & reaps child).
                *guard = None;
                let msg = err.to_string();
                let is_retryable_transport_drop = had_existing_session
                    && (msg.contains("write stdio MCP request")
                        || msg.contains("flush stdio MCP request")
                        || msg.contains("closed stdout before responding"));
                if is_retryable_transport_drop {
                    let mut fresh = self.spawn_and_initialize()?;
                    let retry_res = Self::send_on_session(&mut fresh, method, &params);
                    match retry_res {
                        Ok(val) => {
                            *guard = Some(fresh);
                            Ok(val)
                        }
                        Err(retry_err) => Err(retry_err),
                    }
                } else {
                    Err(err)
                }
            }
        }
    }
}

#[cfg(any(unix, windows))]
impl McpTransport for StdioMcpTransport {
    fn call_tool(&self, _server: &str, tool: &str, arguments: &Value) -> Result<Value> {
        self.send_jsonrpc(
            "tools/call",
            json!({
                "name": tool,
                "arguments": arguments,
            }),
        )
    }

    fn list_tools(&self, server: &str) -> Result<Vec<ToolSpec>> {
        let result = self.send_jsonrpc("tools/list", json!({}))?;
        parse_mcp_tools_list_result(server, &result)
    }
}
