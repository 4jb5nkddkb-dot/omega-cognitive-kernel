//! Multi-tier model-agnostic [`ReasoningRouter`] (`Fast` / `Planner` / `Verifier`)
//! with automatic backend failover, structured JSON schema validation + bounded
//! repair retries, and cost/token accounting (`v6.0`).

use omega_core::{OmegaError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};

/// Optional callback invoked incrementally as LLM response text deltas arrive (`v6.9`).
pub type TokenStreamCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Logical reasoning tier routed by [`ReasoningRouter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningRole {
    /// Lightweight local/fast tier for routine routing, classification, and simple steps.
    Fast,
    /// Frontier/strong reasoning tier for goal decomposition, patching, and local replanning.
    Planner,
    /// Independent cross-check verifier tier; never blindly rubber-stamps the planner.
    Verifier,
}

impl ReasoningRole {
    /// Canonical `snake_case` identifier.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Planner => "planner",
            Self::Verifier => "verifier",
        }
    }
}

impl fmt::Display for ReasoningRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Wire protocol spoken by an HTTP LLM reasoning endpoint (`v6.3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmApiProtocol {
    /// OpenAI Chat Completions (`/v1/chat/completions` — OpenAI, Ollama, vLLM, DeepSeek, OpenRouter).
    #[default]
    OpenAiCompatible,
    /// Anthropic Messages API (`/v1/messages` using `x-api-key` and `anthropic-version`).
    AnthropicMessages,
    /// Google Gemini GenerateContent API (`/v1beta/models/{model}:generateContent` using `x-goog-api-key`).
    GoogleGemini,
}

impl LlmApiProtocol {
    /// Canonical `snake_case` identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "openai_compatible",
            Self::AnthropicMessages => "anthropic_messages",
            Self::GoogleGemini => "google_gemini",
        }
    }

    /// Official HTTPS base URL for this provider protocol.
    pub const fn default_base_url(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "https://api.openai.com/v1",
            Self::AnthropicMessages => "https://api.anthropic.com",
            Self::GoogleGemini => "https://generativelanguage.googleapis.com",
        }
    }

    /// Standard API key environment variable name for this provider protocol.
    pub const fn default_api_key_env(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "OPENAI_API_KEY",
            Self::AnthropicMessages => "ANTHROPIC_API_KEY",
            Self::GoogleGemini => "GEMINI_API_KEY",
        }
    }

    /// Parses a provider protocol alias (`openai`, `ollama`, `anthropic`, `claude`, `gemini`, `google`).
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "openai" | "openai_compatible" | "openai-compatible" | "ollama" => {
                Ok(Self::OpenAiCompatible)
            }
            "anthropic" | "anthropic_messages" | "anthropic-messages" | "claude" => {
                Ok(Self::AnthropicMessages)
            }
            "gemini" | "google" | "google_gemini" | "google-gemini" => Ok(Self::GoogleGemini),
            other => Err(OmegaError::Config(format!(
                "unsupported LLM provider protocol '{other}' (expected auto|openai|anthropic|gemini)"
            ))),
        }
    }

    /// Infers the wire protocol from a configured base URL when `--llm-provider auto` is used.
    pub fn infer_from_base_url(base_url: &str) -> Self {
        let lower = base_url.trim().to_ascii_lowercase();
        if lower.contains("anthropic.com") || lower.ends_with("/messages") {
            Self::AnthropicMessages
        } else if lower.contains("generativelanguage.googleapis.com")
            || lower.contains(":generatecontent")
        {
            Self::GoogleGemini
        } else {
            Self::OpenAiCompatible
        }
    }
}

impl fmt::Display for LlmApiProtocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Request sent to a [`ReasoningBackend`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningRequest {
    /// Reasoning role requested by the caller.
    pub role: ReasoningRole,
    /// System instructions framing task constraints and output contract.
    pub system_prompt: String,
    /// User / execution context prompt.
    pub user_prompt: String,
    /// Optional structured error feedback from a previous invalid JSON attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair_feedback: Option<String>,
}

/// Normalized response returned by a [`ReasoningBackend`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningResponse {
    /// Raw text payload returned by the model backend.
    pub content: String,
    /// Total tokens consumed by this call.
    pub tokens_used: u64,
    /// Estimated cost of this call in micro-USD (1 USD = 1_000_000).
    pub cost_micros: u64,
}

/// Model-agnostic inference backend plugged into [`ReasoningRouter`].
pub trait ReasoningBackend: Send + Sync {
    /// Stable backend name for audit logs and circuit-breaker tracking.
    fn backend_name(&self) -> &str;

    /// Executes one reasoning completion turn.
    fn complete(&self, request: &ReasoningRequest) -> Result<ReasoningResponse>;
}

/// Expected JSON value type for a required field in [`StructuredSchema`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SchemaFieldType {
    /// JSON string (`Value::String`).
    String,
    /// Non-empty trimmed JSON string.
    NonEmptyString,
    /// JSON boolean (`Value::Bool`).
    Bool,
    /// JSON number (`Value::Number`).
    Number,
    /// JSON array (`Value::Array`).
    Array,
    /// JSON object (`Value::Object`).
    Object,
}

/// Lightweight deterministic JSON Schema validator for planner & verifier outputs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuredSchema {
    /// Human-readable schema label for error diagnostics.
    pub name: String,
    /// Required top-level object fields and their expected JSON types.
    pub required_fields: BTreeMap<String, SchemaFieldType>,
}

impl StructuredSchema {
    /// Creates an empty schema expecting a JSON object.
    pub fn object(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            required_fields: BTreeMap::new(),
        }
    }

    /// Declares a required top-level field and expected type.
    pub fn require(mut self, field: impl Into<String>, field_type: SchemaFieldType) -> Self {
        self.required_fields.insert(field.into(), field_type);
        self
    }

    /// Parses and validates raw text (stripping optional fenced ```json blocks).
    pub fn parse_and_validate(&self, raw: &str) -> std::result::Result<Value, String> {
        let candidate = strip_json_fence(raw);
        let value: Value = serde_json::from_str(candidate)
            .map_err(|err| format!("schema '{}' invalid JSON: {err}", self.name))?;
        let Some(obj) = value.as_object() else {
            return Err(format!("schema '{}' expects a JSON object", self.name));
        };
        for (field, expected) in &self.required_fields {
            let Some(actual) = obj.get(field) else {
                return Err(format!(
                    "schema '{}' missing required field '{field}'",
                    self.name
                ));
            };
            let ok = match expected {
                SchemaFieldType::String => actual.is_string(),
                SchemaFieldType::NonEmptyString => {
                    actual.as_str().is_some_and(|s| !s.trim().is_empty())
                }
                SchemaFieldType::Bool => actual.is_boolean(),
                SchemaFieldType::Number => actual.is_number(),
                SchemaFieldType::Array => actual.is_array(),
                SchemaFieldType::Object => actual.is_object(),
            };
            if !ok {
                return Err(format!(
                    "schema '{}' field '{field}' failed type check ({expected:?})",
                    self.name
                ));
            }
        }
        Ok(value)
    }
}

fn strip_json_fence(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("```json") {
        if let Some(inner) = rest.strip_suffix("```") {
            return inner.trim();
        }
    }
    if let Some(rest) = trimmed.strip_prefix("```") {
        if let Some(inner) = rest.strip_suffix("```") {
            return inner.trim();
        }
    }
    trimmed
}

/// Cumulative usage and reliability metrics tracked by [`ReasoningRouter`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningLedger {
    /// Total successful calls per reasoning role.
    pub calls_by_role: BTreeMap<String, u64>,
    /// Total tokens consumed across all backends.
    pub total_tokens: u64,
    /// Total estimated cost in micro-USD.
    pub total_cost_micros: u64,
    /// Number of backend failovers triggered by upstream errors.
    pub failover_count: u64,
    /// Number of structured JSON repair retries performed.
    pub schema_repair_retries: u64,
}

/// Independent verification verdict produced by the `Verifier` tier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationVerdict {
    /// `true` iff the independent verifier approved the plan or patch.
    pub approved: bool,
    /// Concise verification rationale or blocking finding.
    pub reason: String,
    /// Cost consumed by the verification call in micro-USD.
    pub cost_micros: u64,
}

#[derive(Debug, Clone, Copy)]
struct CircuitState {
    consecutive_failures: u32,
    opened_at: Option<std::time::Instant>,
}

#[derive(Debug, Default)]
struct RouterState {
    circuits: BTreeMap<(ReasoningRole, String), CircuitState>,
    ledger: ReasoningLedger,
}

/// Default cooldown window before a tripped backend circuit breaker allows a half-open probe.
pub const DEFAULT_CIRCUIT_BREAKER_COOLDOWN: std::time::Duration =
    std::time::Duration::from_secs(30);

/// Routes `Fast` / `Planner` / `Verifier` reasoning requests across ordered
/// failover backend chains with half-open cooldown circuit-breaking and strict JSON schema repair.
pub struct ReasoningRouter {
    routes: BTreeMap<ReasoningRole, Vec<Arc<dyn ReasoningBackend>>>,
    max_schema_repairs: u32,
    circuit_breaker_threshold: u32,
    circuit_breaker_cooldown: std::time::Duration,
    max_total_tokens: Option<u64>,
    max_total_cost_micros: Option<u64>,
    state: Mutex<RouterState>,
}

impl Default for ReasoningRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl ReasoningRouter {
    /// Creates an empty [`ReasoningRouter`] with bounded defaults (`max_schema_repairs = 2`,
    /// `circuit_breaker_threshold = 3`, `circuit_breaker_cooldown = 30s`).
    pub fn new() -> Self {
        Self {
            routes: BTreeMap::new(),
            max_schema_repairs: 2,
            circuit_breaker_threshold: 3,
            circuit_breaker_cooldown: DEFAULT_CIRCUIT_BREAKER_COOLDOWN,
            max_total_tokens: None,
            max_total_cost_micros: None,
            state: Mutex::new(RouterState::default()),
        }
    }

    /// Overrides the maximum number of JSON schema repair retries per structured call.
    pub fn with_max_schema_repairs(mut self, retries: u32) -> Self {
        self.max_schema_repairs = retries;
        self
    }

    /// Overrides the consecutive-failure threshold that temporarily trips a backend's circuit breaker.
    pub fn with_circuit_breaker_threshold(mut self, threshold: u32) -> Self {
        self.circuit_breaker_threshold = threshold.max(1);
        self
    }

    /// Overrides the cooldown window after which a tripped backend circuit allows a half-open probe.
    pub fn with_circuit_breaker_cooldown(mut self, cooldown: std::time::Duration) -> Self {
        self.circuit_breaker_cooldown = cooldown;
        self
    }

    /// Enforces a fail-closed cumulative token ceiling across all completions on this router.
    pub fn with_max_total_tokens(mut self, max_tokens: u64) -> Self {
        self.max_total_tokens = Some(max_tokens.max(1));
        self
    }

    /// Enforces a fail-closed cumulative micro-USD cost ceiling across all completions on this router.
    pub fn with_max_total_cost_micros(mut self, max_cost_micros: u64) -> Self {
        self.max_total_cost_micros = Some(max_cost_micros.max(1));
        self
    }

    /// Resets all tripped circuit breakers immediately so primary backends can be retried.
    pub fn reset_circuit_breakers(&self) {
        let mut guard = match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.circuits.clear();
    }

    /// Appends a backend to the ordered failover chain for `role`.
    pub fn register_backend(
        &mut self,
        role: ReasoningRole,
        backend: Arc<dyn ReasoningBackend>,
    ) -> &mut Self {
        self.routes.entry(role).or_default().push(backend);
        self
    }

    /// Returns a snapshot of the cumulative [`ReasoningLedger`].
    pub fn ledger(&self) -> ReasoningLedger {
        match self.state.lock() {
            Ok(guard) => guard.ledger.clone(),
            Err(poisoned) => poisoned.into_inner().ledger.clone(),
        }
    }

    /// Checks whether the router has already reached a configured token or cost ceiling.
    pub fn check_budget(&self) -> Result<()> {
        let ledger = self.ledger();
        if let Some(cap) = self.max_total_tokens {
            if ledger.total_tokens >= cap {
                return Err(OmegaError::ExecutionBlocked(format!(
                    "LLM token budget exhausted ({} / {} tokens) — fail-closed halt",
                    ledger.total_tokens, cap
                )));
            }
        }
        if let Some(cap) = self.max_total_cost_micros {
            if ledger.total_cost_micros >= cap {
                return Err(OmegaError::ExecutionBlocked(format!(
                    "LLM cost budget exhausted (${:.4} / ${:.4}) — fail-closed halt",
                    ledger.total_cost_micros as f64 / 1_000_000.0,
                    cap as f64 / 1_000_000.0
                )));
            }
        }
        Ok(())
    }

    /// Dispatches a raw completion across `request.role`'s failover chain.
    pub fn complete(&self, request: &ReasoningRequest) -> Result<ReasoningResponse> {
        self.check_budget()?;
        let backends = self.routes.get(&request.role).ok_or_else(|| {
            OmegaError::Config(format!(
                "no reasoning backend registered for role '{}'",
                request.role
            ))
        })?;
        if backends.is_empty() {
            return Err(OmegaError::Config(format!(
                "empty reasoning backend chain for role '{}'",
                request.role
            )));
        }

        let mut last_err: Option<OmegaError> = None;
        let mut attempted = 0usize;

        for (idx, backend) in backends.iter().enumerate() {
            let key = (request.role, backend.backend_name().to_string());
            let skipped = {
                let guard = match self.state.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                if idx + 1 < backends.len() {
                    guard.circuits.get(&key).is_some_and(|c| {
                        c.consecutive_failures >= self.circuit_breaker_threshold
                            && c.opened_at.is_some_and(|opened| {
                                opened.elapsed() < self.circuit_breaker_cooldown
                            })
                    })
                } else {
                    false
                }
            };
            if skipped {
                continue;
            }

            attempted += 1;
            match backend.complete(request) {
                Ok(resp) => {
                    let mut guard = match self.state.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    guard.circuits.insert(
                        key,
                        CircuitState {
                            consecutive_failures: 0,
                            opened_at: None,
                        },
                    );
                    *guard
                        .ledger
                        .calls_by_role
                        .entry(request.role.as_str().to_string())
                        .or_insert(0) += 1;
                    guard.ledger.total_tokens =
                        guard.ledger.total_tokens.saturating_add(resp.tokens_used);
                    guard.ledger.total_cost_micros = guard
                        .ledger
                        .total_cost_micros
                        .saturating_add(resp.cost_micros);
                    return Ok(resp);
                }
                Err(err) => {
                    let mut guard = match self.state.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    let entry = guard.circuits.entry(key).or_insert(CircuitState {
                        consecutive_failures: 0,
                        opened_at: None,
                    });
                    entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
                    if entry.consecutive_failures >= self.circuit_breaker_threshold {
                        entry.opened_at = Some(std::time::Instant::now());
                    }
                    if idx + 1 < backends.len() {
                        guard.ledger.failover_count = guard.ledger.failover_count.saturating_add(1);
                    }
                    last_err = Some(err);
                }
            }
        }

        Err(last_err.unwrap_or_else(|| {
            OmegaError::ExecutionBlocked(format!(
                "all {attempted} backends failed for role '{}'",
                request.role
            ))
        }))
    }

    /// Executes a completion and validates it against `schema`, retrying up to
    /// `max_schema_repairs` times with explicit validation error feedback before
    /// failing closed.
    pub fn complete_structured(
        &self,
        base_request: &ReasoningRequest,
        schema: &StructuredSchema,
    ) -> Result<(Value, u64)> {
        let mut req = base_request.clone();
        let mut total_cost = 0u64;
        let mut last_schema_err = String::new();

        for attempt in 0..=self.max_schema_repairs {
            if attempt > 0 {
                let mut guard = match self.state.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                guard.ledger.schema_repair_retries =
                    guard.ledger.schema_repair_retries.saturating_add(1);
                req.repair_feedback = Some(format!(
                    "Previous output violated JSON schema ({last_schema_err}). Return ONLY a valid JSON object matching schema '{}'.",
                    schema.name
                ));
            }

            let resp = self.complete(&req)?;
            total_cost = total_cost.saturating_add(resp.cost_micros);
            match schema.parse_and_validate(&resp.content) {
                Ok(parsed) => return Ok((parsed, total_cost)),
                Err(err) => last_schema_err = err,
            }
        }

        Err(OmegaError::SandboxRejection(format!(
            "structured output failed schema '{}' after {} retries: {}",
            schema.name, self.max_schema_repairs, last_schema_err
        )))
    }

    /// Runs an independent cross-check using [`ReasoningRole::Verifier`].
    ///
    /// Expects structured JSON `{ "approved": bool, "reason": string }`; fails
    /// closed if no verifier backend is registered or if the output violates schema.
    pub fn verify_independent(
        &self,
        subject_summary: &str,
        safety_criteria: &str,
    ) -> Result<VerificationVerdict> {
        let schema = StructuredSchema::object("verification_verdict")
            .require("approved", SchemaFieldType::Bool)
            .require("reason", SchemaFieldType::NonEmptyString);

        let request = ReasoningRequest {
            role: ReasoningRole::Verifier,
            system_prompt: "You are an independent safety & correctness verifier. Return JSON {\"approved\": bool, \"reason\": string}.".into(),
            user_prompt: format!(
                "Criteria: {safety_criteria}\nCandidate:\n{subject_summary}"
            ),
            repair_feedback: None,
        };

        let (value, cost_micros) = self.complete_structured(&request, &schema)?;
        let approved = value
            .get("approved")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let reason = value
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("verifier did not supply reason")
            .to_string();
        Ok(VerificationVerdict {
            approved,
            reason,
            cost_micros,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FailingBackend(&'static str);
    impl ReasoningBackend for FailingBackend {
        fn backend_name(&self) -> &str {
            self.0
        }
        fn complete(&self, _request: &ReasoningRequest) -> Result<ReasoningResponse> {
            Err(OmegaError::ExecutionBlocked("upstream 503".into()))
        }
    }

    struct SequenceBackend {
        name: &'static str,
        outputs: Vec<String>,
        idx: AtomicUsize,
    }
    impl SequenceBackend {
        fn new(name: &'static str, outputs: Vec<&str>) -> Self {
            Self {
                name,
                outputs: outputs.into_iter().map(String::from).collect(),
                idx: AtomicUsize::new(0),
            }
        }
    }
    impl ReasoningBackend for SequenceBackend {
        fn backend_name(&self) -> &str {
            self.name
        }
        fn complete(&self, _request: &ReasoningRequest) -> Result<ReasoningResponse> {
            let i = self.idx.fetch_add(1, Ordering::Relaxed);
            let content = self
                .outputs
                .get(i)
                .cloned()
                .unwrap_or_else(|| "{}".to_string());
            Ok(ReasoningResponse {
                content,
                tokens_used: 120,
                cost_micros: 250,
            })
        }
    }

    #[test]
    fn fails_over_to_secondary_and_repairs_malformed_schema_json() {
        let mut router = ReasoningRouter::new();
        router.register_backend(ReasoningRole::Planner, Arc::new(FailingBackend("primary")));
        router.register_backend(
            ReasoningRole::Planner,
            Arc::new(SequenceBackend::new(
                "secondary",
                vec![
                    "not valid json at all",
                    r#"```json
{"patch_id": "p-1", "reason": "fix off-by-one"}
```"#,
                ],
            )),
        );

        let schema = StructuredSchema::object("replan_patch")
            .require("patch_id", SchemaFieldType::NonEmptyString)
            .require("reason", SchemaFieldType::NonEmptyString);

        let req = ReasoningRequest {
            role: ReasoningRole::Planner,
            system_prompt: "plan".into(),
            user_prompt: "fix bug".into(),
            repair_feedback: None,
        };

        let (parsed, cost) = router
            .complete_structured(&req, &schema)
            .expect("failover + schema repair should succeed");
        assert_eq!(parsed["patch_id"], "p-1");
        assert_eq!(cost, 500);

        let ledger = router.ledger();
        assert_eq!(ledger.failover_count, 2);
        assert_eq!(ledger.schema_repair_retries, 1);
        assert_eq!(ledger.total_cost_micros, 500);
    }

    #[test]
    fn structured_output_fails_closed_when_retries_exhausted() {
        let mut router = ReasoningRouter::new().with_max_schema_repairs(1);
        router.register_backend(
            ReasoningRole::Verifier,
            Arc::new(SequenceBackend::new(
                "bad-verifier",
                vec!["{\"approved\": \"yes\"}", "{\"approved\": \"still-wrong\"}"],
            )),
        );

        let err = router
            .verify_independent("patch", "no regressions")
            .expect_err("must fail closed on invalid schema");
        assert!(err.to_string().contains("verification_verdict"));
    }
}
