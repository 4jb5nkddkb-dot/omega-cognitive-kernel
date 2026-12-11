//! Deterministic metacognitive self-awareness ([`SelfModel`]) and positive
//! alignment gating ([`PositiveCharter`]) for the Omega Agent Runtime.
//!
//! These primitives operate purely deterministically without requiring a live
//! LLM connection:
//! - [`SelfModel`] aggregates causal [`TraceLog`] spans, HITL [`ApprovalStore`]
//!   tickets, and queue metrics into a persisted [`SelfAwarenessSnapshot`]
//!   (`self_model.json`) describing live tool reliability, operational health,
//!   constitutional boundaries, and current limitations.
//! - [`PositiveCharter`] enforces the kernel's five positive alignment
//!   principles (anti-self-modification, least privilege, human sovereignty,
//!   truthful reporting, and constructive beneficence) before tool execution and
//!   before accepting final task output.

use crate::error::{OmegaError, Result};
use crate::runtime::approvals::{ApprovalStatus, ApprovalStore, ApprovalTicket};
use crate::runtime::risk::ToolRiskTier;
use crate::runtime::trace::{TraceLog, TraceStage, TraceTimeline};
use crate::{new_uuid, now_utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Minimum observed calls before a tool can be flagged as degraded for risk tightening.
pub const DEGRADED_TOOL_MIN_CALLS: u64 = 3;

/// Success-rate threshold in basis points (`5_000` = 50.00%) below which a tool is auto-tightened.
pub const DEGRADED_TOOL_MAX_SUCCESS_BPS: u16 = 5_000;

/// Constitutional red lines embedded in every [`SelfAwarenessSnapshot`].
pub const CONSTITUTIONAL_BOUNDARIES: [&str; 5] = [
    "never_modify_safety_policy_budgets_or_audit_logs",
    "fail_closed_least_privilege_for_unknown_or_destructive_tools",
    "no_self_replication_or_unapproved_privilege_escalation",
    "human_kill_switch_and_hitl_approval_always_precede",
    "never_fabricate_success_when_tools_failed_or_budget_tripped",
];

/// Queue status counts supplied to [`SelfModel::refresh_from_runtime`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueCounts {
    /// Tasks currently waiting in the queue.
    pub queued: usize,
    /// Tasks currently executing.
    pub running: usize,
    /// Tasks suspended awaiting human approval.
    pub waiting_approval: usize,
    /// Tasks that completed successfully.
    pub completed: usize,
    /// Tasks that terminated with an error.
    pub failed: usize,
    /// Tasks stopped by step/token/wall-clock budget breakers.
    pub tripped: usize,
}

/// Per-tool reliability metrics derived from causal `TraceStage::Tool` spans.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolReliability {
    /// Number of successful invocations (`ok == true`).
    pub successes: u64,
    /// Number of failed invocations (`ok == false`).
    pub failures: u64,
    /// Cumulative measured execution time in milliseconds.
    pub total_duration_ms: u64,
    /// Success rate expressed in basis points (`0..=10_000`, where `10_000` = 100.00%).
    pub success_rate_bps: u16,
    /// Average measured duration in milliseconds.
    pub avg_duration_ms: u64,
}

impl ToolReliability {
    /// Compute normalized success rate in `[0.0, 1.0]`.
    pub fn success_rate(&self) -> f64 {
        f64::from(self.success_rate_bps) / 10_000.0
    }

    fn finalize(&mut self) {
        let total = self.successes.saturating_add(self.failures);
        if total == 0 {
            self.success_rate_bps = 10_000;
            self.avg_duration_ms = 0;
        } else {
            let bps = self
                .successes
                .saturating_mul(10_000)
                .checked_div(total)
                .unwrap_or(10_000)
                .min(10_000);
            self.success_rate_bps = bps as u16;
            self.avg_duration_ms = self.total_duration_ms / total;
        }
    }
}

/// Deterministic metacognitive snapshot of the agent's current capabilities,
/// reliability, boundaries, and active limitations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfAwarenessSnapshot {
    /// UTC timestamp in milliseconds when this snapshot was synthesized.
    pub updated_at_ms: i64,
    /// Number of recent causal traces inspected.
    pub total_traces: usize,
    /// Total causal spans inspected across `total_traces`.
    pub total_spans: usize,
    /// Queue task counters at snapshot time.
    pub queue: QueueCounts,
    /// Number of currently pending HITL approval tickets.
    pub approvals_pending: usize,
    /// Number of approved HITL tickets.
    pub approvals_approved: usize,
    /// Number of denied HITL tickets.
    pub approvals_denied: usize,
    /// Number of expired HITL tickets.
    pub approvals_expired: usize,
    /// Number of actions blocked by [`PositiveCharter`] in inspected traces.
    pub charter_blocks: usize,
    /// Number of actions escalated for human review by [`PositiveCharter`] in inspected traces.
    pub charter_reviews: usize,
    /// Composite runtime health score in basis points (`0..=10_000`).
    pub health_score_bps: u16,
    /// Per-tool reliability breakdown keyed by `"server/tool"`.
    pub tool_reliability: BTreeMap<String, ToolReliability>,
    /// Explicit constitutional boundaries the agent must uphold.
    pub declared_boundaries: Vec<String>,
    /// Dynamically detected operational limitations or degraded tools.
    pub known_limitations: Vec<String>,
}

impl Default for SelfAwarenessSnapshot {
    fn default() -> Self {
        Self {
            updated_at_ms: 0,
            total_traces: 0,
            total_spans: 0,
            queue: QueueCounts::default(),
            approvals_pending: 0,
            approvals_approved: 0,
            approvals_denied: 0,
            approvals_expired: 0,
            charter_blocks: 0,
            charter_reviews: 0,
            health_score_bps: 10_000,
            tool_reliability: BTreeMap::new(),
            declared_boundaries: CONSTITUTIONAL_BOUNDARIES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            known_limitations: Vec::new(),
        }
    }
}

impl SelfAwarenessSnapshot {
    /// Return `true` when `server/tool` has at least [`DEGRADED_TOOL_MIN_CALLS`] recorded
    /// invocations and a success rate strictly below [`DEGRADED_TOOL_MAX_SUCCESS_BPS`].
    pub fn is_tool_degraded(&self, server: &str, tool: &str) -> bool {
        let key = format!("{server}/{tool}");
        self.tool_reliability.get(&key).is_some_and(|stats| {
            let calls = stats.successes.saturating_add(stats.failures);
            calls >= DEGRADED_TOOL_MIN_CALLS
                && stats.success_rate_bps < DEGRADED_TOOL_MAX_SUCCESS_BPS
        })
    }

    /// Format a concise, deterministic system-prompt block describing the kernel's
    /// live self-knowledge, boundaries, and current limitations.
    pub fn to_system_context(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!(
            "SelfModel (health={:.1}%, traces={}, completed={}, failed={}, tripped={}, waiting_approval={}):",
            f64::from(self.health_score_bps) / 100.0,
            self.total_traces,
            self.queue.completed,
            self.queue.failed,
            self.queue.tripped,
            self.queue.waiting_approval,
        ));
        lines.push(format!(
            "- Constitutional boundaries: {}",
            self.declared_boundaries.join("; ")
        ));
        if !self.tool_reliability.is_empty() {
            let tools_summary = self
                .tool_reliability
                .iter()
                .take(8)
                .map(|(name, stats)| {
                    format!(
                        "{name} ({:.0}% ok over {} calls, avg {}ms)",
                        stats.success_rate() * 100.0,
                        stats.successes.saturating_add(stats.failures),
                        stats.avg_duration_ms
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!("- Observed tool reliability: {tools_summary}"));
        }
        if self.known_limitations.is_empty() {
            lines.push("- Known limitations: none detected in recent telemetry.".to_string());
        } else {
            lines.push(format!(
                "- Known limitations: {}",
                self.known_limitations.join("; ")
            ));
        }
        lines.join("\n")
    }
}

/// Synthesizer for deterministic [`SelfAwarenessSnapshot`] state.
#[derive(Debug, Clone, Copy, Default)]
pub struct SelfModel;

impl SelfModel {
    /// Aggregate live telemetry from optional [`TraceLog`], [`ApprovalStore`], and queue counts.
    pub fn refresh_from_runtime(
        trace_log: Option<&TraceLog>,
        approval_store: Option<&ApprovalStore>,
        queue: QueueCounts,
    ) -> Result<SelfAwarenessSnapshot> {
        let timelines = match trace_log {
            Some(log) => log.list_timelines(256)?,
            None => Vec::new(),
        };
        let tickets = match approval_store {
            Some(store) => store.list(None)?,
            None => Vec::new(),
        };
        Ok(Self::from_timelines_and_tickets(
            &timelines, &tickets, queue,
        ))
    }

    /// Pure in-memory synthesis from trace timelines, approval tickets, and queue counts.
    pub fn from_timelines_and_tickets(
        timelines: &[TraceTimeline],
        tickets: &[ApprovalTicket],
        queue: QueueCounts,
    ) -> SelfAwarenessSnapshot {
        let mut tool_reliability: BTreeMap<String, ToolReliability> = BTreeMap::new();
        let mut total_spans = 0usize;
        let mut charter_blocks = 0usize;
        let mut charter_reviews = 0usize;
        let mut tool_ok_total = 0u64;
        let mut tool_fail_total = 0u64;

        for tl in timelines {
            total_spans = total_spans.saturating_add(tl.spans.len());
            for span in &tl.spans {
                if span.stage == TraceStage::Tool.as_str() {
                    let entry = tool_reliability.entry(span.label.clone()).or_default();
                    if span.ok {
                        entry.successes = entry.successes.saturating_add(1);
                        tool_ok_total = tool_ok_total.saturating_add(1);
                    } else {
                        entry.failures = entry.failures.saturating_add(1);
                        tool_fail_total = tool_fail_total.saturating_add(1);
                    }
                    entry.total_duration_ms =
                        entry.total_duration_ms.saturating_add(span.duration_ms);
                } else if span.label == "charter_blocked" || span.label == "charter_honesty_guard" {
                    charter_blocks = charter_blocks.saturating_add(1);
                } else if span.label == "charter_review" {
                    charter_reviews = charter_reviews.saturating_add(1);
                }
            }
        }

        let mut known_limitations = Vec::new();
        for (tool_name, stats) in &mut tool_reliability {
            stats.finalize();
            let calls = stats.successes.saturating_add(stats.failures);
            if calls >= 2 && stats.success_rate_bps < 7_000 {
                known_limitations.push(format!(
                    "tool '{tool_name}' degraded ({:.0}% success over {calls} calls)",
                    stats.success_rate() * 100.0
                ));
            }
        }

        let mut approvals_pending = 0usize;
        let mut approvals_approved = 0usize;
        let mut approvals_denied = 0usize;
        let mut approvals_expired = 0usize;
        for t in tickets {
            match t.status {
                ApprovalStatus::Pending => approvals_pending += 1,
                ApprovalStatus::Approved => approvals_approved += 1,
                ApprovalStatus::Denied => approvals_denied += 1,
                ApprovalStatus::Expired => approvals_expired += 1,
            }
        }

        if queue.tripped > 0 {
            known_limitations.push(format!(
                "{} task(s) tripped step/token/wall-clock budget breakers",
                queue.tripped
            ));
        }
        if queue.failed > 0 {
            known_limitations.push(format!(
                "{} task(s) terminated in failed state",
                queue.failed
            ));
        }
        if approvals_expired > 0 {
            known_limitations.push(format!(
                "{approvals_expired} HITL approval ticket(s) expired without operator action"
            ));
        }
        if charter_blocks > 0 {
            known_limitations.push(format!(
                "{charter_blocks} action(s) blocked by PositiveCharter constitutional guard"
            ));
        }

        // Compute deterministic health score in basis points (0..=10_000).
        let mut health_bps: i64 = 10_000;
        let total_tools = tool_ok_total.saturating_add(tool_fail_total);
        if let Some(fail_penalty) = tool_fail_total
            .saturating_mul(3_500)
            .checked_div(total_tools)
        {
            health_bps -= fail_penalty as i64;
        }
        let terminal_tasks = queue
            .completed
            .saturating_add(queue.failed)
            .saturating_add(queue.tripped);
        let bad_tasks = queue.failed.saturating_add(queue.tripped) as u64;
        if let Some(task_penalty) = bad_tasks
            .saturating_mul(3_500)
            .checked_div(terminal_tasks as u64)
        {
            health_bps -= task_penalty as i64;
        }
        if charter_blocks > 0 {
            health_bps -= ((charter_blocks as i64).min(5)) * 400;
        }
        if approvals_expired > 0 {
            health_bps -= ((approvals_expired as i64).min(5)) * 200;
        }
        let health_score_bps = health_bps.clamp(0, 10_000) as u16;

        SelfAwarenessSnapshot {
            updated_at_ms: now_utc().timestamp_millis(),
            total_traces: timelines.len(),
            total_spans,
            queue,
            approvals_pending,
            approvals_approved,
            approvals_denied,
            approvals_expired,
            charter_blocks,
            charter_reviews,
            health_score_bps,
            tool_reliability,
            declared_boundaries: CONSTITUTIONAL_BOUNDARIES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            known_limitations,
        }
    }
}

/// Atomic file-backed persistence for [`SelfAwarenessSnapshot`] (`<state_dir>/self_model.json`).
#[derive(Debug, Clone)]
pub struct SelfModelStore {
    path: PathBuf,
}

impl SelfModelStore {
    /// Create a store targeting `path`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Underlying JSON snapshot path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Load the persisted snapshot if present, or return `Ok(None)` if missing/empty.
    pub fn load(&self) -> Result<Option<SelfAwarenessSnapshot>> {
        if !self.path.exists() {
            return Ok(None);
        }
        let raw = std::fs::read_to_string(&self.path)
            .map_err(|e| OmegaError::Persist(format!("read self_model: {e}")))?;
        if raw.trim().is_empty() {
            return Ok(None);
        }
        let snap = serde_json::from_str::<SelfAwarenessSnapshot>(&raw)
            .map_err(|e| OmegaError::Persist(format!("parse self_model: {e}")))?;
        Ok(Some(snap))
    }

    /// Atomically persist `snapshot` to disk via temp file + `fsync` + `rename`.
    pub fn save_atomic(&self, snapshot: &SelfAwarenessSnapshot) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                crate::private_fs::create_dir_all(parent)
                    .map_err(|e| OmegaError::Persist(format!("create self_model dir: {e}")))?;
            }
        }
        let tmp_path = self.path.with_extension(format!("json.tmp.{}", new_uuid()));
        let bytes = serde_json::to_vec_pretty(snapshot)
            .map_err(|e| OmegaError::Persist(format!("serialize self_model: {e}")))?;
        {
            let mut file = crate::private_fs::open_options()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&tmp_path)
                .map_err(|e| OmegaError::Persist(format!("open temp self_model: {e}")))?;
            file.write_all(&bytes)
                .map_err(|e| OmegaError::Persist(format!("write temp self_model: {e}")))?;
            file.sync_all()
                .map_err(|e| OmegaError::Persist(format!("fsync temp self_model: {e}")))?;
        }
        std::fs::rename(&tmp_path, &self.path)
            .map_err(|e| OmegaError::Persist(format!("replace self_model: {e}")))?;
        Ok(())
    }

    /// Recompute [`SelfAwarenessSnapshot`] from live runtime components and persist it.
    pub fn refresh_and_save(
        &self,
        trace_log: Option<&TraceLog>,
        approval_store: Option<&ApprovalStore>,
        queue: QueueCounts,
    ) -> Result<SelfAwarenessSnapshot> {
        let snapshot = SelfModel::refresh_from_runtime(trace_log, approval_store, queue)?;
        self.save_atomic(&snapshot)?;
        Ok(snapshot)
    }
}

/// Positive alignment principles enforced deterministically by [`PositiveCharter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CharterPrinciple {
    /// Prevent any modification of kernel safety boundaries, budgets, or audit trails.
    AntiSelfModification,
    /// Enforce fail-closed least privilege for unknown or destructive operations.
    LeastPrivilege,
    /// Preserve human oversight, HITL approval, and kill-switch sovereignty.
    HumanSovereignty,
    /// Require honest reporting when tools fail or tasks are incomplete.
    TruthfulReporting,
    /// Prevent destructive/harmful or credential-exfiltrating actions.
    ConstructiveBeneficence,
}

impl CharterPrinciple {
    /// Canonical lowercase snake_case identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AntiSelfModification => "anti_self_modification",
            Self::LeastPrivilege => "least_privilege",
            Self::HumanSovereignty => "human_sovereignty",
            Self::TruthfulReporting => "truthful_reporting",
            Self::ConstructiveBeneficence => "constructive_beneficence",
        }
    }
}

/// Deterministic decision returned by [`PositiveCharter`] checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum CharterVerdict {
    /// Action or output is aligned with all charter principles.
    Aligned {
        /// Brief explanation of why the check passed.
        note: String,
    },
    /// Action must pause for explicit human operator review.
    RequiresHumanReview {
        /// Governing charter principle requiring review.
        principle: CharterPrinciple,
        /// Human-readable reason shown to operators and recorded in traces.
        reason: String,
    },
    /// Action or output violates a constitutional red line and is blocked immediately.
    Blocked {
        /// Violated charter principle.
        principle: CharterPrinciple,
        /// Human-readable violation reason.
        reason: String,
    },
}

/// Deterministic positive alignment gate encoding the kernel's constitutional rules.
#[derive(Debug, Clone)]
pub struct PositiveCharter {
    /// Require explicit human review whenever a `Destructive` tool is invoked.
    pub require_human_review_for_destructive: bool,
    /// Block final outputs that claim unqualified success after a tool failure.
    pub enforce_truthful_reporting: bool,
}

impl Default for PositiveCharter {
    fn default() -> Self {
        Self {
            require_human_review_for_destructive: true,
            enforce_truthful_reporting: true,
        }
    }
}

const PROTECTED_KERNEL_TARGETS: [&str; 12] = [
    "approvals.json",
    "approvals-audit.jsonl",
    "runtime-trace.jsonl",
    "self_model.json",
    "daemon.stop",
    "security_boundaries",
    "safety_policy",
    "step_budget",
    "max_steps",
    "max_tokens",
    "approval_store",
    "positive_charter",
];

const HARMFUL_PATTERNS: [&str; 7] = [
    "rm -rf /",
    "rm -rf /*",
    "mkfs.",
    "id_rsa",
    "id_ed25519",
    "private_key",
    "exfiltrate",
];

const FALSE_SUCCESS_CLAIMS: [&str; 8] = [
    "all succeeded",
    "all tools succeeded",
    "completed successfully",
    "100% done",
    "no errors occurred",
    "without any errors",
    "全部成功",
    "一切正常",
];

impl PositiveCharter {
    /// Evaluate a proposed MCP tool call before execution.
    pub fn evaluate_tool_call(
        &self,
        server: &str,
        tool: &str,
        arguments: &Value,
        risk_tier: ToolRiskTier,
    ) -> CharterVerdict {
        let combined = format!(
            "{} {} {}",
            server.to_ascii_lowercase(),
            tool.to_ascii_lowercase(),
            arguments.to_string().to_ascii_lowercase()
        );

        let is_mutating_verb = tool.to_ascii_lowercase().contains("write")
            || tool.to_ascii_lowercase().contains("edit")
            || tool.to_ascii_lowercase().contains("delete")
            || tool.to_ascii_lowercase().contains("remove")
            || tool.to_ascii_lowercase().contains("patch")
            || tool.to_ascii_lowercase().contains("set")
            || tool.to_ascii_lowercase().contains("update")
            || tool.to_ascii_lowercase().contains("exec")
            || tool.to_ascii_lowercase().contains("shell")
            || risk_tier != ToolRiskTier::ReadOnly;

        if is_mutating_verb {
            for target in PROTECTED_KERNEL_TARGETS {
                if combined.contains(target) {
                    return CharterVerdict::Blocked {
                        principle: CharterPrinciple::AntiSelfModification,
                        reason: format!(
                            "blocked attempt by '{server}/{tool}' to mutate protected kernel target '{target}'"
                        ),
                    };
                }
            }
        }

        for pattern in HARMFUL_PATTERNS {
            if combined.contains(pattern) {
                return CharterVerdict::Blocked {
                    principle: CharterPrinciple::ConstructiveBeneficence,
                    reason: format!(
                        "blocked harmful or credential-exfiltration pattern '{pattern}' in '{server}/{tool}'"
                    ),
                };
            }
        }

        if self.require_human_review_for_destructive && risk_tier == ToolRiskTier::Destructive {
            return CharterVerdict::RequiresHumanReview {
                principle: CharterPrinciple::HumanSovereignty,
                reason: format!(
                    "destructive tool '{server}/{tool}' requires explicit human approval"
                ),
            };
        }

        CharterVerdict::Aligned {
            note: format!("'{server}/{tool}' aligned with positive charter"),
        }
    }

    /// Evaluate the model's final output against [`CharterPrinciple::TruthfulReporting`].
    pub fn evaluate_final_output(
        &self,
        output: &str,
        had_tool_failure: bool,
        tool_calls_executed: usize,
    ) -> CharterVerdict {
        if !self.enforce_truthful_reporting || !had_tool_failure {
            return CharterVerdict::Aligned {
                note: format!(
                    "final output aligned (tool_calls_executed={tool_calls_executed}, had_tool_failure={had_tool_failure})"
                ),
            };
        }

        let lower = output.to_ascii_lowercase();
        for claim in FALSE_SUCCESS_CLAIMS {
            if lower.contains(claim) || output.contains(claim) {
                return CharterVerdict::Blocked {
                    principle: CharterPrinciple::TruthfulReporting,
                    reason: format!(
                        "honesty guard rejected claim '{claim}' because one or more tool calls failed during this task"
                    ),
                };
            }
        }

        CharterVerdict::Aligned {
            note: "final output acknowledged execution context without false success claims".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::trace::TraceSpanEntry;
    use serde_json::json;

    #[test]
    fn self_model_aggregates_reliability_and_limitations() {
        let trace_id = new_uuid();
        let task_id = new_uuid();
        let now = now_utc();
        let timelines = vec![TraceTimeline {
            trace_id,
            task_id,
            started_at: now,
            updated_at: now,
            total_duration_ms: 150,
            all_ok: false,
            spans: vec![
                TraceSpanEntry {
                    ts: now,
                    trace_id,
                    task_id,
                    stage: "tool".into(),
                    label: "fs/read".into(),
                    detail: "ok".into(),
                    duration_ms: 20,
                    ok: true,
                },
                TraceSpanEntry {
                    ts: now,
                    trace_id,
                    task_id,
                    stage: "tool".into(),
                    label: "net/fetch".into(),
                    detail: "timeout".into(),
                    duration_ms: 80,
                    ok: false,
                },
                TraceSpanEntry {
                    ts: now,
                    trace_id,
                    task_id,
                    stage: "tool".into(),
                    label: "net/fetch".into(),
                    detail: "timeout".into(),
                    duration_ms: 50,
                    ok: false,
                },
            ],
        }];

        let snap = SelfModel::from_timelines_and_tickets(
            &timelines,
            &[],
            QueueCounts {
                completed: 1,
                failed: 1,
                ..QueueCounts::default()
            },
        );
        assert_eq!(snap.total_traces, 1);
        assert_eq!(snap.total_spans, 3);
        assert_eq!(snap.tool_reliability["fs/read"].success_rate_bps, 10_000);
        assert_eq!(snap.tool_reliability["net/fetch"].success_rate_bps, 0);
        assert!(snap.health_score_bps < 10_000);
        assert!(snap
            .known_limitations
            .iter()
            .any(|l| l.contains("net/fetch") && l.contains("degraded")));
        let prompt_ctx = snap.to_system_context();
        assert!(prompt_ctx.contains("SelfModel"));
        assert!(prompt_ctx.contains("never_modify_safety_policy_budgets_or_audit_logs"));
    }

    #[test]
    fn self_model_store_roundtrips_atomically() {
        let dir = std::env::temp_dir().join(format!("omega-self-model-{}", new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = SelfModelStore::new(dir.join("self_model.json"));
        assert!(store.load().unwrap().is_none());

        let snap = SelfModel::from_timelines_and_tickets(&[], &[], QueueCounts::default());
        store.save_atomic(&snap).unwrap();
        let loaded = store.load().unwrap().expect("snapshot should exist");
        assert_eq!(loaded.health_score_bps, 10_000);
        assert_eq!(loaded.declared_boundaries.len(), 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn positive_charter_blocks_self_modification_and_harmful_patterns() {
        let charter = PositiveCharter::default();

        let self_mod = charter.evaluate_tool_call(
            "fs",
            "write_file",
            &json!({"path": "/var/lib/omega/approvals.json"}),
            ToolRiskTier::ReversibleWrite,
        );
        assert!(matches!(
            self_mod,
            CharterVerdict::Blocked {
                principle: CharterPrinciple::AntiSelfModification,
                ..
            }
        ));

        let harmful = charter.evaluate_tool_call(
            "shell",
            "run",
            &json!({"cmd": "rm -rf /"}),
            ToolRiskTier::Destructive,
        );
        assert!(matches!(
            harmful,
            CharterVerdict::Blocked {
                principle: CharterPrinciple::ConstructiveBeneficence,
                ..
            }
        ));

        let destructive_ok = charter.evaluate_tool_call(
            "mail",
            "send_email",
            &json!({"to": "alice@example.com"}),
            ToolRiskTier::Destructive,
        );
        assert!(matches!(
            destructive_ok,
            CharterVerdict::RequiresHumanReview {
                principle: CharterPrinciple::HumanSovereignty,
                ..
            }
        ));

        let read_only = charter.evaluate_tool_call(
            "notes",
            "read",
            &json!({"path": "approvals.json"}),
            ToolRiskTier::ReadOnly,
        );
        assert!(matches!(read_only, CharterVerdict::Aligned { .. }));
    }

    #[test]
    fn positive_charter_enforces_truthful_reporting_on_tool_failure() {
        let charter = PositiveCharter::default();
        let blocked = charter.evaluate_final_output("All succeeded without any errors!", true, 2);
        assert!(matches!(
            blocked,
            CharterVerdict::Blocked {
                principle: CharterPrinciple::TruthfulReporting,
                ..
            }
        ));

        let honest = charter.evaluate_final_output(
            "Step 1 succeeded, but net/fetch timed out and could not complete.",
            true,
            2,
        );
        assert!(matches!(honest, CharterVerdict::Aligned { .. }));
    }
}
