//! Unit tests for multi-protocol HTTP LLM requests, retries, SSE streaming, and DoS caps.

use super::*;
use crate::reasoning::{ReasoningRole, ReasoningRouter, SchemaFieldType, StructuredSchema};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

fn spawn_mock_http_server_typed(
    responses: Vec<(u16, &'static str, String)>,
    base_suffix: &str,
) -> (String, Arc<Mutex<Vec<String>>>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let recorded_clone = Arc::clone(&recorded);

    let handle = thread::spawn(move || {
        for (status, content_type, body) in responses {
            let (mut stream, _) = listener.accept().expect("accept client");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("set timeout");
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            let mut expected_total: Option<usize> = None;
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
                if expected_total.is_none() {
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let header_str = String::from_utf8_lossy(&raw[..pos]);
                        let content_len = header_str
                            .lines()
                            .find_map(|line| {
                                let (k, v) = line.split_once(':')?;
                                if k.eq_ignore_ascii_case("content-length") {
                                    v.trim().parse::<usize>().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0);
                        expected_total = Some(pos + 4 + content_len);
                    }
                }
                if let Some(total) = expected_total {
                    if raw.len() >= total {
                        break;
                    }
                }
            }
            recorded_clone
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&raw).into_owned());
            let reason = match status {
                200 => "OK",
                503 => "Service Unavailable",
                _ => "Error",
            };
            let http_resp = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(http_resp.as_bytes());
            let _ = stream.flush();
        }
    });

    (format!("http://{addr}{base_suffix}"), recorded, handle)
}

fn spawn_mock_http_server(
    responses: Vec<(u16, String)>,
    base_suffix: &str,
) -> (String, Arc<Mutex<Vec<String>>>, thread::JoinHandle<()>) {
    let typed = responses
        .into_iter()
        .map(|(st, body)| (st, "application/json", body))
        .collect();
    spawn_mock_http_server_typed(typed, base_suffix)
}

#[test]
fn rejects_plaintext_non_loopback_by_default_and_redacts_api_key_in_debug() {
    let cfg = OpenAiCompatibleConfig::new("http://api.example.com/v1", "gpt-4o-mini")
        .with_api_key(Some("sk-super-secret-value".into()));
    let debug_str = format!("{cfg:?}");
    assert!(!debug_str.contains("sk-super-secret-value"));
    assert!(debug_str.contains("[REDACTED]"));

    let err = OpenAiCompatibleBackend::new(cfg.clone())
        .expect_err("non-loopback http:// must fail closed");
    assert!(err.to_string().contains("loopback"));

    let allowed = OpenAiCompatibleBackend::new(cfg.with_allow_insecure_http(true))
        .expect("explicit opt-in should allow http");
    assert_eq!(
        allowed.endpoint_url(),
        "http://api.example.com/v1/chat/completions"
    );
}

#[test]
fn real_loopback_http_roundtrip_retries_503_and_repairs_schema_with_token_accounting() {
    let responses = vec![
        (503, r#"{"error":"overloaded"}"#.to_string()),
        (
            200,
            json!({
                "choices": [{"message": {"role": "assistant", "content": "not valid json"}}],
                "usage": {"prompt_tokens": 200, "completion_tokens": 50, "total_tokens": 250}
            })
            .to_string(),
        ),
        (
            200,
            json!({
                "choices": [{"message": {"role": "assistant", "content": r#"```json
{"approved": true, "reason": "patch verified"}
```"#}}],
                "usage": {"prompt_tokens": 300, "completion_tokens": 100, "total_tokens": 400}
            })
            .to_string(),
        ),
    ];

    let (base_url, recorded, server) = spawn_mock_http_server(responses, "/v1");
    let cfg = OpenAiCompatibleConfig::new(base_url, "qwen2.5-coder:7b")
        .with_api_key(Some("test-token-123".into()))
        .with_retries(1, 0)
        .with_pricing_micros_per_1k(1_000, 2_000);
    let backend = Arc::new(OpenAiCompatibleBackend::new(cfg).expect("backend"));

    let mut router = ReasoningRouter::new().with_max_schema_repairs(2);
    router.register_backend(ReasoningRole::Verifier, backend);

    let schema = StructuredSchema::object("verification_verdict")
        .require("approved", SchemaFieldType::Bool)
        .require("reason", SchemaFieldType::NonEmptyString);
    let req = ReasoningRequest {
        role: ReasoningRole::Verifier,
        system_prompt: "verify".into(),
        user_prompt: "check patch".into(),
        repair_feedback: None,
    };

    let (parsed, cost_micros) = router
        .complete_structured(&req, &schema)
        .expect("retry + schema repair should succeed over HTTP");
    assert_eq!(parsed["approved"], true);
    assert_eq!(parsed["reason"], "patch verified");
    assert_eq!(cost_micros, 800);

    let ledger = router.ledger();
    assert_eq!(ledger.total_tokens, 650);
    assert_eq!(ledger.schema_repair_retries, 1);

    server.join().expect("server thread");
    let requests = recorded.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(requests[0]
        .to_ascii_lowercase()
        .contains("authorization: bearer test-token-123"));
    assert!(requests[2].contains("Previous output violated JSON schema"));
}

#[test]
fn anthropic_messages_loopback_roundtrip_sends_headers_and_tracks_usage() {
    let resp = json!({
        "id": "msg_123",
        "type": "message",
        "role": "assistant",
        "content": [
            {"type": "text", "text": r#"{"approved": true, "#},
            {"type": "text", "text": r#""reason": "claude verified"}"#}
        ],
        "usage": {"input_tokens": 400, "output_tokens": 100}
    })
    .to_string();

    let (base_url, recorded, server) = spawn_mock_http_server(vec![(200, resp)], "");
    let cfg = HttpLlmConfig::new(base_url, "claude-sonnet-4-5")
        .with_protocol(LlmApiProtocol::AnthropicMessages)
        .with_api_key(Some("sk-ant-secret".into()))
        .with_pricing_micros_per_1k(3_000, 15_000);
    let backend = HttpLlmBackend::new(cfg).expect("anthropic backend");
    assert!(backend.endpoint_url().ends_with("/v1/messages"));

    let out = backend
        .complete(&ReasoningRequest {
            role: ReasoningRole::Verifier,
            system_prompt: "be strict".into(),
            user_prompt: "verify fix".into(),
            repair_feedback: None,
        })
        .expect("anthropic roundtrip");
    assert_eq!(out.tokens_used, 500);
    assert_eq!(out.cost_micros, 2_700);
    let parsed: Value = serde_json::from_str(&out.content).expect("valid JSON");
    assert_eq!(parsed["approved"], true);
    assert_eq!(parsed["reason"], "claude verified");

    server.join().expect("server");
    let reqs = recorded.lock().unwrap();
    let lower = reqs[0].to_ascii_lowercase();
    assert!(lower.starts_with("post /v1/messages "));
    assert!(lower.contains("x-api-key: sk-ant-secret"));
    assert!(lower.contains("anthropic-version: 2023-06-01"));
    assert!(reqs[0].contains("\"system\":\"be strict\""));
    assert!(reqs[0].contains("\"max_tokens\":4096"));
}

#[test]
fn google_gemini_loopback_roundtrip_sends_header_key_and_rejects_model_traversal() {
    let evil = HttpLlmConfig::gemini("../v1/evil?key=leak");
    assert!(HttpLlmBackend::new(evil).is_err());

    let resp = json!({
        "candidates": [{
            "content": {
                "role": "model",
                "parts": [{"text": r#"{"approved": true, "reason": "gemini verified"}"#}]
            }
        }],
        "usageMetadata": {
            "promptTokenCount": 500,
            "candidatesTokenCount": 125,
            "totalTokenCount": 625
        }
    })
    .to_string();

    let (base_url, recorded, server) = spawn_mock_http_server(vec![(200, resp)], "");
    let cfg = HttpLlmConfig::new(base_url, "models/gemini-2.5-pro")
        .with_protocol(LlmApiProtocol::GoogleGemini)
        .with_api_key(Some("AIza-test-secret".into()))
        .with_pricing_micros_per_1k(2_000, 8_000);
    let backend = HttpLlmBackend::new(cfg).expect("gemini backend");
    assert!(backend
        .endpoint_url()
        .ends_with("/v1beta/models/gemini-2.5-pro:generateContent"));
    assert!(!backend.endpoint_url().contains("AIza-test-secret"));

    let out = backend
        .complete(&ReasoningRequest {
            role: ReasoningRole::Planner,
            system_prompt: "plan concisely".into(),
            user_prompt: "fix bug".into(),
            repair_feedback: Some("ensure valid json".into()),
        })
        .expect("gemini roundtrip");
    assert_eq!(out.tokens_used, 625);
    assert_eq!(out.cost_micros, 2_000);
    let parsed: Value = serde_json::from_str(&out.content).expect("valid JSON");
    assert_eq!(parsed["reason"], "gemini verified");

    server.join().expect("server");
    let reqs = recorded.lock().unwrap();
    let lower = reqs[0].to_ascii_lowercase();
    assert!(lower.starts_with("post /v1beta/models/gemini-2.5-pro:generatecontent "));
    assert!(lower.contains("x-goog-api-key: aiza-test-secret"));
    assert!(reqs[0].contains("\"systemInstruction\""));
    assert!(reqs[0].contains("ensure valid json"));
}

#[test]
fn sse_streaming_works_across_openai_anthropic_gemini_and_falls_back_to_json() {
    // 1) OpenAI SSE stream + JSON fallback on second request.
    let openai_sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"World\"}}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":20,\"total_tokens\":120}}\n\n",
        "data: [DONE]\n\n"
    )
    .to_string();
    let openai_json_fallback = json!({
        "choices": [{"message": {"role": "assistant", "content": "Fallback OK"}}],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
    })
    .to_string();

    let (base_url, recorded, server) = spawn_mock_http_server_typed(
        vec![
            (200, "text/event-stream; charset=utf-8", openai_sse),
            (200, "application/json", openai_json_fallback),
        ],
        "/v1",
    );
    let chunks = Arc::new(Mutex::new(Vec::<String>::new()));
    let chunks_cb = Arc::clone(&chunks);
    let cfg = HttpLlmConfig::new(base_url, "gpt-4o-mini")
        .with_pricing_micros_per_1k(1_000, 2_000)
        .with_stream_callback(Arc::new(move |delta| {
            chunks_cb.lock().unwrap().push(delta.to_string());
        }));
    let backend = HttpLlmBackend::new(cfg).expect("openai streaming backend");
    let req = ReasoningRequest {
        role: ReasoningRole::Planner,
        system_prompt: "sys".into(),
        user_prompt: "hi".into(),
        repair_feedback: None,
    };

    let out1 = backend.complete(&req).expect("openai sse");
    assert_eq!(out1.content, "Hello World");
    assert_eq!(out1.tokens_used, 120);
    assert_eq!(out1.cost_micros, 140);
    assert_eq!(chunks.lock().unwrap().as_slice(), &["Hello ", "World"]);

    let out2 = backend.complete(&req).expect("openai json fallback");
    assert_eq!(out2.content, "Fallback OK");
    assert_eq!(out2.tokens_used, 15);
    assert_eq!(
        chunks.lock().unwrap().as_slice(),
        &["Hello ", "World", "Fallback OK"]
    );
    server.join().expect("openai server");
    assert!(recorded.lock().unwrap()[0].contains("\"stream\":true"));

    // 2) Anthropic SSE stream.
    let anthropic_sse = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":80}}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Claude \"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Streams\"}}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":20}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    )
    .to_string();
    let (ant_url, _, ant_server) =
        spawn_mock_http_server_typed(vec![(200, "text/event-stream", anthropic_sse)], "");
    let ant_chunks = Arc::new(Mutex::new(Vec::<String>::new()));
    let ant_cb = Arc::clone(&ant_chunks);
    let ant_backend = HttpLlmBackend::new(
        HttpLlmConfig::new(ant_url, "claude-sonnet-4-5")
            .with_protocol(LlmApiProtocol::AnthropicMessages)
            .with_stream_callback(Arc::new(move |d| {
                ant_cb.lock().unwrap().push(d.to_string())
            })),
    )
    .expect("anthropic stream backend");
    let ant_out = ant_backend.complete(&req).expect("anthropic sse");
    assert_eq!(ant_out.content, "Claude Streams");
    assert_eq!(ant_out.tokens_used, 100);
    assert_eq!(
        ant_chunks.lock().unwrap().as_slice(),
        &["Claude ", "Streams"]
    );
    ant_server.join().expect("ant server");

    // 3) Gemini SSE stream (`:streamGenerateContent?alt=sse`).
    let gemini_sse = concat!(
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Gem\"}]}}]}\n\n",
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ini\"}]}}],\"usageMetadata\":{\"promptTokenCount\":50,\"candidatesTokenCount\":10,\"totalTokenCount\":60}}\n\n"
    )
    .to_string();
    let (gem_url, gem_rec, gem_server) =
        spawn_mock_http_server_typed(vec![(200, "text/event-stream", gemini_sse)], "");
    let gem_chunks = Arc::new(Mutex::new(Vec::<String>::new()));
    let gem_cb = Arc::clone(&gem_chunks);
    let gem_backend = HttpLlmBackend::new(
        HttpLlmConfig::new(gem_url, "gemini-2.5-pro")
            .with_protocol(LlmApiProtocol::GoogleGemini)
            .with_stream_callback(Arc::new(move |d| {
                gem_cb.lock().unwrap().push(d.to_string())
            })),
    )
    .expect("gemini stream backend");
    let gem_out = gem_backend.complete(&req).expect("gemini sse");
    assert_eq!(gem_out.content, "Gemini");
    assert_eq!(gem_out.tokens_used, 60);
    assert_eq!(gem_chunks.lock().unwrap().as_slice(), &["Gem", "ini"]);
    gem_server.join().expect("gem server");
    assert!(gem_rec.lock().unwrap()[0]
        .to_ascii_lowercase()
        .contains(":streamgeneratecontent?alt=sse"));
}

#[test]
fn sse_streaming_rejects_oversized_line_dos_fail_closed() {
    let huge_line = format!("data: {}\n", "A".repeat(MAX_SSE_LINE_BYTES + 128));
    let (base_url, _, server) =
        spawn_mock_http_server_typed(vec![(200, "text/event-stream", huge_line)], "/v1");
    let backend = HttpLlmBackend::new(
        HttpLlmConfig::new(base_url, "gpt-4o-mini").with_stream_callback(Arc::new(|_| {})),
    )
    .expect("backend");
    let err = backend
        .complete(&ReasoningRequest {
            role: ReasoningRole::Planner,
            system_prompt: "sys".into(),
            user_prompt: "hi".into(),
            repair_feedback: None,
        })
        .expect_err("oversized SSE line must fail closed");
    assert!(err.to_string().contains("exceeded maximum size cap"));
    server.join().expect("server");
}
