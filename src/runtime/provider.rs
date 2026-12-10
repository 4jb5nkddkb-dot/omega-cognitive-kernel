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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    /// Speaker role.
    pub role: ChatRole,
    /// Textual message content.
    pub content: String,
    /// Optional tool call identifier when `role == ChatRole::Tool`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    /// Construct a system message.
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::System,
            content: content.into(),
            tool_call_id: None,
        }
    }

    /// Construct a user message.
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::User,
            content: content.into(),
            tool_call_id: None,
        }
    }

    /// Construct an assistant message.
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Assistant,
            content: content.into(),
            tool_call_id: None,
        }
    }

    /// Construct a tool-result message referencing `tool_call_id`.
    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Tool,
            content: content.into(),
            tool_call_id: Some(tool_call_id.into()),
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

/// HTTP client implementing [`ModelProvider`] against any OpenAI `/v1/chat/completions` endpoint.
#[cfg(feature = "ureq")]
#[derive(Debug, Clone)]
pub struct OpenAiCompatibleProvider {
    config: OpenAiCompatibleConfig,
}

#[cfg(feature = "ureq")]
impl OpenAiCompatibleProvider {
    /// Validate configuration and construct an [`OpenAiCompatibleProvider`].
    pub fn new(config: OpenAiCompatibleConfig) -> Result<Self> {
        config.validate()?;
        Ok(Self { config })
    }

    /// Borrow the active configuration.
    pub fn config(&self) -> &OpenAiCompatibleConfig {
        &self.config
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
        let model = request
            .model
            .as_deref()
            .unwrap_or(self.config.model.as_str());

        let messages: Vec<Value> = request
            .messages
            .iter()
            .map(|msg| {
                let mut obj = serde_json::json!({
                    "role": msg.role,
                    "content": msg.content,
                });
                if let Some(call_id) = &msg.tool_call_id {
                    obj["tool_call_id"] = Value::String(call_id.clone());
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

        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(
                self.config.timeout_secs,
            )))
            .build()
            .new_agent();

        let mut req = agent
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json");
        if let Some(api_key) = &self.config.api_key {
            req = req.header("Authorization", &format!("Bearer {api_key}"));
        }

        let body_str = serde_json::to_string(&payload).map_err(|error| {
            OmegaError::Other(anyhow::anyhow!(
                "failed to serialize OpenAI-compatible request JSON: {error}"
            ))
        })?;
        let mut response = req.send(body_str.as_str()).map_err(|error| {
            OmegaError::Other(anyhow::anyhow!(
                "OpenAI-compatible request to {url} failed: {error}"
            ))
        })?;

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
}
