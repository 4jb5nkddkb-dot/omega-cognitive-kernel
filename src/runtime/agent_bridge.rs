//! Bridge connecting `omega-cognitive-kernel`'s [`ModelProvider`] (e.g.
//! [`super::OpenAiCompatibleProvider`] for Ollama / OpenAI / DeepSeek / Claude)
//! into `v6.0` [`omega_agent::ReasoningRouter`].

use crate::error::{OmegaError, Result};
use crate::runtime::provider::{ChatMessage, ModelProvider, ModelRequest};
use omega_agent::{ReasoningBackend, ReasoningRequest, ReasoningResponse};
use std::sync::Arc;

/// Wraps any [`ModelProvider`] as a [`ReasoningBackend`] for [`omega_agent::ReasoningRouter`].
pub struct ModelProviderReasoningAdapter<P> {
    provider: Arc<P>,
    model_override: Option<String>,
    micros_per_1k_tokens: u64,
}

impl<P: ModelProvider> ModelProviderReasoningAdapter<P> {
    /// Creates an adapter wrapping `provider` with a configurable cost estimate
    /// (`micros_per_1k_tokens`, where `1_000_000` micros = \$1.00 USD; use `0` for local Ollama).
    pub fn new(
        provider: Arc<P>,
        model_override: Option<String>,
        micros_per_1k_tokens: u64,
    ) -> Self {
        Self {
            provider,
            model_override,
            micros_per_1k_tokens,
        }
    }
}

impl<P: ModelProvider> ReasoningBackend for ModelProviderReasoningAdapter<P> {
    fn backend_name(&self) -> &str {
        self.provider.provider_name()
    }

    fn complete(&self, request: &ReasoningRequest) -> Result<ReasoningResponse> {
        let mut messages = vec![
            ChatMessage::system(request.system_prompt.clone()),
            ChatMessage::user(request.user_prompt.clone()),
        ];
        if let Some(feedback) = &request.repair_feedback {
            messages.push(ChatMessage::user(feedback.clone()));
        }

        let model_req = ModelRequest {
            model: self.model_override.clone(),
            messages,
            tools: Vec::new(),
            temperature: Some(0.0),
        };
        let resp = self.provider.complete(&model_req)?;
        let content = resp.content.ok_or_else(|| {
            OmegaError::ExecutionBlocked(format!(
                "provider '{}' returned empty text content for role '{}'",
                self.provider.provider_name(),
                request.role
            ))
        })?;
        let cost_micros = resp.tokens_used.saturating_mul(self.micros_per_1k_tokens) / 1_000;
        Ok(ReasoningResponse {
            content,
            tokens_used: resp.tokens_used,
            cost_micros,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::provider::ModelResponse;
    use omega_agent::{ReasoningRole, ReasoningRouter, SchemaFieldType, StructuredSchema};

    struct StubProvider;
    impl ModelProvider for StubProvider {
        fn provider_name(&self) -> &str {
            "stub-ollama"
        }
        fn complete(&self, request: &ModelRequest) -> Result<ModelResponse> {
            assert_eq!(request.messages.len(), 2);
            Ok(ModelResponse {
                content: Some(r#"{"approved": true, "reason": "verified by stub"}"#.into()),
                tool_calls: Vec::new(),
                tokens_used: 500,
            })
        }
    }

    #[test]
    fn model_provider_adapter_plugs_into_v6_reasoning_router() {
        let adapter = ModelProviderReasoningAdapter::new(
            Arc::new(StubProvider),
            Some("qwen2.5-coder:7b".into()),
            2_000,
        );
        let mut router = ReasoningRouter::new();
        router.register_backend(ReasoningRole::Verifier, Arc::new(adapter));

        let verdict = router
            .verify_independent("patch diff", "tests pass")
            .expect("verifier call via ModelProvider bridge");
        assert!(verdict.approved);
        assert_eq!(verdict.cost_micros, 1_000);

        let schema = StructuredSchema::object("v")
            .require("approved", SchemaFieldType::Bool)
            .require("reason", SchemaFieldType::NonEmptyString);
        let req = ReasoningRequest {
            role: ReasoningRole::Verifier,
            system_prompt: "sys".into(),
            user_prompt: "usr".into(),
            repair_feedback: None,
        };
        let (val, _) = router
            .complete_structured(&req, &schema)
            .expect("structured completion");
        assert_eq!(val["approved"], true);
    }
}
