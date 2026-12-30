//! Bounded, fail-closed Server-Sent Events (SSE) decoder for OpenAI-compatible,
//! Anthropic Messages, and Google Gemini streaming responses (`v6.9`).
//!
//! Security invariants:
//! - Hard per-line byte cap ([`MAX_SSE_LINE_BYTES`]) enforced via incremental `BufRead::fill_buf`
//!   reads — hostile servers sending unbounded single lines without `\n` fail closed immediately
//! - Hard total payload byte cap (`max_total_bytes`) enforced across the entire stream
//! - Emits non-empty text deltas incrementally to an optional [`TokenStreamCallback`]

use crate::reasoning::{LlmApiProtocol, TokenStreamCallback};
use omega_core::{OmegaError, Result};
use serde_json::Value;
use std::io::{BufRead, BufReader, Read};

/// Maximum single SSE line length accepted before failing closed (`256 KiB`).
pub const MAX_SSE_LINE_BYTES: usize = 256 * 1024;

/// Accumulated content and token usage decoded from an SSE stream.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct SseAccumulated {
    pub content: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

/// Reads an SSE response stream with strict per-line and total byte caps,
/// invoking `on_token` for each decoded text delta as it arrives.
pub(super) fn read_sse_response<R: Read>(
    reader: R,
    protocol: LlmApiProtocol,
    max_total_bytes: u64,
    on_token: Option<&TokenStreamCallback>,
) -> Result<SseAccumulated> {
    let mut buf_reader = BufReader::new(reader);
    let mut line_buf = Vec::with_capacity(1024);
    let mut total_bytes_read: u64 = 0;
    let mut acc = SseAccumulated::default();
    let mut saw_any_data = false;

    loop {
        let Some(raw_line) = read_bounded_line(
            &mut buf_reader,
            MAX_SSE_LINE_BYTES,
            max_total_bytes,
            &mut total_bytes_read,
            &mut line_buf,
        )?
        else {
            break;
        };

        let line = raw_line.trim_end_matches(['\r', '\n']);
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        let Some(data_raw) = line.strip_prefix("data:") else {
            // Ignore `event:`, `id:`, `retry:` directives.
            continue;
        };
        let data = data_raw.trim();
        if data.is_empty() {
            continue;
        }
        if data == "[DONE]" {
            break;
        }
        saw_any_data = true;

        let chunk: Value = serde_json::from_str(data).map_err(|err| {
            OmegaError::ExecutionBlocked(format!(
                "failed to decode {protocol} SSE JSON chunk: {err}"
            ))
        })?;

        match protocol {
            LlmApiProtocol::OpenAiCompatible => {
                if let Some(delta) = extract_openai_stream_delta(&chunk) {
                    if !delta.is_empty() {
                        if let Some(cb) = on_token {
                            cb(&delta);
                        }
                        acc.content.push_str(&delta);
                    }
                }
                if let Some(prompt) = chunk
                    .pointer("/usage/prompt_tokens")
                    .and_then(Value::as_u64)
                {
                    acc.prompt_tokens = prompt;
                }
                if let Some(comp) = chunk
                    .pointer("/usage/completion_tokens")
                    .and_then(Value::as_u64)
                {
                    acc.completion_tokens = comp;
                }
                if let Some(total) = chunk.pointer("/usage/total_tokens").and_then(Value::as_u64) {
                    acc.total_tokens = total;
                }
            }
            LlmApiProtocol::AnthropicMessages => {
                let kind = chunk.get("type").and_then(Value::as_str).unwrap_or("");
                match kind {
                    "message_start" => {
                        if let Some(inp) = chunk
                            .pointer("/message/usage/input_tokens")
                            .and_then(Value::as_u64)
                        {
                            acc.prompt_tokens = inp;
                        }
                    }
                    "content_block_delta" => {
                        let is_text = chunk
                            .pointer("/delta/type")
                            .and_then(Value::as_str)
                            .map(|t| t == "text_delta")
                            .unwrap_or(true);
                        if is_text {
                            if let Some(text) = chunk.pointer("/delta/text").and_then(Value::as_str)
                            {
                                if !text.is_empty() {
                                    if let Some(cb) = on_token {
                                        cb(text);
                                    }
                                    acc.content.push_str(text);
                                }
                            }
                        }
                    }
                    "message_delta" => {
                        if let Some(out) = chunk
                            .pointer("/usage/output_tokens")
                            .and_then(Value::as_u64)
                        {
                            acc.completion_tokens = out;
                        }
                    }
                    "message_stop" => break,
                    _ => {}
                }
            }
            LlmApiProtocol::GoogleGemini => {
                if let Some(parts) = chunk
                    .pointer("/candidates/0/content/parts")
                    .and_then(Value::as_array)
                {
                    for part in parts {
                        if let Some(text) = part.get("text").and_then(Value::as_str) {
                            if !text.is_empty() {
                                if let Some(cb) = on_token {
                                    cb(text);
                                }
                                acc.content.push_str(text);
                            }
                        }
                    }
                }
                if let Some(prompt) = chunk
                    .pointer("/usageMetadata/promptTokenCount")
                    .and_then(Value::as_u64)
                {
                    acc.prompt_tokens = prompt;
                }
                if let Some(comp) = chunk
                    .pointer("/usageMetadata/candidatesTokenCount")
                    .and_then(Value::as_u64)
                {
                    acc.completion_tokens = comp;
                }
                if let Some(total) = chunk
                    .pointer("/usageMetadata/totalTokenCount")
                    .and_then(Value::as_u64)
                {
                    acc.total_tokens = total;
                }
            }
        }
    }

    if !saw_any_data || acc.content.is_empty() {
        return Err(OmegaError::ExecutionBlocked(format!(
            "{protocol} SSE stream ended without text content"
        )));
    }
    if acc.total_tokens == 0 {
        acc.total_tokens = acc.prompt_tokens.saturating_add(acc.completion_tokens);
    }

    Ok(acc)
}

fn extract_openai_stream_delta(chunk: &Value) -> Option<String> {
    let content = chunk.pointer("/choices/0/delta/content")?;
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
        return Some(combined);
    }
    None
}

/// Reads a single `\n`-terminated line with strict per-line and total byte caps,
/// never buffering unbounded memory when a server omits newlines.
fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_line_bytes: usize,
    max_total_bytes: u64,
    total_bytes_read: &mut u64,
    buf: &mut Vec<u8>,
) -> Result<Option<String>> {
    buf.clear();
    loop {
        let available = reader.fill_buf().map_err(|err| {
            OmegaError::ExecutionBlocked(format!("failed to read SSE stream: {err}"))
        })?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }

        let (consume_len, found_nl) = match available.iter().position(|&b| b == b'\n') {
            Some(pos) => (pos + 1, true),
            None => (available.len(), false),
        };

        let next_total = total_bytes_read.saturating_add(consume_len as u64);
        if next_total > max_total_bytes {
            return Err(OmegaError::ExecutionBlocked(format!(
                "SSE response exceeded maximum total size ({max_total_bytes} bytes)"
            )));
        }
        if buf.len().saturating_add(consume_len) > max_line_bytes {
            return Err(OmegaError::ExecutionBlocked(format!(
                "SSE line exceeded maximum size cap ({max_line_bytes} bytes)"
            )));
        }

        buf.extend_from_slice(&available[..consume_len]);
        reader.consume(consume_len);
        *total_bytes_read = next_total;

        if found_nl {
            break;
        }
    }

    let line = String::from_utf8(std::mem::take(buf)).map_err(|err| {
        OmegaError::ExecutionBlocked(format!("SSE stream contained invalid UTF-8: {err}"))
    })?;
    Ok(Some(line))
}
