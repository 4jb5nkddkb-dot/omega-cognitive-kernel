//! Hybrid Episodic/Semantic/Procedural Memory (BM25 + Persistent Dense Vector RRF),
//! Alaya v6 [`ParameterizedSkill`] distillation with SHA-256 tamper verification &
//! instant revocation, [`NegativeConstraint`] failure-lesson injection, and offline
//! `ConsolidationJob` (`v6.0` Phase 3).
//!
//! No black-box online model weight mutation: all learned experience is explicit,
//! inspectable, bounded by TTL, cryptographically fingerprinted, and revocable.

mod embedder;
mod graph;
mod skills;

pub(crate) use embedder::{compute_bm25_scores, cosine_similarity, dense_ranks, tokenize};
pub use embedder::{Embedder, HashedNgramEmbedder, DEFAULT_EMBEDDING_DIM};
pub use graph::{
    render_fenced_recall_prompt, CrossRepoMemoryGraph, CrossRepoRecallHit, EpisodeGraphInput,
    EpisodeRecordReceipt, MemoryGraphEdge, MemoryGraphEdgeKind, MemoryGraphNode,
    MemoryGraphNodeKind, MemoryGraphStats, DEFAULT_MEMORY_GRAPH_PROMPT_BYTES,
    MAX_MEMORY_GRAPH_BYTES, MAX_MEMORY_GRAPH_EDGES, MAX_MEMORY_GRAPH_NODES,
};
pub use skills::{ParameterizedSkill, SkillStepTemplate};

use omega_core::{OmegaError, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static MEMORY_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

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

#[cfg(test)]
mod tests;
