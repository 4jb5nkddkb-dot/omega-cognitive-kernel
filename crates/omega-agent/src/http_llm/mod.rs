//! Multi-protocol HTTP [`ReasoningBackend`] for `omega-cognitive-agent` (`v6.1`–`v6.9`).
//!
//! Natively supports three wire protocols over workspace-locked `ureq` + `rustls` (zero new deps):
//! - **OpenAI-compatible** (`/v1/chat/completions` — OpenAI, Ollama, vLLM, DeepSeek, OpenRouter)
//! - **Anthropic Messages API** (`/v1/messages` with `x-api-key` and `anthropic-version`)
//! - **Google Gemini GenerateContent API** (`/v1beta/models/{model}:generateContent` with `x-goog-api-key`)
//!
//! Security & reliability invariants shared across all protocols:
//! - Fail-closed transport policy: HTTPS required for non-loopback hosts unless
//!   `allow_insecure_http` is explicitly enabled; zero HTTP redirects (`max_redirects(0)`)
//! - API keys are sent strictly in HTTP headers (never in URL query strings) and redacted in `Debug`
//! - Bounded response reads (`4 MiB` total cap, `256 KiB` single SSE line cap) and retryable
//!   `429`/`5xx`/transport exponential backoff
//! - Optional token-level SSE streaming via [`OpenAiCompatibleConfig::with_stream_callback`]
//!   with transparent fallback when a server returns `application/json`
//! - Accurate token and micro-USD cost accounting via each provider's usage payload

mod sse;
#[cfg(test)]
mod tests;

pub use sse::MAX_SSE_LINE_BYTES;

use crate::reasoning::{
    LlmApiProtocol, ReasoningBackend, ReasoningRequest, ReasoningResponse, TokenStreamCallback,
};
use omega_core::{OmegaError, Result};
use serde_json::{json, Value};
use std::fmt;
use std::sync::OnceLock;
use std::time::Duration;

/// Maximum response payload bytes accepted from an LLM HTTP endpoint (`4 MiB`).
const MAX_LLM_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;
/// Default request timeout in seconds.
pub const DEFAULT_HTTP_LLM_TIMEOUT_SECS: u64 = 60;
/// Default transient HTTP retry budget.
pub const DEFAULT_HTTP_LLM_MAX_RETRIES: u32 = 2;
/// Default `max_tokens` sent to Anthropic Messages API (which requires `max_tokens`).
const DEFAULT_ANTHROPIC_MAX_TOKENS: u32 = 4096;
/// Anthropic API version header value.
const ANTHROPIC_API_VERSION: &str = "2023-06-01";

static RING_TLS_INIT: OnceLock<()> = OnceLock::new();

fn ensure_ring_tls_provider() {
    RING_TLS_INIT.get_or_init(|| {
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
    });
}

/// Configuration for [`OpenAiCompatibleBackend`] / [`HttpLlmBackend`].
#[derive(Clone)]
pub struct OpenAiCompatibleConfig {
    /// Base URL for the LLM API (e.g., `https://api.openai.com/v1`, `http://127.0.0.1:11434/v1`,
    /// `https://api.anthropic.com`, or `https://generativelanguage.googleapis.com`).
    pub base_url: String,
    /// Model identifier sent to the provider.
    pub model: String,
    /// Wire protocol spoken by the target endpoint (defaults to [`LlmApiProtocol::OpenAiCompatible`]).
    pub protocol: LlmApiProtocol,
    /// Optional API key (Bearer for OpenAI, `x-api-key` for Anthropic, `x-goog-api-key` for Gemini).
    pub api_key: Option<String>,
    /// Optional stable backend name for [`crate::ReasoningRouter`] circuit-breaker telemetry.
    pub backend_name: Option<String>,
    /// Global HTTP timeout in seconds.
    pub timeout_secs: u64,
    /// Maximum retries on transient `429`/`5xx`/transport errors.
    pub max_retries: u32,
    /// Base exponential backoff delay in milliseconds (`0` disables sleep, useful in tests).
    pub base_backoff_ms: u64,
    /// Sampling temperature (defaults to `Some(0.0)` for deterministic structured plans).
    pub temperature: Option<f32>,
    /// Optional max completion tokens cap (defaults to `4096` for Anthropic Messages API).
    pub max_tokens: Option<u32>,
    /// Cost in micro-USD per 1,000 prompt tokens (1 USD = 1_000_000 micro-USD).
    pub input_cost_micros_per_1k: u64,
    /// Cost in micro-USD per 1,000 completion tokens.
    pub output_cost_micros_per_1k: u64,
    /// Explicitly allow plaintext `http://` to non-loopback hosts (default `false`, fail-closed).
    pub allow_insecure_http: bool,
    /// Optional token-level streaming callback; when set, enables SSE streaming with automatic JSON fallback.
    pub stream_callback: Option<TokenStreamCallback>,
}

/// Ergonomic alias for multi-protocol HTTP LLM configuration (`v6.3`).
pub type HttpLlmConfig = OpenAiCompatibleConfig;

impl fmt::Debug for OpenAiCompatibleConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatibleConfig")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("protocol", &self.protocol)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("backend_name", &self.backend_name)
            .field("timeout_secs", &self.timeout_secs)
            .field("max_retries", &self.max_retries)
            .field("temperature", &self.temperature)
            .field("max_tokens", &self.max_tokens)
            .field("allow_insecure_http", &self.allow_insecure_http)
            .field("streaming_enabled", &self.stream_callback.is_some())
            .finish()
    }
}

impl OpenAiCompatibleConfig {
    /// Creates an OpenAI-compatible config with safe defaults (`temperature = 0.0`,
    /// `timeout_secs = 60`, `allow_insecure_http = false`).
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            model: model.into(),
            protocol: LlmApiProtocol::OpenAiCompatible,
            api_key: None,
            backend_name: None,
            timeout_secs: DEFAULT_HTTP_LLM_TIMEOUT_SECS,
            max_retries: DEFAULT_HTTP_LLM_MAX_RETRIES,
            base_backoff_ms: 250,
            temperature: Some(0.0),
            max_tokens: None,
            input_cost_micros_per_1k: 0,
            output_cost_micros_per_1k: 0,
            allow_insecure_http: false,
            stream_callback: None,
        }
    }

    /// Creates a config targeting the official Anthropic Messages API (`https://api.anthropic.com`).
    pub fn anthropic(model: impl Into<String>) -> Self {
        Self::new(LlmApiProtocol::AnthropicMessages.default_base_url(), model)
            .with_protocol(LlmApiProtocol::AnthropicMessages)
    }

    /// Creates a config targeting the official Google Gemini API (`https://generativelanguage.googleapis.com`).
    pub fn gemini(model: impl Into<String>) -> Self {
        Self::new(LlmApiProtocol::GoogleGemini.default_base_url(), model)
            .with_protocol(LlmApiProtocol::GoogleGemini)
    }

    /// Selects the wire protocol ([`LlmApiProtocol`]) for this endpoint.
    pub fn with_protocol(mut self, protocol: LlmApiProtocol) -> Self {
        self.protocol = protocol;
        self
    }

    /// Sets the provider API key (trimmed; blank values treated as `None`).
    pub fn with_api_key(mut self, api_key: Option<String>) -> Self {
        self.api_key = api_key.and_then(|raw| {
            let trimmed = raw.trim().to_string();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        });
        self
    }

    /// Overrides the logical backend name used in [`crate::ReasoningRouter`] metrics.
    pub fn with_backend_name(mut self, name: impl Into<String>) -> Self {
        self.backend_name = Some(name.into());
        self
    }

    /// Sets the global HTTP timeout in seconds (clamped to `>= 1`).
    pub fn with_timeout_secs(mut self, secs: u64) -> Self {
        self.timeout_secs = secs.max(1);
        self
    }

    /// Sets the transient retry count and base backoff delay.
    pub fn with_retries(mut self, max_retries: u32, base_backoff_ms: u64) -> Self {
        self.max_retries = max_retries;
        self.base_backoff_ms = base_backoff_ms;
        self
    }

    /// Sets pricing in micro-USD per 1,000 input/output tokens.
    pub fn with_pricing_micros_per_1k(mut self, input: u64, output: u64) -> Self {
        self.input_cost_micros_per_1k = input;
        self.output_cost_micros_per_1k = output;
        self
    }

    /// Sets the max completion tokens cap.
    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = Some(max_tokens.max(1));
        self
    }

    /// Allows plaintext `http://` to non-loopback hosts when explicitly required.
    pub fn with_allow_insecure_http(mut self, allow: bool) -> Self {
        self.allow_insecure_http = allow;
        self
    }

    /// Attaches a token-level streaming callback, enabling bounded SSE streaming with
    /// automatic fallback to standard JSON responses when a server ignores `stream: true`.
    pub fn with_stream_callback(mut self, callback: TokenStreamCallback) -> Self {
        self.stream_callback = Some(callback);
        self
    }
}

/// Real multi-protocol HTTP [`ReasoningBackend`] supporting OpenAI-compatible,
/// Anthropic Messages, and Google Gemini endpoints.
pub struct OpenAiCompatibleBackend {
    config: OpenAiCompatibleConfig,
    endpoint_url: String,
    is_https: bool,
    label: String,
}

/// Ergonomic alias for [`OpenAiCompatibleBackend`] (`v6.3`).
pub type HttpLlmBackend = OpenAiCompatibleBackend;

impl fmt::Debug for OpenAiCompatibleBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatibleBackend")
            .field("endpoint_url", &self.endpoint_url)
            .field("label", &self.label)
            .field("config", &self.config)
            .finish()
    }
}

impl OpenAiCompatibleBackend {
    /// Validates the endpoint URL & model name and constructs an HTTP reasoning backend.
    pub fn new(config: OpenAiCompatibleConfig) -> Result<Self> {
        if config.model.trim().is_empty() {
            return Err(OmegaError::Config(
                "OpenAiCompatibleConfig.model must not be empty".into(),
            ));
        }
        let (endpoint_url, is_https) = normalize_and_validate_endpoint(
            &config.base_url,
            &config.model,
            config.protocol,
            config.allow_insecure_http,
        )?;
        let prefix = match config.protocol {
            LlmApiProtocol::OpenAiCompatible => "openai-compat",
            LlmApiProtocol::AnthropicMessages => "anthropic",
            LlmApiProtocol::GoogleGemini => "gemini",
        };
        let label = config
            .backend_name
            .clone()
            .unwrap_or_else(|| format!("{prefix}:{}", config.model.trim()));
        Ok(Self {
            config,
            endpoint_url,
            is_https,
            label,
        })
    }

    /// Returns the normalized endpoint URL for the configured protocol.
    pub fn endpoint_url(&self) -> &str {
        &self.endpoint_url
    }

    /// Returns the configured wire protocol.
    pub const fn protocol(&self) -> LlmApiProtocol {
        self.config.protocol
    }

    fn effective_endpoint_url(&self, streaming: bool) -> String {
        if streaming && self.config.protocol == LlmApiProtocol::GoogleGemini {
            if let Some(prefix) = self.endpoint_url.strip_suffix(":generateContent") {
                return format!("{prefix}:streamGenerateContent?alt=sse");
            }
        }
        self.endpoint_url.clone()
    }

    fn is_retryable_error(err: &ureq::Error) -> bool {
        match err {
            ureq::Error::StatusCode(code) => matches!(*code, 429 | 500 | 502 | 503 | 504 | 529),
            ureq::Error::Timeout(_) | ureq::Error::Io(_) | ureq::Error::ConnectionFailed => true,
            _ => false,
        }
    }

    fn build_request_payload(&self, request: &ReasoningRequest, streaming: bool) -> Value {
        match self.config.protocol {
            LlmApiProtocol::OpenAiCompatible => self.build_openai_payload(request, streaming),
            LlmApiProtocol::AnthropicMessages => self.build_anthropic_payload(request, streaming),
            LlmApiProtocol::GoogleGemini => self.build_gemini_payload(request),
        }
    }

    fn build_openai_payload(&self, request: &ReasoningRequest, streaming: bool) -> Value {
        let mut messages = vec![
            json!({
                "role": "system",
                "content": request.system_prompt,
            }),
            json!({
                "role": "user",
                "content": request.user_prompt,
            }),
        ];
        if let Some(repair) = &request.repair_feedback {
            messages.push(json!({
                "role": "user",
                "content": repair,
            }));
        }

        let mut payload = json!({
            "model": self.config.model,
            "messages": messages,
            "stream": streaming,
        });
        if streaming {
            payload["stream_options"] = json!({ "include_usage": true });
        }
        if let Some(temp) = self.config.temperature {
            if temp.is_finite() {
                payload["temperature"] = json!(temp);
            }
        }
        if let Some(max_tokens) = self.config.max_tokens {
            payload["max_tokens"] = json!(max_tokens);
        }
        payload
    }

    fn build_anthropic_payload(&self, request: &ReasoningRequest, streaming: bool) -> Value {
        let user_text =
            combine_user_and_repair(&request.user_prompt, request.repair_feedback.as_deref());
        let max_tokens = self
            .config
            .max_tokens
            .unwrap_or(DEFAULT_ANTHROPIC_MAX_TOKENS)
            .max(1);
        let mut payload = json!({
            "model": self.config.model,
            "max_tokens": max_tokens,
            "system": request.system_prompt,
            "messages": [
                {
                    "role": "user",
                    "content": user_text,
                }
            ],
        });
        if streaming {
            payload["stream"] = json!(true);
        }
        if let Some(temp) = self.config.temperature {
            if temp.is_finite() {
                payload["temperature"] = json!(temp);
            }
        }
        payload
    }

    fn build_gemini_payload(&self, request: &ReasoningRequest) -> Value {
        let user_text =
            combine_user_and_repair(&request.user_prompt, request.repair_feedback.as_deref());
        let mut gen_cfg = serde_json::Map::new();
        if let Some(temp) = self.config.temperature {
            if temp.is_finite() {
                gen_cfg.insert("temperature".into(), json!(temp));
            }
        }
        if let Some(max_tokens) = self.config.max_tokens {
            gen_cfg.insert("maxOutputTokens".into(), json!(max_tokens));
        }

        let mut payload = json!({
            "systemInstruction": {
                "parts": [{ "text": request.system_prompt }]
            },
            "contents": [
                {
                    "role": "user",
                    "parts": [{ "text": user_text }]
                }
            ],
        });
        if !gen_cfg.is_empty() {
            payload["generationConfig"] = Value::Object(gen_cfg);
        }
        payload
    }

    fn compute_cost_micros(&self, prompt_tokens: u64, completion_tokens: u64) -> u64 {
        let in_cost = prompt_tokens
            .saturating_mul(self.config.input_cost_micros_per_1k)
            .div_ceil(1_000);
        let out_cost = completion_tokens
            .saturating_mul(self.config.output_cost_micros_per_1k)
            .div_ceil(1_000);
        in_cost.saturating_add(out_cost)
    }

    fn decode_provider_response(&self, raw: &Value) -> Result<ReasoningResponse> {
        let (content, prompt_tokens, completion_tokens, total_tokens) = match self.config.protocol {
            LlmApiProtocol::OpenAiCompatible => {
                let content = extract_openai_text(raw).ok_or_else(|| {
                    OmegaError::ExecutionBlocked(
                        "OpenAI-compatible response missing choices[0].message.content".into(),
                    )
                })?;
                let prompt = raw
                    .pointer("/usage/prompt_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let completion = raw
                    .pointer("/usage/completion_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let total = raw
                    .pointer("/usage/total_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or_else(|| prompt.saturating_add(completion));
                (content, prompt, completion, total)
            }
            LlmApiProtocol::AnthropicMessages => {
                let content = extract_anthropic_text(raw).ok_or_else(|| {
                    OmegaError::ExecutionBlocked(
                        "Anthropic Messages response missing text content blocks".into(),
                    )
                })?;
                let prompt = raw
                    .pointer("/usage/input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let completion = raw
                    .pointer("/usage/output_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                (
                    content,
                    prompt,
                    completion,
                    prompt.saturating_add(completion),
                )
            }
            LlmApiProtocol::GoogleGemini => {
                let content = extract_gemini_text(raw).ok_or_else(|| {
                    OmegaError::ExecutionBlocked(
                        "Google Gemini response missing candidates[0].content.parts text".into(),
                    )
                })?;
                let prompt = raw
                    .pointer("/usageMetadata/promptTokenCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let completion = raw
                    .pointer("/usageMetadata/candidatesTokenCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let total = raw
                    .pointer("/usageMetadata/totalTokenCount")
                    .and_then(Value::as_u64)
                    .unwrap_or_else(|| prompt.saturating_add(completion));
                (content, prompt, completion, total)
            }
        };

        let cost_micros = self.compute_cost_micros(prompt_tokens, completion_tokens);
        Ok(ReasoningResponse {
            content,
            tokens_used: total_tokens,
            cost_micros,
        })
    }
}

impl ReasoningBackend for OpenAiCompatibleBackend {
    fn backend_name(&self) -> &str {
        &self.label
    }

    fn complete(&self, request: &ReasoningRequest) -> Result<ReasoningResponse> {
        ensure_ring_tls_provider();
        let streaming = self.config.stream_callback.is_some();
        let target_url = self.effective_endpoint_url(streaming);
        let payload = self.build_request_payload(request, streaming);
        let body_str = serde_json::to_string(&payload).map_err(|err| {
            OmegaError::Config(format!("failed to serialize LLM request payload: {err}"))
        })?;

        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(self.config.timeout_secs.max(1))))
            .https_only(self.is_https)
            .max_redirects(0)
            .build()
            .new_agent();

        let accept_header = if streaming {
            "text/event-stream, application/json"
        } else {
            "application/json"
        };

        let mut attempt = 0u32;
        let mut response = loop {
            let mut req = agent
                .post(&target_url)
                .header("Content-Type", "application/json")
                .header("Accept", accept_header);
            match self.config.protocol {
                LlmApiProtocol::OpenAiCompatible => {
                    if let Some(key) = &self.config.api_key {
                        req = req.header("Authorization", &format!("Bearer {key}"));
                    }
                }
                LlmApiProtocol::AnthropicMessages => {
                    req = req.header("anthropic-version", ANTHROPIC_API_VERSION);
                    if let Some(key) = &self.config.api_key {
                        req = req.header("x-api-key", key);
                    }
                }
                LlmApiProtocol::GoogleGemini => {
                    if let Some(key) = &self.config.api_key {
                        req = req.header("x-goog-api-key", key);
                    }
                }
            }

            match req.send(body_str.as_str()) {
                Ok(resp) => break resp,
                Err(err) => {
                    if attempt < self.config.max_retries && Self::is_retryable_error(&err) {
                        let backoff_ms = self
                            .config
                            .base_backoff_ms
                            .saturating_mul(1u64.checked_shl(attempt.min(6)).unwrap_or(64))
                            .min(4_000);
                        if backoff_ms > 0 {
                            std::thread::sleep(Duration::from_millis(backoff_ms));
                        }
                        attempt += 1;
                        continue;
                    }
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "{} request to '{}' failed: {err}",
                        self.config.protocol, target_url
                    )));
                }
            }
        };

        let is_sse = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .map(|ct| ct.to_ascii_lowercase().contains("text/event-stream"))
            .unwrap_or(false);

        if streaming && is_sse {
            let acc = sse::read_sse_response(
                response.body_mut().as_reader(),
                self.config.protocol,
                MAX_LLM_RESPONSE_BYTES,
                self.config.stream_callback.as_ref(),
            )?;
            let cost_micros = self.compute_cost_micros(acc.prompt_tokens, acc.completion_tokens);
            return Ok(ReasoningResponse {
                content: acc.content,
                tokens_used: acc.total_tokens,
                cost_micros,
            });
        }

        let raw_text = response
            .body_mut()
            .with_config()
            .limit(MAX_LLM_RESPONSE_BYTES)
            .read_to_string()
            .map_err(|err| {
                OmegaError::ExecutionBlocked(format!(
                    "failed to read {} response body: {err}",
                    self.config.protocol
                ))
            })?;

        let raw: Value = serde_json::from_str(&raw_text).map_err(|err| {
            OmegaError::ExecutionBlocked(format!(
                "failed to decode {} response JSON: {err}",
                self.config.protocol
            ))
        })?;

        let decoded = self.decode_provider_response(&raw)?;
        if let Some(ref cb) = self.config.stream_callback {
            if !decoded.content.is_empty() {
                cb(&decoded.content);
            }
        }
        Ok(decoded)
    }
}

fn combine_user_and_repair(user_prompt: &str, repair: Option<&str>) -> String {
    match repair {
        Some(feedback) if !feedback.trim().is_empty() => {
            format!("{user_prompt}\n\n{feedback}")
        }
        _ => user_prompt.to_string(),
    }
}

fn extract_openai_text(raw: &Value) -> Option<String> {
    let content = raw.pointer("/choices/0/message/content")?;
    if let Some(s) = content.as_str() {
        return Some(s.to_string());
    }
    if let Some(parts) = content.as_array() {
        let mut combined = String::new();
        for part in parts {
            if let Some(text) = part.get("text").and_then(Value::as_str) {
                combined.push_str(text);
            }
        }
        if !combined.is_empty() {
            return Some(combined);
        }
    }
    None
}

fn extract_anthropic_text(raw: &Value) -> Option<String> {
    let blocks = raw.get("content")?.as_array()?;
    let mut combined = String::new();
    for block in blocks {
        let is_text = block
            .get("type")
            .and_then(Value::as_str)
            .map(|t| t == "text")
            .unwrap_or(true);
        if is_text {
            if let Some(text) = block.get("text").and_then(Value::as_str) {
                combined.push_str(text);
            }
        }
    }
    (!combined.is_empty()).then_some(combined)
}

fn extract_gemini_text(raw: &Value) -> Option<String> {
    let parts = raw.pointer("/candidates/0/content/parts")?.as_array()?;
    let mut combined = String::new();
    for part in parts {
        if let Some(text) = part.get("text").and_then(Value::as_str) {
            combined.push_str(text);
        }
    }
    (!combined.is_empty()).then_some(combined)
}

fn sanitize_gemini_model_segment(model: &str) -> Result<&str> {
    let trimmed = model.trim();
    let clean = trimmed.strip_prefix("models/").unwrap_or(trimmed);
    if clean.is_empty()
        || clean.contains("..")
        || clean.contains('/')
        || clean.contains('\\')
        || clean.contains('?')
        || clean.contains('#')
        || clean.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(OmegaError::Config(format!(
            "unsafe Gemini model identifier '{model}' rejected fail-closed"
        )));
    }
    Ok(clean)
}

fn normalize_and_validate_endpoint(
    raw_base_url: &str,
    model: &str,
    protocol: LlmApiProtocol,
    allow_insecure_http: bool,
) -> Result<(String, bool)> {
    let trimmed = raw_base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(OmegaError::Config(
            "OpenAiCompatibleConfig.base_url must not be empty".into(),
        ));
    }

    let (is_https, rest) = if let Some(rest) = trimmed.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        (false, rest)
    } else {
        return Err(OmegaError::Config(format!(
            "unsupported base_url scheme '{trimmed}' (expected https:// or http://)"
        )));
    };

    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(OmegaError::Config(format!(
            "invalid authority in base_url '{trimmed}'"
        )));
    }
    let host = extract_host(authority);
    if !is_https && !allow_insecure_http && !is_loopback_host(host) {
        return Err(OmegaError::Config(format!(
            "plaintext http:// is restricted to loopback hosts unless allow_insecure_http=true (got host '{host}')"
        )));
    }

    let endpoint = match protocol {
        LlmApiProtocol::OpenAiCompatible => {
            if trimmed.ends_with("/chat/completions") {
                trimmed.to_string()
            } else {
                format!("{trimmed}/chat/completions")
            }
        }
        LlmApiProtocol::AnthropicMessages => {
            if trimmed.ends_with("/messages") {
                trimmed.to_string()
            } else if trimmed.ends_with("/v1") {
                format!("{trimmed}/messages")
            } else {
                format!("{trimmed}/v1/messages")
            }
        }
        LlmApiProtocol::GoogleGemini => {
            if trimmed.contains(":generateContent") {
                trimmed.to_string()
            } else {
                let clean_model = sanitize_gemini_model_segment(model)?;
                if trimmed.ends_with("/v1beta") || trimmed.ends_with("/v1") {
                    format!("{trimmed}/models/{clean_model}:generateContent")
                } else {
                    format!("{trimmed}/v1beta/models/{clean_model}:generateContent")
                }
            }
        }
    };
    Ok((endpoint, is_https))
}

fn extract_host(authority: &str) -> &str {
    if let Some(bracketed) = authority.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or(authority)
    } else {
        authority.split(':').next().unwrap_or(authority)
    }
}

fn is_loopback_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    lower == "localhost" || lower == "127.0.0.1" || lower == "::1"
}
