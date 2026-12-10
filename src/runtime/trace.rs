//! Full-chain causal trace logging (`Trigger -> Memory -> Plan -> Tool -> Outcome`)
//! backed by the kernel's append-only [`AuditLog`].

use crate::audit::{AuditEvent, AuditLog, AuditRecord};
use crate::error::Result;
use crate::UtcTimestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Canonical causal stages recorded for every autonomous runtime task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceStage {
    /// Environmental or scheduled trigger that created the task.
    Trigger,
    /// Cross-session long-term memory recall or consolidation step.
    Memory,
    /// Model-agnostic LLM planning / reasoning step.
    Plan,
    /// Policy-governed outbound MCP tool invocation.
    Tool,
    /// Terminal outcome (`completed`, `tripped`, or `failed`) and state diff summary.
    Outcome,
}

impl TraceStage {
    /// Canonical lowercase snake_case stage name persisted in [`AuditEvent::TraceSpan`].
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Trigger => "trigger",
            Self::Memory => "memory",
            Self::Plan => "plan",
            Self::Tool => "tool",
            Self::Outcome => "outcome",
        }
    }

    /// Parse a persisted stage string into a [`TraceStage`].
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "trigger" => Some(Self::Trigger),
            "memory" => Some(Self::Memory),
            "plan" => Some(Self::Plan),
            "tool" => Some(Self::Tool),
            "outcome" => Some(Self::Outcome),
            _ => None,
        }
    }
}

/// One timestamped span in an autonomous task's causal execution chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceSpanEntry {
    /// UTC timestamp when the span was recorded.
    pub ts: UtcTimestamp,
    /// Causal trace identifier shared across all stages of the task.
    pub trace_id: Uuid,
    /// Runtime task identifier associated with this span.
    pub task_id: Uuid,
    /// Pipeline stage name (`trigger`, `memory`, `plan`, `tool`, `outcome`).
    pub stage: String,
    /// Short label identifying the trigger topic, provider, tool, or terminal status.
    pub label: String,
    /// Human-readable summary of inputs, recalled count, decision, or outcome.
    pub detail: String,
    /// Measured span duration in milliseconds.
    pub duration_ms: u64,
    /// `true` when the span succeeded; `false` when it errored, was denied, or tripped a breaker.
    pub ok: bool,
}

/// Chronological replay of a single autonomous task identified by `trace_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceTimeline {
    /// Causal trace identifier.
    pub trace_id: Uuid,
    /// Runtime task identifier.
    pub task_id: Uuid,
    /// Timestamp of the first span in this trace.
    pub started_at: UtcTimestamp,
    /// Timestamp of the last span in this trace.
    pub updated_at: UtcTimestamp,
    /// Ordered causal spans (`Trigger -> Memory -> Plan -> Tool -> Outcome`).
    pub spans: Vec<TraceSpanEntry>,
    /// Sum of span durations in milliseconds.
    pub total_duration_ms: u64,
    /// `true` if every span in this trace succeeded.
    pub all_ok: bool,
}

/// Append-only `fsync`-backed causal trace log built on top of [`AuditLog`].
#[derive(Debug, Clone)]
pub struct TraceLog {
    path: PathBuf,
    redact_user_content: bool,
}

/// Maximum size (16 MiB) before `runtime-trace.jsonl` rotates to `.jsonl.1`.
pub const MAX_TRACE_LOG_BYTES: u64 = 16 * 1024 * 1024;

fn rotate_log_if_exceeds(path: &Path, max_bytes: u64) {
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.len() >= max_bytes {
            let backup = path.with_extension("jsonl.1");
            let _ = std::fs::remove_file(&backup);
            let _ = std::fs::rename(path, &backup);
        }
    }
}

impl TraceLog {
    /// Create a [`TraceLog`] targeting the JSONL audit file at `path`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            redact_user_content: false,
        }
    }

    /// Enable privacy redaction for free-text `detail` fields before writing to disk.
    pub fn with_redaction(mut self, redact: bool) -> Self {
        self.redact_user_content = redact;
        self
    }

    /// Underlying JSONL file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Append one causal [`AuditEvent::TraceSpan`] record to the durable audit log.
    #[allow(clippy::too_many_arguments)]
    pub fn record_span(
        &self,
        trace_id: Uuid,
        task_id: Uuid,
        stage: TraceStage,
        label: impl Into<String>,
        detail: impl Into<String>,
        duration_ms: u64,
        ok: bool,
    ) -> Result<()> {
        rotate_log_if_exceeds(&self.path, MAX_TRACE_LOG_BYTES);
        let log = AuditLog {
            path: self.path.clone(),
        };
        log.append_with_privacy(
            AuditEvent::TraceSpan {
                trace_id,
                task_id,
                stage: stage.as_str().to_string(),
                label: label.into(),
                detail: detail.into(),
                duration_ms,
                ok,
            },
            self.redact_user_content,
        )
    }

    /// Load and replay all spans belonging to `trace_id` in chronological order.
    pub fn load_trace(&self, trace_id: Uuid) -> Result<Option<TraceTimeline>> {
        let records = AuditLog {
            path: self.path.clone(),
        }
        .read_all()?;
        let timelines = extract_timelines_from_records(&records, usize::MAX);
        Ok(timelines.into_iter().find(|t| t.trace_id == trace_id))
    }

    /// List up to `limit` most recent causal trace timelines from the audit log.
    ///
    /// For logs larger than 4 MiB, reads only the trailing 4 MiB window so long-running
    /// daemons and dashboards remain bounded in memory and latency.
    pub fn list_timelines(&self, limit: usize) -> Result<Vec<TraceTimeline>> {
        const MAX_TRACE_TAIL_BYTES: u64 = 4 * 1024 * 1024;
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        let meta = std::fs::metadata(&self.path)
            .map_err(|e| crate::OmegaError::Persist(format!("stat trace log: {e}")))?;
        if meta.len() <= MAX_TRACE_TAIL_BYTES {
            let records = AuditLog {
                path: self.path.clone(),
            }
            .read_all()?;
            return Ok(extract_timelines_from_records(&records, limit));
        }

        use std::io::{Read, Seek, SeekFrom};
        let mut file = std::fs::File::open(&self.path)
            .map_err(|e| crate::OmegaError::Persist(format!("open trace log: {e}")))?;
        let start = meta.len().saturating_sub(MAX_TRACE_TAIL_BYTES);
        file.seek(SeekFrom::Start(start))
            .map_err(|e| crate::OmegaError::Persist(format!("seek trace log: {e}")))?;
        let mut raw_bytes = Vec::new();
        file.read_to_end(&mut raw_bytes)
            .map_err(|e| crate::OmegaError::Persist(format!("read trace log tail: {e}")))?;
        let slice_bytes = match raw_bytes.iter().position(|&b| b == b'\n') {
            Some(idx) if start > 0 => &raw_bytes[idx + 1..],
            _ => raw_bytes.as_slice(),
        };
        let slice = String::from_utf8_lossy(slice_bytes);
        let mut records = Vec::new();
        for line in slice.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(rec) = serde_json::from_str::<AuditRecord>(trimmed) {
                records.push(rec);
            }
        }
        Ok(extract_timelines_from_records(&records, limit))
    }
}

/// Group [`AuditEvent::TraceSpan`] records into chronological [`TraceTimeline`] entries,
/// ordered from most recently updated to oldest.
pub fn extract_timelines_from_records(records: &[AuditRecord], limit: usize) -> Vec<TraceTimeline> {
    if limit == 0 {
        return Vec::new();
    }
    let mut grouped: BTreeMap<Uuid, Vec<TraceSpanEntry>> = BTreeMap::new();
    for rec in records {
        if let AuditEvent::TraceSpan {
            trace_id,
            task_id,
            stage,
            label,
            detail,
            duration_ms,
            ok,
        } = &rec.event
        {
            grouped.entry(*trace_id).or_default().push(TraceSpanEntry {
                ts: rec.ts,
                trace_id: *trace_id,
                task_id: *task_id,
                stage: stage.clone(),
                label: label.clone(),
                detail: detail.clone(),
                duration_ms: *duration_ms,
                ok: *ok,
            });
        }
    }

    let mut timelines: Vec<TraceTimeline> = grouped
        .into_iter()
        .filter_map(|(trace_id, spans)| {
            let first = spans.first()?;
            let last = spans.last()?;
            let total_duration_ms = spans
                .iter()
                .fold(0u64, |acc, s| acc.saturating_add(s.duration_ms));
            let all_ok = spans.iter().all(|s| s.ok);
            Some(TraceTimeline {
                trace_id,
                task_id: first.task_id,
                started_at: first.ts,
                updated_at: last.ts,
                spans,
                total_duration_ms,
                all_ok,
            })
        })
        .collect();

    timelines.sort_by(|a, b| {
        b.updated_at
            .timestamp_millis()
            .cmp(&a.updated_at.timestamp_millis())
            .then_with(|| a.trace_id.cmp(&b.trace_id))
    });
    timelines.truncate(limit);
    timelines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::new_uuid;

    #[test]
    fn trace_log_records_and_replays_five_stage_causal_chain() {
        let path = std::env::temp_dir().join(format!("omega_trace_test_{}.jsonl", new_uuid()));
        let _ = std::fs::remove_file(&path);

        let log = TraceLog::new(&path);
        let trace_id = new_uuid();
        let task_id = new_uuid();

        log.record_span(
            trace_id,
            task_id,
            TraceStage::Trigger,
            "fs.inbox.created",
            "inbox/report.md",
            0,
            true,
        )
        .expect("trigger");
        log.record_span(
            trace_id,
            task_id,
            TraceStage::Memory,
            "recall",
            "recalled 2 entries",
            3,
            true,
        )
        .expect("memory");
        log.record_span(
            trace_id,
            task_id,
            TraceStage::Plan,
            "ollama",
            "step=1 tokens=180 tool_calls=1",
            42,
            true,
        )
        .expect("plan");
        log.record_span(
            trace_id,
            task_id,
            TraceStage::Tool,
            "notes/summarize",
            "ok",
            15,
            true,
        )
        .expect("tool");
        log.record_span(
            trace_id,
            task_id,
            TraceStage::Outcome,
            "completed",
            "Summary archived",
            60,
            true,
        )
        .expect("outcome");

        let timeline = log
            .load_trace(trace_id)
            .expect("load")
            .expect("timeline exists");
        assert_eq!(timeline.trace_id, trace_id);
        assert_eq!(timeline.task_id, task_id);
        assert_eq!(timeline.spans.len(), 5);
        assert_eq!(
            timeline
                .spans
                .iter()
                .map(|s| s.stage.as_str())
                .collect::<Vec<_>>(),
            vec!["trigger", "memory", "plan", "tool", "outcome"]
        );
        assert_eq!(timeline.total_duration_ms, 120);
        assert!(timeline.all_ok);

        let all = log.list_timelines(10).expect("list");
        assert_eq!(all.len(), 1);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn trace_log_list_timelines_reads_tail_for_large_files() {
        use std::io::Write;
        let path = std::env::temp_dir().join(format!("omega_trace_tail_{}.jsonl", new_uuid()));
        let _ = std::fs::remove_file(&path);
        {
            let mut f = std::fs::File::create(&path).expect("create large trace");
            // Write > 4 MiB of padding lines so tail-seek path triggers.
            let pad_line =
                "{\"ts\":\"2026-01-01T00:00:00Z\",\"event\":{\"type\":\"note\",\"msg\":\""
                    .to_string()
                    + &"x".repeat(1000)
                    + "\"}}\n";
            for _ in 0..4300 {
                f.write_all(pad_line.as_bytes()).expect("write pad");
            }
        }
        let log = TraceLog::new(&path);
        let trace_id = new_uuid();
        let task_id = new_uuid();
        log.record_span(
            trace_id,
            task_id,
            TraceStage::Outcome,
            "completed",
            "tail-verified",
            12,
            true,
        )
        .expect("record tail span");

        let timelines = log.list_timelines(10).expect("list tail timelines");
        assert_eq!(timelines.len(), 1);
        assert_eq!(timelines[0].trace_id, trace_id);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn rotate_log_if_exceeds_moves_large_file_to_backup() {
        let path = std::env::temp_dir().join(format!("omega_trace_rot_{}.jsonl", new_uuid()));
        let backup = path.with_extension("jsonl.1");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&backup);
        std::fs::write(&path, vec![b'a'; 128]).expect("write");
        rotate_log_if_exceeds(&path, 64);
        assert!(!path.exists());
        assert!(backup.exists());
        let _ = std::fs::remove_file(&backup);
    }
}
