//! Alaya v6 [`ParameterizedSkill`] distillation, SHA-256 tamper verification, and safe template instantiation.

use super::Embedder;
use crate::autonomy::ActionRiskTier;
use crate::planner::{GoalSpec, PlanGraph, PlanNode, PlanNodeStatus};
use crate::world::StatePredicate;
use omega_core::safety::crypto::{hex_encode, sha256};
use omega_core::{OmegaError, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Parameterized step template inside an Alaya v6 [`ParameterizedSkill`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillStepTemplate {
    /// Node ID template (supports `{{param}}` substitution).
    pub node_id: String,
    /// Upstream dependency node IDs.
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// Intent JSON/text template supporting `{{param}}` substitution.
    pub intent_template: String,
    /// Postcondition description template.
    pub expected_postcondition: String,
    /// Risk tier (never allowed to be [`ActionRiskTier::Destructive`]).
    pub risk_tier: ActionRiskTier,
    /// Optional declarative [`StatePredicate`] checked after step completion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_state_predicate: Option<StatePredicate>,
    /// Optional allowed mutated `WorldState` key templates (supports `{{param}}`).
    #[serde(default)]
    pub allowed_mutated_keys: Vec<String>,
}

/// Alaya v6 durable, revocable, TTL-bounded parameterized procedural skill.
///
/// Distilled only from verified non-destructive executions (`ActionRiskTier::Destructive`
/// steps are rejected fail-closed) and guarded by a SHA-256 tamper fingerprint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParameterizedSkill {
    /// Stable skill identifier.
    pub skill_id: String,
    /// Human-readable skill name.
    pub name: String,
    /// Description used for hybrid retrieval.
    pub description: String,
    /// Search tags.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Required parameter names -> human-readable type/usage hint (e.g., `"file" -> "repo_path"`).
    pub required_params: BTreeMap<String, String>,
    /// Ordered non-destructive DAG step templates.
    pub step_templates: Vec<SkillStepTemplate>,
    /// Originating verified goal ID providing witness provenance.
    pub source_goal_id: String,
    /// Unix epoch seconds when distilled.
    pub issued_at_epoch_secs: u64,
    /// Time-to-live in seconds before automatic expiration.
    pub ttl_secs: u64,
    /// Instant revocation switch.
    #[serde(default)]
    pub revoked: bool,
    /// Number of successful replays recorded.
    #[serde(default)]
    pub success_count: u64,
    /// Persisted embedding for semantic skill matching.
    #[serde(default)]
    pub embedding: Vec<f32>,
    /// SHA-256 hex digest over canonical skill content (verified before every replay).
    pub content_sha256: String,
}

impl ParameterizedSkill {
    /// Distills a verified non-destructive [`ParameterizedSkill`] and seals its SHA-256 digest.
    #[allow(clippy::too_many_arguments)]
    pub fn distill(
        skill_id: impl Into<String>,
        name: impl Into<String>,
        description: impl Into<String>,
        tags: Vec<String>,
        required_params: BTreeMap<String, String>,
        step_templates: Vec<SkillStepTemplate>,
        source_goal_id: impl Into<String>,
        issued_at_epoch_secs: u64,
        ttl_secs: u64,
        embedder: &dyn Embedder,
    ) -> Result<Self> {
        let skill_id = skill_id.into();
        let name = name.into();
        let description = description.into();
        let source_goal_id = source_goal_id.into();
        if skill_id.trim().is_empty() || name.trim().is_empty() {
            return Err(OmegaError::Config(
                "ParameterizedSkill skill_id and name must not be empty".into(),
            ));
        }
        if step_templates.is_empty() {
            return Err(OmegaError::Config(
                "ParameterizedSkill must contain at least one step template".into(),
            ));
        }
        if ttl_secs == 0 {
            return Err(OmegaError::Config(
                "ParameterizedSkill ttl_secs must be greater than 0".into(),
            ));
        }

        for step in &step_templates {
            // Contract invariant: Destructive steps can NEVER be distilled into auto-replay skills.
            if step.risk_tier == ActionRiskTier::Destructive {
                return Err(OmegaError::SandboxRejection(format!(
                    "cannot distill Destructive step '{}' into ParameterizedSkill '{skill_id}'",
                    step.node_id
                )));
            }
            // Verify every {{placeholder}} across all substituted step fields is declared in required_params.
            let mut all_fields: Vec<&str> = vec![
                &step.node_id,
                &step.intent_template,
                &step.expected_postcondition,
            ];
            for dep in &step.depends_on {
                all_fields.push(dep);
            }
            for key in &step.allowed_mutated_keys {
                all_fields.push(key);
            }
            for field in all_fields {
                for placeholder in extract_placeholders(field) {
                    if !required_params.contains_key(&placeholder) {
                        return Err(OmegaError::Config(format!(
                            "undeclared template parameter '{{{{{placeholder}}}}}' in skill '{skill_id}'"
                        )));
                    }
                }
            }
        }

        let embed_text = format!("{name} {description} {}", tags.join(" "));
        let embedding = embedder.embed(&embed_text);

        let mut skill = Self {
            skill_id,
            name,
            description,
            tags,
            required_params,
            step_templates,
            source_goal_id,
            issued_at_epoch_secs,
            ttl_secs,
            revoked: false,
            success_count: 1,
            embedding,
            content_sha256: String::new(),
        };
        skill.content_sha256 = skill.compute_content_sha256();
        Ok(skill)
    }

    /// Computes canonical length-prefixed SHA-256 fingerprint over ALL security-relevant
    /// immutable skill fields (including `depends_on`, `expected_state_predicate`,
    /// `allowed_mutated_keys`, `description`, and `tags`).
    pub fn compute_content_sha256(&self) -> String {
        let mut buf = Vec::new();
        append_lp(&mut buf, b"omega-agent:alaya-skill:v6.1");
        append_lp(&mut buf, self.skill_id.as_bytes());
        append_lp(&mut buf, self.name.as_bytes());
        append_lp(&mut buf, self.description.as_bytes());
        buf.extend_from_slice(&(self.tags.len() as u64).to_be_bytes());
        for tag in &self.tags {
            append_lp(&mut buf, tag.as_bytes());
        }
        append_lp(&mut buf, self.source_goal_id.as_bytes());
        buf.extend_from_slice(&self.issued_at_epoch_secs.to_be_bytes());
        buf.extend_from_slice(&self.ttl_secs.to_be_bytes());
        buf.extend_from_slice(&(self.required_params.len() as u64).to_be_bytes());
        for (k, v) in &self.required_params {
            append_lp(&mut buf, k.as_bytes());
            append_lp(&mut buf, v.as_bytes());
        }
        buf.extend_from_slice(&(self.step_templates.len() as u64).to_be_bytes());
        for step in &self.step_templates {
            append_lp(&mut buf, step.node_id.as_bytes());
            buf.extend_from_slice(&(step.depends_on.len() as u64).to_be_bytes());
            for dep in &step.depends_on {
                append_lp(&mut buf, dep.as_bytes());
            }
            append_lp(&mut buf, step.intent_template.as_bytes());
            append_lp(&mut buf, step.expected_postcondition.as_bytes());
            append_lp(&mut buf, step.risk_tier.as_str().as_bytes());
            let pred_json = step
                .expected_state_predicate
                .as_ref()
                .and_then(|p| serde_json::to_string(p).ok())
                .unwrap_or_default();
            append_lp(&mut buf, pred_json.as_bytes());
            buf.extend_from_slice(&(step.allowed_mutated_keys.len() as u64).to_be_bytes());
            for key in &step.allowed_mutated_keys {
                append_lp(&mut buf, key.as_bytes());
            }
        }
        hex_encode(&sha256(&buf))
    }

    /// Returns `true` when the skill has exceeded its TTL.
    pub const fn is_expired(&self, now_epoch_secs: u64) -> bool {
        now_epoch_secs >= self.issued_at_epoch_secs.saturating_add(self.ttl_secs)
    }

    /// Verifies revocation, TTL, and SHA-256 tamper integrity before replay.
    pub fn verify_usable(&self, now_epoch_secs: u64) -> Result<()> {
        if self.revoked {
            return Err(OmegaError::ExecutionBlocked(format!(
                "ParameterizedSkill '{}' has been revoked",
                self.skill_id
            )));
        }
        if self.is_expired(now_epoch_secs) {
            return Err(OmegaError::ExecutionBlocked(format!(
                "ParameterizedSkill '{}' has expired",
                self.skill_id
            )));
        }
        let expected = self.compute_content_sha256();
        if expected != self.content_sha256 {
            return Err(OmegaError::SandboxRejection(format!(
                "ParameterizedSkill '{}' failed SHA-256 tamper check",
                self.skill_id
            )));
        }
        Ok(())
    }

    /// Instantiates a validated acyclic [`PlanGraph`] from this skill using `params`.
    ///
    /// Rejects missing parameters, revoked/expired/tampered skills, or path traversal
    /// (`..`, backslashes, `.git/`, absolute/drive paths, control chars) in `"path"` parameters.
    pub fn instantiate(
        &self,
        params: &BTreeMap<String, String>,
        goal: GoalSpec,
        now_epoch_secs: u64,
    ) -> Result<PlanGraph> {
        self.verify_usable(now_epoch_secs)?;

        for (param_name, hint) in &self.required_params {
            let Some(val) = params.get(param_name) else {
                return Err(OmegaError::Config(format!(
                    "missing required parameter '{param_name}' for skill '{}'",
                    self.skill_id
                )));
            };
            if val.is_empty() || val.contains('\0') {
                return Err(OmegaError::Config(format!(
                    "parameter '{param_name}' for skill '{}' must be non-empty and free of NUL bytes",
                    self.skill_id
                )));
            }
            if hint.to_ascii_lowercase().contains("path") && is_unsafe_path_param(val) {
                return Err(OmegaError::ExecutionBlocked(format!(
                    "unsafe path parameter '{param_name}' rejected for skill '{}'",
                    self.skill_id
                )));
            }
        }

        let mut nodes = Vec::with_capacity(self.step_templates.len());
        for step in &self.step_templates {
            if step.risk_tier == ActionRiskTier::Destructive {
                return Err(OmegaError::SandboxRejection(format!(
                    "refusing to instantiate Destructive step '{}' from skill '{}'",
                    step.node_id, self.skill_id
                )));
            }
            let json_escape_intent = step.intent_template.trim_start().starts_with('{');
            let intent = substitute_template(&step.intent_template, params, json_escape_intent);
            let postcondition = substitute_template(&step.expected_postcondition, params, false);
            let allowed_keys = step
                .allowed_mutated_keys
                .iter()
                .map(|k| substitute_template(k, params, false))
                .collect();
            nodes.push(PlanNode {
                node_id: substitute_template(&step.node_id, params, false),
                depends_on: step
                    .depends_on
                    .iter()
                    .map(|d| substitute_template(d, params, false))
                    .collect(),
                intent,
                expected_postcondition: postcondition,
                risk_tier: step.risk_tier,
                rollback_checkpoint_id: None,
                expected_state_predicate: step.expected_state_predicate.clone(),
                allowed_mutated_keys: allowed_keys,
                status: PlanNodeStatus::Pending,
                attempts: 0,
            });
        }

        PlanGraph::new(goal, nodes)
    }
}

fn append_lp(buf: &mut Vec<u8>, bytes: &[u8]) {
    buf.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
    buf.extend_from_slice(bytes);
}

fn extract_placeholders(template: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let after_start = &rest[start + 2..];
        let Some(end) = after_start.find("}}") else {
            break;
        };
        let key = after_start[..end].trim();
        if !key.is_empty() {
            out.push(key.to_string());
        }
        rest = &after_start[end + 2..];
    }
    out
}

fn is_unsafe_path_param(val: &str) -> bool {
    if val.contains("..")
        || val.starts_with('/')
        || val.starts_with('\\')
        || val.contains('\\')
        || val.contains(':')
        || val.chars().any(|c| c.is_control())
    {
        return true;
    }
    val.split('/').any(|seg| seg == ".git")
}

fn escape_json_string_value(val: &str) -> String {
    let mut out = String::with_capacity(val.len());
    for ch in val.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// Single-pass `{{key}}` template substitution preventing second-order placeholder expansion
/// and (when `json_escape` is true) escaping string values so they cannot break out of JSON strings.
fn substitute_template(
    template: &str,
    params: &BTreeMap<String, String>,
    json_escape: bool,
) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after_start = &rest[start + 2..];
        let Some(end) = after_start.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let key = after_start[..end].trim();
        if let Some(val) = params.get(key) {
            if json_escape {
                out.push_str(&escape_json_string_value(val));
            } else {
                out.push_str(val);
            }
        } else {
            out.push_str(&rest[start..start + 2 + end + 2]);
        }
        rest = &after_start[end + 2..];
    }
    out.push_str(rest);
    out
}
