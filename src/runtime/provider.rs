//! Model-agnostic reasoning provider interface and OpenAI-compatible HTTP adapter.
//!
//! Large language models (local Ollama/vLLM or hosted APIs) are treated as replaceable
//! compute behind [`ModelProvider`], keeping runtime memory, audit logs, and MCP tools
//! completely decoupled from any specific model vendor.

use crate::error::{OmegaError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Role of a message in a model conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    /// System instructions framing runtime behavior and guardrails.
    System,
    /// User or trigger-event input.
    User,
    /// Assistant reasoning or response.
    Assistant,
    /// Output returned from a tool invocation.
    Tool,
}

/// Single message passed to or returned from a [`ModelProvider`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    /// Speaker role.
    pub role: ChatRole,
    /// Textual message content.
    pub content: String,
    /// Optional tool call identifier when `role == ChatRole::Tool`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Tool calls requested by the assistant when `role == ChatRole::Assistant`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCallRequest>,
}

impl ChatMessage {
    /// Construct a system message.
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::System,
            content: content.into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
        }
    }

    /// Construct a user message.
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::User,
            content: content.into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
        }
    }

    /// Construct an assistant message.
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Assistant,
            content: content.into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
        }
    }

    /// Construct an assistant message carrying requested tool calls.
    pub fn assistant_with_tool_calls(
        content: impl Into<String>,
        tool_calls: Vec<ToolCallRequest>,
    ) -> Self {
        Self {
            role: ChatRole::Assistant,
            content: content.into(),
            tool_call_id: None,
            tool_calls,
        }
    }

    /// Construct a tool-result message referencing `tool_call_id`.
    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Tool,
            content: content.into(),
            tool_call_id: Some(tool_call_id.into()),
            tool_calls: Vec::new(),
        }
    }
}

/// Description of an MCP tool exposed to the reasoning engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    /// Logical MCP server name registered in [`super::McpToolAggregator`].
    pub server: String,
    /// Tool name exposed by `server`.
    pub name: String,
    /// Short human-readable description of what the tool does.
    pub description: String,
    /// JSON Schema describing accepted arguments.
    pub input_schema: Value,
}

/// Tool invocation requested by a [`ModelProvider`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRequest {
    /// Unique identifier for correlating the tool result back to the model.
    pub call_id: String,
    /// Target MCP server name.
    pub server: String,
    /// Target tool name on `server`.
    pub tool: String,
    /// JSON arguments object passed to the tool.
    pub arguments: Value,
}

/// Structured prompt request sent to a [`ModelProvider`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelRequest {
    /// Optional model identifier override; providers may fall back to their default model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Ordered conversation history.
    pub messages: Vec<ChatMessage>,
    /// Available MCP tool specifications.
    #[serde(default)]
    pub tools: Vec<ToolSpec>,
    /// Sampling temperature when supported by the backend.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
}

/// Normalized completion response returned by a [`ModelProvider`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelResponse {
    /// Optional assistant text output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Zero or more tool calls requested by the model.
    #[serde(default)]
    pub tool_calls: Vec<ToolCallRequest>,
    /// Total tokens consumed by this call (used for [`super::StepBudget`] accounting).
    pub tokens_used: u64,
}

/// Model-agnostic inference interface implemented by local or hosted LLM adapters.
pub trait ModelProvider: Send + Sync {
    /// Stable provider label for logs and diagnostics (e.g. `"openai-compatible"`, `"ollama"`).
    fn provider_name(&self) -> &str;

    /// Execute one reasoning turn and return text output and/or requested tool calls.
    fn complete(&self, request: &ModelRequest) -> Result<ModelResponse>;
}

/// Configuration for [`OpenAiCompatibleProvider`] (works with OpenAI, Ollama `/v1`, vLLM, etc.).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenAiCompatibleConfig {
    /// Base API URL without trailing slash (e.g. `http://127.0.0.1:11434/v1` or `https://api.openai.com/v1`).
    pub base_url: String,
    /// Default model identifier (e.g. `qwen2.5:14b`, `gpt-4o-mini`).
    pub model: String,
    /// Optional bearer API key (leave `None` for unauthenticated local servers like Ollama).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Request timeout in seconds.
    pub timeout_secs: u64,
}

impl core::fmt::Debug for OpenAiCompatibleConfig {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("OpenAiCompatibleConfig")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("timeout_secs", &self.timeout_secs)
            .finish()
    }
}

impl OpenAiCompatibleConfig {
    /// Validate that `base_url`, `model`, and `timeout_secs` are non-empty / positive.
    pub fn validate(&self) -> Result<()> {
        if self.base_url.trim().is_empty() {
            return Err(OmegaError::Config(
                "OpenAiCompatibleConfig.base_url must not be empty".into(),
            ));
        }
        if self.model.trim().is_empty() {
            return Err(OmegaError::Config(
                "OpenAiCompatibleConfig.model must not be empty".into(),
            ));
        }
        if self.timeout_secs == 0 {
            return Err(OmegaError::Config(
                "OpenAiCompatibleConfig.timeout_secs must be greater than 0".into(),
            ));
        }
        Ok(())
    }
}

/// Split a qualified OpenAI function name (`"<server>__<tool>"`) back into `(server, tool)`.
pub fn split_qualified_tool_name(qualified: &str) -> (String, String) {
    if let Some((server, tool)) = qualified.split_once("__") {
        (server.to_string(), tool.to_string())
    } else {
        ("default".to_string(), qualified.to_string())
    }
}

/// Parse an OpenAI `/v1/chat/completions` JSON response into [`ModelResponse`].
pub fn parse_openai_chat_response(body: &Value) -> Result<ModelResponse> {
    let choice = body
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .ok_or_else(|| {
            OmegaError::Other(anyhow::anyhow!(
                "OpenAI-compatible response missing choices[0]"
            ))
        })?;
    let message = choice.get("message").ok_or_else(|| {
        OmegaError::Other(anyhow::anyhow!(
            "OpenAI-compatible response missing choices[0].message"
        ))
    })?;

    let content = message
        .get("content")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);

    let mut tool_calls = Vec::new();
    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        for call in calls {
            let call_id = call
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("call_0")
                .to_string();
            let function = call.get("function").ok_or_else(|| {
                OmegaError::Other(anyhow::anyhow!("tool_call entry missing function object"))
            })?;
            let qualified_name = function
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    OmegaError::Other(anyhow::anyhow!("tool_call.function missing name"))
                })?;
            let (server, tool) = split_qualified_tool_name(qualified_name);
            let arguments = match function.get("arguments") {
                Some(Value::String(raw)) if !raw.trim().is_empty() => serde_json::from_str(raw)
                    .map_err(|error| {
                        OmegaError::Other(anyhow::anyhow!(
                            "failed to parse tool_call arguments JSON: {error}"
                        ))
                    })?,
                Some(Value::Object(map)) => Value::Object(map.clone()),
                _ => Value::Object(serde_json::Map::new()),
            };
            tool_calls.push(ToolCallRequest {
                call_id,
                server,
                tool,
                arguments,
            });
        }
    }

    let tokens_used = body
        .get("usage")
        .and_then(|u| u.get("total_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);

    Ok(ModelResponse {
        content,
        tool_calls,
        tokens_used,
    })
}

/// Build an OpenAI `/v1/chat/completions` JSON request payload from [`ModelRequest`].
pub fn build_openai_chat_payload(config: &OpenAiCompatibleConfig, request: &ModelRequest) -> Value {
    let model = request.model.as_deref().unwrap_or(config.model.as_str());

    let messages: Vec<Value> = request
        .messages
        .iter()
        .map(|msg| {
            let content_val = if msg.role == ChatRole::Assistant
                && !msg.tool_calls.is_empty()
                && msg.content.is_empty()
            {
                Value::Null
            } else {
                Value::String(msg.content.clone())
            };
            let mut obj = serde_json::json!({
                "role": msg.role,
                "content": content_val,
            });
            if let Some(call_id) = &msg.tool_call_id {
                obj["tool_call_id"] = Value::String(call_id.clone());
            }
            if msg.role == ChatRole::Assistant && !msg.tool_calls.is_empty() {
                let serialized_calls: Vec<Value> = msg
                    .tool_calls
                    .iter()
                    .map(|call| {
                        let args_str = serde_json::to_string(&call.arguments)
                            .unwrap_or_else(|_| "{}".to_string());
                        serde_json::json!({
                            "id": call.call_id,
                            "type": "function",
                            "function": {
                                "name": format!("{}__{}", call.server, call.tool),
                                "arguments": args_str,
                            }
                        })
                    })
                    .collect();
                obj["tool_calls"] = Value::Array(serialized_calls);
            }
            obj
        })
        .collect();

    let mut payload = serde_json::json!({
        "model": model,
        "messages": messages,
    });
    if let Some(temp) = request.temperature {
        payload["temperature"] = serde_json::json!(temp);
    }
    if !request.tools.is_empty() {
        let tools: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| {
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": format!("{}__{}", tool.server, tool.name),
                        "description": tool.description,
                        "parameters": tool.input_schema,
                    }
                })
            })
            .collect();
        payload["tools"] = Value::Array(tools);
    }
    payload
}

/// HTTP client implementing [`ModelProvider`] against any OpenAI `/v1/chat/completions` endpoint.
#[cfg(feature = "ureq")]
#[derive(Debug, Clone)]
pub struct OpenAiCompatibleProvider {
    config: OpenAiCompatibleConfig,
    max_retries: u32,
    base_backoff_ms: u64,
}

#[cfg(feature = "ureq")]
impl OpenAiCompatibleProvider {
    /// Validate configuration and construct an [`OpenAiCompatibleProvider`].
    ///
    /// Defaults to up to 2 bounded exponential-backoff retries (`250ms`, `500ms`)
    /// on HTTP `429`/`5xx` and transient transport errors.
    pub fn new(config: OpenAiCompatibleConfig) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            config,
            max_retries: 2,
            base_backoff_ms: 250,
        })
    }

    /// Override retry count and base backoff (milliseconds) for transient failures.
    pub fn with_retry(mut self, max_retries: u32, base_backoff_ms: u64) -> Self {
        self.max_retries = max_retries;
        self.base_backoff_ms = base_backoff_ms;
        self
    }

    /// Borrow the active configuration.
    pub fn config(&self) -> &OpenAiCompatibleConfig {
        &self.config
    }

    fn is_retryable_ureq_error(error: &ureq::Error) -> bool {
        match error {
            ureq::Error::StatusCode(code) => matches!(*code, 429 | 500 | 502 | 503 | 504),
            ureq::Error::Timeout(_) | ureq::Error::Io(_) | ureq::Error::ConnectionFailed => true,
            _ => false,
        }
    }
}

#[cfg(feature = "ureq")]
impl ModelProvider for OpenAiCompatibleProvider {
    fn provider_name(&self) -> &str {
        "openai-compatible"
    }

    fn complete(&self, request: &ModelRequest) -> Result<ModelResponse> {
        let url = format!(
            "{}/chat/completions",
            self.config.base_url.trim_end_matches('/')
        );
        let parsed = url::Url::parse(url.trim()).map_err(|_| {
            OmegaError::Config(
                "OpenAiCompatibleConfig.base_url must be a valid http:// or https:// URL".into(),
            )
        })?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(OmegaError::Config(
                "OpenAiCompatibleConfig.base_url must use http:// or https:// with a host".into(),
            ));
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(OmegaError::Config(
                "OpenAiCompatibleConfig.base_url must not embed credentials in userinfo".into(),
            ));
        }
        let is_https = parsed.scheme() == "https";
        let payload = build_openai_chat_payload(&self.config, request);
        let body_str = serde_json::to_string(&payload).map_err(|error| {
            OmegaError::Other(anyhow::anyhow!(
                "failed to serialize OpenAI-compatible request JSON: {error}"
            ))
        })?;

        crate::ensure_ureq_tls_provider();
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(
                self.config.timeout_secs,
            )))
            .https_only(is_https)
            .max_redirects(0)
            .build()
            .new_agent();

        let mut attempt: u32 = 0;
        let mut response = loop {
            let mut req = agent
                .post(&url)
                .header("Content-Type", "application/json")
                .header("Accept", "application/json");
            if let Some(api_key) = &self.config.api_key {
                req = req.header("Authorization", &format!("Bearer {api_key}"));
            }
            match req.send(body_str.as_str()) {
                Ok(resp) => break resp,
                Err(error) => {
                    if attempt < self.max_retries && Self::is_retryable_ureq_error(&error) {
                        let backoff_ms = self
                            .base_backoff_ms
                            .saturating_mul(1u64.checked_shl(attempt.min(6)).unwrap_or(64))
                            .min(4_000);
                        if backoff_ms > 0 {
                            std::thread::sleep(std::time::Duration::from_millis(backoff_ms));
                        }
                        attempt += 1;
                        continue;
                    }
                    return Err(OmegaError::Other(anyhow::anyhow!(
                        "OpenAI-compatible request to {url} failed: {error}"
                    )));
                }
            }
        };

        const MAX_LLM_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;
        let raw_text = response
            .body_mut()
            .with_config()
            .limit(MAX_LLM_RESPONSE_BYTES)
            .read_to_string()
            .map_err(|error| {
                OmegaError::Other(anyhow::anyhow!(
                    "failed to read OpenAI-compatible response body: {error}"
                ))
            })?;
        let raw: Value = serde_json::from_str(&raw_text).map_err(|error| {
            OmegaError::Other(anyhow::anyhow!(
                "failed to decode OpenAI-compatible response JSON: {error}"
            ))
        })?;

        parse_openai_chat_response(&raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_openai_tool_call_and_token_usage() {
        let body = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_abc",
                        "type": "function",
                        "function": {
                            "name": "fs__read_file",
                            "arguments": "{\"path\":\"inbox/todo.md\"}"
                        }
                    }]
                }
            }],
            "usage": { "total_tokens": 321 }
        });

        let parsed = parse_openai_chat_response(&body).expect("valid openai response");
        assert_eq!(parsed.tokens_used, 321);
        assert_eq!(parsed.tool_calls.len(), 1);
        assert_eq!(parsed.tool_calls[0].call_id, "call_abc");
        assert_eq!(parsed.tool_calls[0].server, "fs");
        assert_eq!(parsed.tool_calls[0].tool, "read_file");
        assert_eq!(parsed.tool_calls[0].arguments["path"], "inbox/todo.md");
    }

    #[test]
    fn rejects_empty_openai_config_fields() {
        let bad = OpenAiCompatibleConfig {
            base_url: "".into(),
            model: "qwen2.5:14b".into(),
            api_key: None,
            timeout_secs: 30,
        };
        assert!(bad.validate().is_err());
    }

    #[test]
    fn build_openai_chat_payload_serializes_assistant_tool_calls_with_null_content() {
        let cfg = OpenAiCompatibleConfig {
            base_url: "http://127.0.0.1:11434/v1".into(),
            model: "qwen2.5:14b".into(),
            api_key: None,
            timeout_secs: 30,
        };
        let req = ModelRequest {
            model: None,
            messages: vec![
                ChatMessage::user("search notes"),
                ChatMessage::assistant_with_tool_calls(
                    "",
                    vec![ToolCallRequest {
                        call_id: "call_1".into(),
                        server: "notes".into(),
                        tool: "search".into(),
                        arguments: json!({"q": "omega"}),
                    }],
                ),
                ChatMessage::tool_result("call_1", r#"{"hits":1}"#),
            ],
            tools: Vec::new(),
            temperature: None,
        };
        let payload = build_openai_chat_payload(&cfg, &req);
        let assistant = &payload["messages"][1];
        assert_eq!(assistant["role"], "assistant");
        assert!(assistant["content"].is_null());
        assert_eq!(assistant["tool_calls"][0]["id"], "call_1");
        assert_eq!(assistant["tool_calls"][0]["type"], "function");
        assert_eq!(
            assistant["tool_calls"][0]["function"]["name"],
            "notes__search"
        );
        let tool_msg = &payload["messages"][2];
        assert_eq!(tool_msg["role"], "tool");
        assert_eq!(tool_msg["tool_call_id"], "call_1");
    }

    #[cfg(feature = "ureq")]
    #[test]
    fn openai_provider_multi_turn_tool_call_roundtrip_passes_strict_server() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock llm");
        let addr = listener.local_addr().unwrap();

        let handle = std::thread::spawn(move || {
            for turn in 0..2 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let n = stream.read(&mut buf).expect("read request");
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            let end = pos + 4;
                            header_end = Some(end);
                            let headers = String::from_utf8_lossy(&raw[..end]);
                            for line in headers.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(end) = header_end {
                        if raw.len() >= end + content_len {
                            break;
                        }
                    }
                }
                let end = header_end.expect("http headers");
                let body: Value =
                    serde_json::from_slice(&raw[end..end + content_len]).expect("json body");

                let resp_json = if turn == 0 {
                    json!({
                        "choices": [{
                            "message": {
                                "role": "assistant",
                                "content": null,
                                "tool_calls": [{
                                    "id": "call_1",
                                    "type": "function",
                                    "function": {
                                        "name": "notes__search",
                                        "arguments": r#"{"q":"omega"}"#
                                    }
                                }]
                            }
                        }],
                        "usage": { "total_tokens": 20 }
                    })
                } else {
                    let msgs = body["messages"].as_array().unwrap();
                    let tool_idx = msgs.iter().position(|m| m["role"] == "tool").unwrap();
                    let prev = &msgs[tool_idx - 1];
                    let valid = prev["role"] == "assistant"
                        && prev["tool_calls"].as_array().is_some_and(|c| {
                            c.len() == 1
                                && c[0]["id"] == "call_1"
                                && c[0]["function"]["name"] == "notes__search"
                        });
                    if !valid {
                        let err =
                            r#"{"error":"assistant message with tool_calls must precede tool"}"#;
                        let http = format!(
                            "HTTP/1.1 400 Bad Request
Content-Type: application/json
Content-Length: {}
Connection: close

{}",
                            err.len(),
                            err
                        );
                        stream.write_all(http.as_bytes()).unwrap();
                        return;
                    }
                    json!({
                        "choices": [{
                            "message": { "role": "assistant", "content": "all good" }
                        }],
                        "usage": { "total_tokens": 15 }
                    })
                };

                let body_bytes = serde_json::to_string(&resp_json).unwrap();
                let http = format!(
                    "HTTP/1.1 200 OK
Content-Type: application/json
Content-Length: {}
Connection: close

{}",
                    body_bytes.len(),
                    body_bytes
                );
                stream.write_all(http.as_bytes()).unwrap();
            }
        });

        let provider = OpenAiCompatibleProvider::new(OpenAiCompatibleConfig {
            base_url: format!("http://{addr}/v1"),
            model: "test-model".into(),
            api_key: None,
            timeout_secs: 5,
        })
        .unwrap();

        let mut msgs = vec![ChatMessage::user("find omega")];
        let resp1 = provider
            .complete(&ModelRequest {
                model: None,
                messages: msgs.clone(),
                tools: Vec::new(),
                temperature: None,
            })
            .unwrap();
        assert_eq!(resp1.tool_calls.len(), 1);
        msgs.push(ChatMessage::assistant_with_tool_calls(
            resp1.content.unwrap_or_default(),
            resp1.tool_calls.clone(),
        ));
        msgs.push(ChatMessage::tool_result("call_1", r#"{"ok":true}"#));

        let resp2 = provider
            .complete(&ModelRequest {
                model: None,
                messages: msgs,
                tools: Vec::new(),
                temperature: None,
            })
            .expect("turn 2 must pass strict OpenAI tool_calls validation");
        assert_eq!(resp2.content.as_deref(), Some("all good"));
        handle.join().unwrap();
    }

    #[cfg(feature = "ureq")]
    #[test]
    fn openai_provider_retries_429_and_fails_fast_on_401() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let responses = [
                ("429 Too Many Requests", r#"{"error":"rate_limit"}"#),
                (
                    "200 OK",
                    r#"{"choices":[{"message":{"role":"assistant","content":"recovered"}}]}"#,
                ),
                ("401 Unauthorized", r#"{"error":"bad_key"}"#),
            ];
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let http = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(http.as_bytes()).unwrap();
            }
        });

        let provider = OpenAiCompatibleProvider::new(OpenAiCompatibleConfig {
            base_url: format!("http://{addr}/v1"),
            model: "test-model".into(),
            api_key: Some("k".into()),
            timeout_secs: 5,
        })
        .unwrap()
        .with_retry(2, 5);

        let req = ModelRequest {
            model: None,
            messages: vec![ChatMessage::user("hi")],
            tools: Vec::new(),
            temperature: None,
        };
        let ok = provider.complete(&req).expect("429 must retry and succeed");
        assert_eq!(ok.content.as_deref(), Some("recovered"));

        let err = provider
            .complete(&req)
            .expect_err("401 must fail fast without retrying");
        assert!(err.to_string().contains("401"), "unexpected err: {err}");
        handle.join().unwrap();
    }

    #[test]
    fn openai_config_redacts_api_key_in_debug_and_rejects_userinfo_url() {
        let cfg = OpenAiCompatibleConfig {
            base_url: "https://user:pass@api.example.com/v1".into(),
            model: "test-model".into(),
            api_key: Some("sk-super-secret-value".into()),
            timeout_secs: 5,
        };
        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("sk-super-secret-value"));
        assert!(dbg.contains("<redacted>"));

        #[cfg(feature = "ureq")]
        {
            let provider = OpenAiCompatibleProvider::new(cfg).unwrap();
            let req = ModelRequest {
                model: None,
                messages: vec![ChatMessage::user("hi")],
                tools: Vec::new(),
                temperature: None,
            };
            let err = provider.complete(&req).expect_err("userinfo url must fail");
            assert!(err.to_string().contains("userinfo"), "got: {err}");
        }
    }
}
