use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;
#[cfg(feature = "ureq")]
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};

/// Maximum JSON-RPC response size accepted from an upstream MCP server (16 MiB).
const MAX_MCP_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
#[cfg(feature = "ureq")]
use std::time::Duration;

/// Splits a shell-style command string into argv tokens (supports single/double quotes).
pub(crate) fn split_command_line(input: &str) -> Result<Vec<String>> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut token_started = false;

    for ch in input.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            token_started = true;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current.push(ch);
            }
            continue;
        }
        if in_double {
            match ch {
                '"' => in_double = false,
                '\\' => escaped = true,
                _ => current.push(ch),
            }
            continue;
        }
        match ch {
            '\'' => {
                in_single = true;
                token_started = true;
            }
            '"' => {
                in_double = true;
                token_started = true;
            }
            '\\' => {
                escaped = true;
                token_started = true;
            }
            c if c.is_whitespace() => {
                if token_started {
                    args.push(std::mem::take(&mut current));
                    token_started = false;
                }
            }
            _ => {
                current.push(ch);
                token_started = true;
            }
        }
    }
    if in_single || in_double {
        bail!("unterminated quote in --upstream command");
    }
    if token_started {
        args.push(current);
    }
    if args.is_empty() {
        bail!("--upstream command must not be empty");
    }
    Ok(args)
}

pub(super) enum UpstreamTransport {
    Stdio {
        child: Child,
        stdin: ChildStdin,
        stdout: BufReader<ChildStdout>,
    },
    #[cfg(feature = "ureq")]
    Http {
        endpoint: String,
        agent: ureq::Agent,
        auth_header: Option<String>,
        extra_headers: BTreeMap<String, String>,
        session_id: Option<String>,
    },
}

impl UpstreamTransport {
    pub(super) fn spawn_stdio(command_line: &str) -> Result<Self> {
        let argv = split_command_line(command_line)?;
        let mut child = Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .with_context(|| format!("failed to spawn upstream MCP server '{}'", argv[0]))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("failed to open upstream stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("failed to open upstream stdout"))?;
        Ok(Self::Stdio {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        })
    }

    #[cfg(feature = "ureq")]
    pub(super) fn new_http(
        endpoint: String,
        auth_header: Option<String>,
        extra_headers: BTreeMap<String, String>,
    ) -> Result<Self> {
        let trimmed = endpoint.trim().to_string();
        let parsed = url::Url::parse(&trimmed)
            .map_err(|_| anyhow!("--upstream-url must be a valid http:// or https:// URL"))?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            bail!("--upstream-url must start with http:// or https://");
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            bail!("--upstream-url must not embed credentials in URL userinfo; use --upstream-auth");
        }
        let is_https = parsed.scheme() == "https";
        omega_cognitive_kernel::ensure_ureq_tls_provider();
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .https_only(is_https)
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .new_agent();
        Ok(Self::Http {
            endpoint: trimmed,
            agent,
            auth_header,
            extra_headers,
            session_id: None,
        })
    }

    pub(super) fn forward(
        &mut self,
        request: &Value,
        is_notification: bool,
    ) -> Result<Option<Value>> {
        match self {
            Self::Stdio { stdin, stdout, .. } => {
                let line = serde_json::to_string(request)?;
                writeln!(stdin, "{line}")?;
                stdin.flush()?;
                if is_notification {
                    return Ok(None);
                }
                let mut raw_buf = Vec::new();
                loop {
                    raw_buf.clear();
                    let n = stdout
                        .by_ref()
                        .take((MAX_MCP_MESSAGE_BYTES as u64).saturating_add(1))
                        .read_until(b'\n', &mut raw_buf)?;
                    if n == 0 {
                        bail!("upstream stdio MCP server closed stdout unexpectedly");
                    }
                    if raw_buf.len() > MAX_MCP_MESSAGE_BYTES {
                        bail!(
                            "upstream stdio MCP response exceeded {MAX_MCP_MESSAGE_BYTES}-byte safety cap"
                        );
                    }
                    let resp_line = String::from_utf8(std::mem::take(&mut raw_buf))
                        .context("upstream stdio MCP server emitted non-UTF-8 output")?;
                    let trimmed = resp_line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let parsed: Value = serde_json::from_str(trimmed).with_context(|| {
                        format!("invalid JSON-RPC response from upstream: {trimmed}")
                    })?;
                    return Ok(Some(parsed));
                }
            }
            #[cfg(feature = "ureq")]
            Self::Http {
                endpoint,
                agent,
                auth_header,
                extra_headers,
                session_id,
            } => {
                let body = serde_json::to_string(request)?;
                let mut req = agent
                    .post(endpoint.as_str())
                    .header("Content-Type", "application/json")
                    .header("Accept", "application/json, text/event-stream");
                if let Some(auth) = auth_header {
                    req = req.header("Authorization", auth.as_str());
                }
                if let Some(sid) = session_id {
                    req = req.header("Mcp-Session-Id", sid.as_str());
                }
                for (k, v) in extra_headers.iter() {
                    req = req.header(k, v);
                }
                let mut resp = req
                    .send(body)
                    .map_err(|e| anyhow!("upstream HTTP MCP request failed: {e}"))?;
                let status = resp.status().as_u16();
                if let Some(sid_val) = resp.headers().get("mcp-session-id") {
                    if let Ok(sid_str) = sid_val.to_str() {
                        *session_id = Some(sid_str.to_string());
                    }
                }
                let content_type = resp
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let resp_text = resp
                    .body_mut()
                    .with_config()
                    .limit(MAX_MCP_MESSAGE_BYTES as u64)
                    .read_to_string()
                    .map_err(|e| anyhow!("failed to read upstream HTTP response body: {e}"))?;

                if status == 202 || (is_notification && resp_text.trim().is_empty()) {
                    return Ok(None);
                }
                if !(200..300).contains(&status) {
                    bail!("upstream HTTP MCP server returned HTTP {status}: {resp_text}");
                }
                if content_type.contains("text/event-stream") {
                    return parse_sse_jsonrpc_response(&resp_text);
                }
                if resp_text.trim().is_empty() {
                    return Ok(None);
                }
                let parsed: Value = serde_json::from_str(resp_text.trim()).with_context(|| {
                    format!("invalid JSON-RPC response from HTTP upstream: {resp_text}")
                })?;
                Ok(Some(parsed))
            }
        }
    }
}

impl Drop for UpstreamTransport {
    fn drop(&mut self) {
        match self {
            Self::Stdio { child, .. } => {
                let _ = child.kill();
                let _ = child.wait();
            }
            #[cfg(feature = "ureq")]
            Self::Http { .. } => {}
        }
    }
}

#[cfg(feature = "ureq")]
pub(super) fn parse_sse_jsonrpc_response(sse_body: &str) -> Result<Option<Value>> {
    let mut last_json: Option<Value> = None;
    for line in sse_body.lines() {
        let trimmed = line.trim();
        if let Some(data) = trimmed.strip_prefix("data:") {
            let payload = data.trim();
            if payload.is_empty() || payload == "[DONE]" {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(payload) {
                last_json = Some(val);
            }
        }
    }
    Ok(last_json)
}

#[cfg(all(test, feature = "ureq"))]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    #[test]
    fn http_transport_rejects_bad_urls_and_embedded_credentials() {
        assert!(
            UpstreamTransport::new_http("ftp://example.com/mcp".into(), None, BTreeMap::new())
                .is_err()
        );
        assert!(UpstreamTransport::new_http(
            "https://user:pass@example.com/mcp".into(),
            None,
            BTreeMap::new()
        )
        .is_err());
        assert!(UpstreamTransport::new_http("https://".into(), None, BTreeMap::new()).is_err());
        assert!(UpstreamTransport::new_http(
            "https://example.com/mcp".into(),
            None,
            BTreeMap::new()
        )
        .is_ok());
    }

    #[test]
    fn http_transport_does_not_follow_redirects() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        let mut transport = UpstreamTransport::new_http(
            format!("http://{addr}/mcp"),
            Some("Bearer secret-token".into()),
            BTreeMap::new(),
        )
        .expect("transport");
        let err = transport
            .forward(
                &serde_json::json!({"jsonrpc":"2.0","id":1,"method":"ping"}),
                false,
            )
            .expect_err("redirect must not be followed");
        assert!(err.to_string().contains("HTTP 302"), "got: {err}");
        let _ = handle.join();
    }
}
