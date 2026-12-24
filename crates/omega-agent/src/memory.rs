//! Hybrid Episodic/Semantic/Procedural Memory (BM25 + Persistent Dense Vector RRF),
//! Alaya v6 [`ParameterizedSkill`] distillation with SHA-256 tamper verification &
//! instant revocation, [`NegativeConstraint`] failure-lesson injection, and offline
//! `ConsolidationJob` (`v6.0` Phase 3).
//!
//! No black-box online model weight mutation: all learned experience is explicit,
//! inspectable, bounded by TTL, cryptographically fingerprinted, and revocable.

use crate::autonomy::ActionRiskTier;
use crate::planner::{GoalSpec, PlanGraph, PlanNode, PlanNodeStatus};
use crate::world::StatePredicate;
use omega_core::safety::crypto::{hex_encode, sha256};
use omega_core::{OmegaError, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static MEMORY_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Default embedding dimension for the built-in deterministic [`HashedNgramEmbedder`].
pub const DEFAULT_EMBEDDING_DIM: usize = 64;

/// Maximum persisted [`MemoryRecord`] entries retained in [`HybridMemoryStore`].
pub const MAX_MEMORY_RECORDS: usize = 4_096;

/// Maximum persisted [`ParameterizedSkill`] entries retained in [`HybridMemoryStore`].
pub const MAX_SKILLS: usize = 1_024;

/// Maximum persisted [`NegativeConstraint`] entries retained in [`HybridMemoryStore`].
pub const MAX_NEGATIVE_CONSTRAINTS: usize = 1_024;

/// Maximum serialized [`HybridMemoryStore`] file size accepted by [`HybridMemoryStore::load_from`] (16 MiB).
pub const MAX_MEMORY_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Default Reciprocal Rank Fusion smoothing constant (`k = 60`).
const RRF_K: f64 = 60.0;

/// Semantic category of a persisted [`MemoryRecord`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum MemoryKind {
    /// Concrete past execution episode / outcome summary.
    Episodic,
    /// Distilled domain fact or repository convention.
    Semantic,
    /// Pointer to a reusable procedural skill.
    Procedural,
    /// Explicit anti-pattern / failure lesson to avoid repeating.
    NegativeConstraint,
}

/// Pluggable text embedding generator (defaults to zero-dependency [`HashedNgramEmbedder`]).
pub trait Embedder: Send + Sync {
    /// Generates an L2-normalized dense vector representation for `text`.
    fn embed(&self, text: &str) -> Vec<f32>;
}

/// Deterministic, zero-dependency 64-dim hashed word + character trigram embedder.
///
/// Produces reproducible L2-normalized vectors for offline hybrid retrieval while
/// allowing external providers (Ollama / OpenAI / Gemini embeddings) to plug in
/// via [`Embedder`].
#[derive(Debug, Clone, Copy)]
pub struct HashedNgramEmbedder {
    dim: usize,
}

impl Default for HashedNgramEmbedder {
    fn default() -> Self {
        Self {
            dim: DEFAULT_EMBEDDING_DIM,
        }
    }
}

impl HashedNgramEmbedder {
    /// Creates an embedder with explicit dimension (clamped to `>= 8`).
    pub fn with_dim(dim: usize) -> Self {
        Self { dim: dim.max(8) }
    }
}

impl Embedder for HashedNgramEmbedder {
    fn embed(&self, text: &str) -> Vec<f32> {
        let mut vec = vec![0.0_f32; self.dim];
        let lower = text.to_lowercase();

        for token in tokenize(&lower) {
            let h = fnv1a_64(token.as_bytes());
            let bucket = (h as usize) % self.dim;
            let sign = if (h >> 63) == 0 { 1.0_f32 } else { -1.0_f32 };
            vec[bucket] += sign * 2.0;
            let bytes = token.as_bytes();
            if bytes.len() >= 3 {
                for tri in bytes.windows(3) {
                    let th = fnv1a_64(tri);
                    let b = (th as usize) % self.dim;
                    let tsign = if (th >> 63) == 0 { 1.0_f32 } else { -1.0_f32 };
                    vec[b] += tsign;
                }
            }
        }

        let norm = vec.iter().map(|v| v * v).sum::<f32>().sqrt();
        if norm > 0.0 && norm.is_finite() {
            for v in &mut vec {
                *v /= norm;
            }
        }
        vec
    }
}

/// Single persisted memory entry with dense embedding, importance weight, and optional TTL.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryRecord {
    /// Unique record identifier.
    pub id: String,
    /// Memory category (`Episodic`, `Semantic`, `Procedural`, `NegativeConstraint`).
    pub kind: MemoryKind,
    /// Concise human-readable title.
    pub title: String,
    /// Full textual lesson or factual content.
    pub content: String,
    /// Structured searchable tags.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Persisted L2-normalized dense embedding vector.
    #[serde(default)]
    pub embedding: Vec<f32>,
    /// Importance score in `[0.0, 1.0]`.
    pub importance: f64,
    /// Unix epoch seconds when recorded.
    pub created_at_epoch_secs: u64,
    /// Optional expiration timestamp (Unix epoch seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_epoch_secs: Option<u64>,
    /// Soft revocation flag (revoked records are excluded from retrieval).
    #[serde(default)]
    pub revoked: bool,
    /// Optional originating goal ID for audit lineage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_goal_id: Option<String>,
}

/// Ranked result returned by [`HybridMemoryStore::search_hybrid`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HybridMemoryHit {
    /// Matched memory record.
    pub record: MemoryRecord,
    /// Final fused RRF + importance + recency score.
    pub score: f64,
    /// BM25 lexical similarity score.
    pub bm25_score: f64,
    /// Dense vector cosine similarity in `[-1.0, 1.0]`.
    pub vector_score: f64,
}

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

/// Explicit anti-pattern / failure lesson injected into Planner prompts to prevent repeat mistakes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NegativeConstraint {
    /// Unique constraint identifier.
    pub constraint_id: String,
    /// Scope or keyword tag (e.g., `"repo"`, `"python"`, `"calc.py"`).
    pub scope: String,
    /// Concise summary of the failure or HITL denial.
    pub pattern_summary: String,
    /// Explicit instruction injected into future Planner prompts.
    pub avoid_instruction: String,
    /// Unix epoch seconds when first recorded.
    pub created_at_epoch_secs: u64,
    /// Number of times this failure pattern was observed.
    pub hit_count: u32,
}

/// Summary produced by `ConsolidationJob::run`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsolidationSummary {
    /// Expired skills pruned during consolidation.
    pub expired_skills_pruned: usize,
    /// Revoked skills pruned during consolidation.
    pub revoked_skills_pruned: usize,
    /// Expired or revoked memory records pruned.
    pub pruned_memories: usize,
    /// Duplicate negative constraints merged.
    pub duplicate_constraints_merged: usize,
    /// Active skills remaining after consolidation.
    pub active_skills_remaining: usize,
    /// Active memories remaining after consolidation.
    pub active_memories_remaining: usize,
}

/// Crash-safe persisted hybrid memory, Alaya v6 skill library, and negative constraint store.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HybridMemoryStore {
    /// Persisted episodic/semantic/procedural memory entries.
    pub memories: Vec<MemoryRecord>,
    /// Durable Alaya v6 parameterized skills keyed by `skill_id`.
    pub skills: BTreeMap<String, ParameterizedSkill>,
    /// Explicit failure lessons & HITL denial constraints.
    pub negative_constraints: Vec<NegativeConstraint>,
}

impl HybridMemoryStore {
    /// Creates an empty [`HybridMemoryStore`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a memory record, computing its dense embedding with `embedder` if empty.
    pub fn insert_memory(
        &mut self,
        mut record: MemoryRecord,
        embedder: &dyn Embedder,
    ) -> Result<()> {
        if record.id.trim().is_empty() {
            return Err(OmegaError::Config(
                "MemoryRecord.id must not be empty".into(),
            ));
        }
        record.importance = if record.importance.is_finite() {
            record.importance.clamp(0.0, 1.0)
        } else {
            0.5
        };
        if record.embedding.is_empty() {
            let text = format!(
                "{} {} {}",
                record.title,
                record.content,
                record.tags.join(" ")
            );
            record.embedding = embedder.embed(&text);
        }
        self.memories.retain(|m| m.id != record.id);
        self.memories.push(record);
        self.enforce_memory_cap();
        Ok(())
    }

    fn enforce_memory_cap(&mut self) {
        if self.memories.len() <= MAX_MEMORY_RECORDS {
            return;
        }
        // Evict lowest-importance, oldest entries first.
        self.memories.sort_by(|a, b| {
            b.importance
                .total_cmp(&a.importance)
                .then_with(|| b.created_at_epoch_secs.cmp(&a.created_at_epoch_secs))
        });
        self.memories.truncate(MAX_MEMORY_RECORDS);
    }

    fn enforce_skill_cap(&mut self) {
        while self.skills.len() > MAX_SKILLS {
            let evict_id = self
                .skills
                .iter()
                .min_by_key(|(_, s)| (s.success_count, s.issued_at_epoch_secs))
                .map(|(id, _)| id.clone());
            match evict_id {
                Some(id) => {
                    self.skills.remove(&id);
                }
                None => break,
            }
        }
    }

    fn enforce_constraint_cap(&mut self) {
        if self.negative_constraints.len() <= MAX_NEGATIVE_CONSTRAINTS {
            return;
        }
        self.negative_constraints.sort_by(|a, b| {
            b.hit_count
                .cmp(&a.hit_count)
                .then_with(|| b.created_at_epoch_secs.cmp(&a.created_at_epoch_secs))
        });
        self.negative_constraints.truncate(MAX_NEGATIVE_CONSTRAINTS);
    }

    /// Registers a verified [`ParameterizedSkill`] into the Alaya v6 skill library.
    pub fn register_skill(&mut self, skill: ParameterizedSkill, now_epoch_secs: u64) -> Result<()> {
        skill.verify_usable(now_epoch_secs)?;
        self.skills.insert(skill.skill_id.clone(), skill);
        self.enforce_skill_cap();
        Ok(())
    }

    /// Instantly revokes a skill so future replays fail closed.
    pub fn revoke_skill(&mut self, skill_id: &str) -> bool {
        if let Some(skill) = self.skills.get_mut(skill_id) {
            skill.revoked = true;
            true
        } else {
            false
        }
    }

    /// Records a [`NegativeConstraint`] (deduplicating on `(scope, pattern_summary)`).
    pub fn record_negative_constraint(&mut self, constraint: NegativeConstraint) {
        if let Some(existing) = self.negative_constraints.iter_mut().find(|c| {
            c.scope == constraint.scope && c.pattern_summary == constraint.pattern_summary
        }) {
            existing.hit_count = existing.hit_count.saturating_add(1);
            return;
        }
        self.negative_constraints.push(constraint);
        self.enforce_constraint_cap();
    }

    /// Retrieves up to `limit` [`NegativeConstraint`]s relevant to `context_text`
    /// (requiring at least one overlapping token).
    pub fn matching_constraints(
        &self,
        context_text: &str,
        limit: usize,
    ) -> Vec<NegativeConstraint> {
        if limit == 0 || self.negative_constraints.is_empty() {
            return Vec::new();
        }
        let query_tokens: BTreeSet<String> =
            tokenize(&context_text.to_lowercase()).into_iter().collect();
        if query_tokens.is_empty() {
            return Vec::new();
        }

        let mut scored: Vec<(usize, u32, &NegativeConstraint)> = self
            .negative_constraints
            .iter()
            .filter_map(|c| {
                let text = format!("{} {} {}", c.scope, c.pattern_summary, c.avoid_instruction)
                    .to_lowercase();
                let overlap = tokenize(&text)
                    .into_iter()
                    .filter(|t| query_tokens.contains(t))
                    .count();
                (overlap > 0).then_some((overlap, c.hit_count, c))
            })
            .collect();

        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        scored
            .into_iter()
            .take(limit)
            .map(|(_, _, c)| c.clone())
            .collect()
    }

    /// Performs hybrid BM25 + dense vector cosine Reciprocal Rank Fusion (RRF) retrieval
    /// with importance weighting and recency decay, excluding expired, revoked, and
    /// zero-relevance entries.
    pub fn search_hybrid(
        &self,
        query: &str,
        kind_filter: Option<MemoryKind>,
        top_k: usize,
        now_epoch_secs: u64,
        embedder: &dyn Embedder,
    ) -> Vec<HybridMemoryHit> {
        if top_k == 0 {
            return Vec::new();
        }
        let candidates: Vec<&MemoryRecord> = self
            .memories
            .iter()
            .filter(|m| !m.revoked)
            .filter(|m| {
                m.expires_at_epoch_secs
                    .is_none_or(|exp| now_epoch_secs < exp)
            })
            .filter(|m| kind_filter.is_none_or(|k| m.kind == k))
            .collect();
        if candidates.is_empty() {
            return Vec::new();
        }

        let query_tokens = tokenize(&query.to_lowercase());
        let query_vec = embedder.embed(query);

        let docs: Vec<Vec<String>> = candidates
            .iter()
            .map(|m| {
                let text = format!("{} {} {}", m.title, m.content, m.tags.join(" "));
                tokenize(&text.to_lowercase())
            })
            .collect();
        let bm25_scores = compute_bm25_scores(&query_tokens, &docs);
        let vec_scores: Vec<f64> = candidates
            .iter()
            .map(|m| cosine_similarity(&query_vec, &m.embedding))
            .collect();

        let bm25_ranks = dense_ranks(&bm25_scores);
        let vec_ranks = dense_ranks(&vec_scores);

        let mut hits: Vec<HybridMemoryHit> = candidates
            .iter()
            .enumerate()
            .filter(|(i, _)| bm25_scores[*i] > 0.0 || vec_scores[*i] >= 0.25)
            .map(|(i, rec)| {
                let rrf =
                    (1.0 / (RRF_K + bm25_ranks[i] as f64)) + (1.0 / (RRF_K + vec_ranks[i] as f64));
                let age_days =
                    now_epoch_secs.saturating_sub(rec.created_at_epoch_secs) as f64 / 86_400.0;
                let recency = 1.0 / (1.0 + age_days / 30.0);
                let imp = 0.5 + 0.5 * rec.importance.clamp(0.0, 1.0);
                let score = rrf * imp * recency;
                HybridMemoryHit {
                    record: (*rec).clone(),
                    score,
                    bm25_score: bm25_scores[i],
                    vector_score: vec_scores[i],
                }
            })
            .collect();

        hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        hits.truncate(top_k);
        hits
    }

    /// Searches active, non-expired, non-revoked Alaya v6 [`ParameterizedSkill`]s using
    /// BM25 + dense vector RRF hybrid matching.
    pub fn match_skills(
        &self,
        query: &str,
        top_k: usize,
        now_epoch_secs: u64,
        embedder: &dyn Embedder,
    ) -> Vec<(ParameterizedSkill, f64)> {
        if top_k == 0 {
            return Vec::new();
        }
        let candidates: Vec<&ParameterizedSkill> = self
            .skills
            .values()
            .filter(|s| s.verify_usable(now_epoch_secs).is_ok())
            .collect();
        if candidates.is_empty() {
            return Vec::new();
        }

        let query_tokens = tokenize(&query.to_lowercase());
        let query_vec = embedder.embed(query);

        let docs: Vec<Vec<String>> = candidates
            .iter()
            .map(|s| {
                let text = format!("{} {} {}", s.name, s.description, s.tags.join(" "));
                tokenize(&text.to_lowercase())
            })
            .collect();
        let bm25_scores = compute_bm25_scores(&query_tokens, &docs);
        let vec_scores: Vec<f64> = candidates
            .iter()
            .map(|s| cosine_similarity(&query_vec, &s.embedding))
            .collect();

        let bm25_ranks = dense_ranks(&bm25_scores);
        let vec_ranks = dense_ranks(&vec_scores);

        let mut ranked: Vec<(ParameterizedSkill, f64)> = candidates
            .iter()
            .enumerate()
            .filter(|(i, _)| bm25_scores[*i] > 0.0 || vec_scores[*i] > 0.15)
            .map(|(i, skill)| {
                let rrf =
                    (1.0 / (RRF_K + bm25_ranks[i] as f64)) + (1.0 / (RRF_K + vec_ranks[i] as f64));
                let boost = 1.0 + (skill.success_count.min(20) as f64 * 0.02);
                ((*skill).clone(), rrf * boost)
            })
            .collect();

        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        ranked.truncate(top_k);
        ranked
    }

    /// Runs offline sleep-phase consolidation: prunes expired/revoked items,
    /// deduplicates identical [`NegativeConstraint`] rules, and enforces capacity bounds.
    pub fn consolidate(&mut self, now_epoch_secs: u64) -> ConsolidationSummary {
        let mut summary = ConsolidationSummary::default();

        let mut keep_skills = BTreeMap::new();
        for (id, skill) in std::mem::take(&mut self.skills) {
            if skill.revoked {
                summary.revoked_skills_pruned += 1;
            } else if skill.is_expired(now_epoch_secs) {
                summary.expired_skills_pruned += 1;
            } else {
                keep_skills.insert(id, skill);
            }
        }
        self.skills = keep_skills;
        self.enforce_skill_cap();

        let before_mem = self.memories.len();
        self.memories.retain(|m| {
            !m.revoked
                && m.expires_at_epoch_secs
                    .is_none_or(|exp| now_epoch_secs < exp)
        });
        self.enforce_memory_cap();
        summary.pruned_memories = before_mem.saturating_sub(self.memories.len());

        let mut deduped: Vec<NegativeConstraint> = Vec::new();
        for c in std::mem::take(&mut self.negative_constraints) {
            if let Some(existing) = deduped
                .iter_mut()
                .find(|e| e.scope == c.scope && e.pattern_summary == c.pattern_summary)
            {
                existing.hit_count = existing.hit_count.saturating_add(c.hit_count);
                summary.duplicate_constraints_merged += 1;
            } else {
                deduped.push(c);
            }
        }
        self.negative_constraints = deduped;
        self.enforce_constraint_cap();

        summary.active_skills_remaining = self.skills.len();
        summary.active_memories_remaining = self.memories.len();
        summary
    }

    /// Atomically persists the store to disk (`0o600` temp file + `sync_all` + rename + Unix parent dir `fsync`).
    pub fn save_to(&self, path: &Path) -> Result<()> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|err| {
            OmegaError::Persist(format!(
                "create hybrid memory parent dir '{}': {err}",
                parent.display()
            ))
        })?;
        let payload = serde_json::to_vec_pretty(self)
            .map_err(|err| OmegaError::Persist(format!("serialize HybridMemoryStore: {err}")))?;
        let seq = MEMORY_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let fname = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("memory.json");
        let tmp_path = parent.join(format!(".{fname}.tmp.{}.{seq}", std::process::id()));

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path).map_err(|err| {
            OmegaError::Persist(format!(
                "create temp memory file '{}': {err}",
                tmp_path.display()
            ))
        })?;
        if let Err(err) = file
            .write_all(&payload)
            .and_then(|()| file.flush())
            .and_then(|()| file.sync_all())
        {
            let _ = fs::remove_file(&tmp_path);
            return Err(OmegaError::Persist(format!(
                "write/fsync temp memory file '{}': {err}",
                tmp_path.display()
            )));
        }
        drop(file);
        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(OmegaError::Persist(format!(
                "atomic replace memory file '{}': {err}",
                path.display()
            )));
        }
        #[cfg(unix)]
        {
            if let Ok(dir) = fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }
        Ok(())
    }

    /// Loads a persisted [`HybridMemoryStore`] from `path` (returns empty store if absent,
    /// enforcing [`MAX_MEMORY_FILE_BYTES`] fail-closed without `exists()` TOCTOU).
    pub fn load_from(path: &Path) -> Result<Self> {
        let file = match File::open(path) {
            Ok(f) => f,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Self::new()),
            Err(err) => {
                return Err(OmegaError::Persist(format!(
                    "open memory store '{}': {err}",
                    path.display()
                )));
            }
        };
        let mut buf = Vec::new();
        file.take(MAX_MEMORY_FILE_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|err| {
                OmegaError::Persist(format!("read memory store '{}': {err}", path.display()))
            })?;
        if buf.len() as u64 > MAX_MEMORY_FILE_BYTES {
            return Err(OmegaError::Persist(format!(
                "memory store '{}' exceeds maximum size limit ({MAX_MEMORY_FILE_BYTES} bytes)",
                path.display()
            )));
        }
        serde_json::from_slice(&buf).map_err(|err| {
            OmegaError::Persist(format!("parse memory store '{}': {err}", path.display()))
        })
    }
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF // Hiragana & Katakana
        | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
        | 0x4E00..=0x9FFF // CJK Unified Ideographs
        | 0xAC00..=0xD7AF // Hangul Syllables
        | 0xF900..=0xFAFF // CJK Compatibility Ideographs
    )
}

/// Unicode- and CJK-aware tokenizer emitting word tokens (length >= 2) plus
/// unigrams and overlapping bigrams for CJK character runs.
pub(crate) fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut word = String::new();
    let mut cjk_run: Vec<char> = Vec::new();

    let flush_word = |word: &mut String, out: &mut Vec<String>| {
        if word.chars().count() >= 2 {
            out.push(std::mem::take(word));
        } else {
            word.clear();
        }
    };
    let flush_cjk = |run: &mut Vec<char>, out: &mut Vec<String>| {
        for &ch in run.iter() {
            out.push(ch.to_string());
        }
        for pair in run.windows(2) {
            let mut bi = String::with_capacity(8);
            bi.push(pair[0]);
            bi.push(pair[1]);
            out.push(bi);
        }
        run.clear();
    };

    for ch in text.chars() {
        if is_cjk_char(ch) {
            flush_word(&mut word, &mut tokens);
            cjk_run.push(ch);
        } else if ch.is_alphanumeric() || ch == '_' {
            flush_cjk(&mut cjk_run, &mut tokens);
            word.push(ch);
        } else {
            flush_word(&mut word, &mut tokens);
            flush_cjk(&mut cjk_run, &mut tokens);
        }
    }
    flush_word(&mut word, &mut tokens);
    flush_cjk(&mut cjk_run, &mut tokens);
    tokens
}

pub(crate) fn compute_bm25_scores(query_tokens: &[String], docs: &[Vec<String>]) -> Vec<f64> {
    let n = docs.len() as f64;
    if n == 0.0 || query_tokens.is_empty() {
        return vec![0.0; docs.len()];
    }
    let avg_dl = docs.iter().map(|d| d.len() as f64).sum::<f64>() / n;
    let avg_dl = avg_dl.max(1.0);
    let k1 = 1.5_f64;
    let b = 0.75_f64;

    let unique_query: BTreeSet<&str> = query_tokens.iter().map(String::as_str).collect();
    let mut df: BTreeMap<&str, f64> = BTreeMap::new();
    for &qt in &unique_query {
        let count = docs
            .iter()
            .filter(|doc| doc.iter().any(|t| t == qt))
            .count() as f64;
        df.insert(qt, count);
    }

    docs.iter()
        .map(|doc| {
            let dl = doc.len() as f64;
            let mut score = 0.0;
            for &qt in &unique_query {
                let tf = doc.iter().filter(|t| t.as_str() == qt).count() as f64;
                if tf == 0.0 {
                    continue;
                }
                let doc_freq = df.get(qt).copied().unwrap_or(0.0);
                let idf = ((n - doc_freq + 0.5) / (doc_freq + 0.5) + 1.0).ln();
                let denom = tf + k1 * (1.0 - b + b * (dl / avg_dl));
                score += idf * ((tf * (k1 + 1.0)) / denom);
            }
            score
        })
        .collect()
}

pub(crate) fn cosine_similarity(a: &[f32], b: &[f32]) -> f64 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let mut dot = 0.0_f64;
    let mut norm_a = 0.0_f64;
    let mut norm_b = 0.0_f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let xf = f64::from(x);
        let yf = f64::from(y);
        dot += xf * yf;
        norm_a += xf * xf;
        norm_b += yf * yf;
    }
    let denom = norm_a.sqrt() * norm_b.sqrt();
    if denom > 0.0 && denom.is_finite() {
        (dot / denom).clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Tie-aware competition ranking (1-indexed): equal scores receive identical ranks so
/// zero-score entries never receive arbitrary insertion-order preference in RRF.
pub(crate) fn dense_ranks(scores: &[f64]) -> Vec<usize> {
    let mut indexed: Vec<(usize, f64)> = scores
        .iter()
        .copied()
        .map(|s| if s.is_finite() { s } else { f64::NEG_INFINITY })
        .enumerate()
        .collect();
    indexed.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut ranks = vec![scores.len().max(1); scores.len()];
    let mut current_rank = 1usize;
    let mut prev_score: Option<f64> = None;
    for (pos, (orig_idx, score)) in indexed.into_iter().enumerate() {
        if let Some(prev) = prev_score {
            if (prev - score).abs() > 1e-12 {
                current_rank = pos + 1;
            }
        }
        ranks[orig_idx] = current_rank;
        prev_score = Some(score);
    }
    ranks
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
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

#[cfg(test)]
mod tests {
    use super::*;
    use omega_core::AutonomyLevel;

    #[test]
    fn hybrid_memory_rrf_ranks_relevant_records_and_consolidates_expired() {
        let embedder = HashedNgramEmbedder::default();
        let mut store = HybridMemoryStore::new();
        store
            .insert_memory(
                MemoryRecord {
                    id: "m1".into(),
                    kind: MemoryKind::Semantic,
                    title: "Python zero division guard".into(),
                    content: "Always check divisor == 0 before integer division in Python".into(),
                    tags: vec!["python".into(), "division".into()],
                    embedding: Vec::new(),
                    importance: 0.9,
                    created_at_epoch_secs: 1_700_000_000,
                    expires_at_epoch_secs: None,
                    revoked: false,
                    source_goal_id: Some("g1".into()),
                },
                &embedder,
            )
            .expect("insert m1");
        store
            .insert_memory(
                MemoryRecord {
                    id: "m2".into(),
                    kind: MemoryKind::Episodic,
                    title: "CSS flexbox layout note".into(),
                    content: "Use gap instead of margin for flex items".into(),
                    tags: vec!["css".into(), "ui".into()],
                    embedding: Vec::new(),
                    importance: 0.4,
                    created_at_epoch_secs: 1_700_000_000,
                    expires_at_epoch_secs: Some(1_700_000_010),
                    revoked: false,
                    source_goal_id: None,
                },
                &embedder,
            )
            .expect("insert m2");

        let hits = store.search_hybrid(
            "python division zero guard",
            None,
            2,
            1_700_000_005,
            &embedder,
        );
        assert_eq!(hits[0].record.id, "m1");

        // After m2 expires, consolidation prunes it cleanly.
        let summary = store.consolidate(1_700_000_050);
        assert_eq!(summary.pruned_memories, 1);
        assert_eq!(summary.active_memories_remaining, 1);
    }

    #[test]
    fn alaya_v6_skill_rejects_destructive_tamper_revocation_and_path_traversal() {
        let embedder = HashedNgramEmbedder::default();
        let mut params = BTreeMap::new();
        params.insert("file".into(), "repo_path".into());

        // Refuses Destructive step distillation fail-closed.
        let destructive = ParameterizedSkill::distill(
            "bad-skill",
            "Bad",
            "tries to push",
            vec![],
            params.clone(),
            vec![SkillStepTemplate {
                node_id: "push".into(),
                depends_on: vec![],
                intent_template: "push {{file}}".into(),
                expected_postcondition: "pushed".into(),
                risk_tier: ActionRiskTier::Destructive,
                expected_state_predicate: None,
                allowed_mutated_keys: vec![],
            }],
            "g1",
            1_000,
            3_600,
            &embedder,
        );
        assert!(destructive.is_err());

        // Distill valid non-destructive skill.
        let mut skill = ParameterizedSkill::distill(
            "safe-fix",
            "Safe patch",
            "Patches file safely",
            vec!["python".into()],
            params,
            vec![SkillStepTemplate {
                node_id: "step1".into(),
                depends_on: vec![],
                intent_template: "edit {{file}}".into(),
                expected_postcondition: "edited".into(),
                risk_tier: ActionRiskTier::ReversibleWrite,
                expected_state_predicate: None,
                allowed_mutated_keys: vec!["file.sha256:{{file}}".into()],
            }],
            "g1",
            1_000,
            3_600,
            &embedder,
        )
        .expect("distill safe skill");

        let goal = GoalSpec {
            goal_id: "g2".into(),
            objective: "replay".into(),
            success_criteria: vec!["ok".into()],
            max_steps: 10,
            max_replans: 1,
            autonomy_level: AutonomyLevel::L2BoundedReversible,
        };

        // Path traversal parameter rejected fail-closed!
        let mut bad_args = BTreeMap::new();
        bad_args.insert("file".into(), "../secret.env".into());
        assert!(skill.instantiate(&bad_args, goal.clone(), 1_100).is_err());

        // Valid parameter instantiates cleanly.
        let mut good_args = BTreeMap::new();
        good_args.insert("file".into(), "billing.py".into());
        let graph = skill
            .instantiate(&good_args, goal.clone(), 1_100)
            .expect("instantiate valid skill");
        assert_eq!(graph.nodes["step1"].intent, "edit billing.py");

        // Tampering with template breaks SHA-256 verification fail-closed.
        let mut tampered = skill.clone();
        tampered.step_templates[0].intent_template = "rm -rf /".into();
        assert!(tampered
            .instantiate(&good_args, goal.clone(), 1_100)
            .is_err());

        // Revocation blocks replay fail-closed.
        skill.revoked = true;
        assert!(skill.instantiate(&good_args, goal, 1_100).is_err());
    }
}
