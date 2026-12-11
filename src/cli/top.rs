//! CLI implementation for `omega-kernel top` — live terminal dashboard for the
//! autonomous Omega Agent Runtime (heartbeat, task queue, HITL approvals, circuit
//! breaker counts, memory growth, and causal trace counts).

use crate::cli::runtime::RuntimeStatusSnapshot;
use anyhow::{anyhow, Result};
use omega_cognitive_kernel::runtime::approvals::{ApprovalStatus, ApprovalStore};
use omega_cognitive_kernel::runtime::{
    count_pending_inbox_events, is_daemon_running, SelfAwarenessSnapshot, SelfModelStore, TraceLog,
};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;
use std::time::Duration;

/// CLI arguments for `omega-kernel top`.
#[derive(Debug, Clone)]
pub(crate) struct TopArgs {
    pub(crate) state_dir: std::path::PathBuf,
    pub(crate) interval_secs: u64,
    pub(crate) once: bool,
    pub(crate) json: bool,
}

/// Aggregated HITL approval ticket counts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TopApprovalCounts {
    pub(crate) pending: usize,
    pub(crate) approved: usize,
    pub(crate) denied: usize,
    pub(crate) expired: usize,
    pub(crate) total: usize,
}

/// Aggregated long-term memory footprint and refresh delta.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TopMemoryMetrics {
    pub(crate) files: usize,
    pub(crate) total_bytes: u64,
    pub(crate) delta_files: i64,
    pub(crate) delta_bytes: i64,
}

/// Aggregated causal trace counts from `runtime-trace.jsonl`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TopTraceMetrics {
    pub(crate) traces: usize,
    pub(crate) spans: usize,
}

/// Complete telemetry snapshot rendered by `omega-kernel top`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct TopSnapshot {
    pub(crate) state_dir: String,
    pub(crate) captured_at: String,
    #[serde(default)]
    pub(crate) daemon_online: bool,
    pub(crate) daemon: Option<RuntimeStatusSnapshot>,
    pub(crate) approvals: TopApprovalCounts,
    pub(crate) memory: TopMemoryMetrics,
    pub(crate) traces: TopTraceMetrics,
    pub(crate) inbox_events: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) self_model: Option<SelfAwarenessSnapshot>,
}

fn scan_dir_stats(dir: &Path) -> (usize, u64) {
    if !dir.exists() {
        return (0, 0);
    }
    let mut files = 0usize;
    let mut total_bytes = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                files = files.saturating_add(1);
                total_bytes = total_bytes.saturating_add(meta.len());
            }
        }
    }
    (files, total_bytes)
}

/// Collect a point-in-time [`TopSnapshot`] from `state_dir` without mutating or
/// creating missing files.
pub(crate) fn collect_top_snapshot(
    state_dir: &Path,
    prev_memory: Option<&TopMemoryMetrics>,
) -> Result<TopSnapshot> {
    let status_path = state_dir.join("runtime_status.json");
    let daemon = if status_path.exists() {
        let raw = std::fs::read_to_string(&status_path)
            .map_err(|e| anyhow!("read {}: {e}", status_path.display()))?;
        Some(
            serde_json::from_str::<RuntimeStatusSnapshot>(&raw)
                .map_err(|e| anyhow!("parse {}: {e}", status_path.display()))?,
        )
    } else {
        None
    };

    let mut approvals = TopApprovalCounts::default();
    let approvals_path = state_dir.join("approvals.json");
    if approvals_path.exists() {
        let store = ApprovalStore::open(&approvals_path)
            .map_err(|e| anyhow!("open approval store {}: {e}", approvals_path.display()))?;
        let tickets = store
            .list(None)
            .map_err(|e| anyhow!("list approval tickets: {e}"))?;
        approvals.total = tickets.len();
        for t in tickets {
            match t.status {
                ApprovalStatus::Pending => approvals.pending += 1,
                ApprovalStatus::Approved => approvals.approved += 1,
                ApprovalStatus::Denied => approvals.denied += 1,
                ApprovalStatus::Expired => approvals.expired += 1,
            }
        }
    }

    let (mem_files, mem_bytes) = scan_dir_stats(&state_dir.join("memory"));
    let (delta_files, delta_bytes) = match prev_memory {
        Some(prev) => (
            mem_files as i64 - prev.files as i64,
            mem_bytes as i64 - prev.total_bytes as i64,
        ),
        None => (0, 0),
    };
    let memory = TopMemoryMetrics {
        files: mem_files,
        total_bytes: mem_bytes,
        delta_files,
        delta_bytes,
    };

    let mut traces = TopTraceMetrics::default();
    let trace_path = state_dir.join("runtime-trace.jsonl");
    if trace_path.exists() {
        let log = TraceLog::new(&trace_path);
        if let Ok(timelines) = log.list_timelines(256) {
            traces.traces = timelines.len();
            traces.spans = timelines.iter().map(|t| t.spans.len()).sum();
        }
    }

    let daemon_online = is_daemon_running(state_dir);
    let inbox_events = count_pending_inbox_events(state_dir);
    let self_model = SelfModelStore::new(state_dir.join("self_model.json"))
        .load()
        .ok()
        .flatten();

    Ok(TopSnapshot {
        state_dir: state_dir.display().to_string(),
        captured_at: omega_cognitive_kernel::now_utc().to_rfc3339(),
        daemon_online,
        daemon,
        approvals,
        memory,
        traces,
        inbox_events,
        self_model,
    })
}

fn fmt_signed(delta: i64) -> String {
    if delta > 0 {
        format!("+{delta}")
    } else {
        delta.to_string()
    }
}

/// Render a [`TopSnapshot`] as a clean terminal dashboard panel.
pub(crate) fn render_top_screen(snap: &TopSnapshot) -> String {
    let mut out = String::new();
    out.push_str("========================================================================\n");
    out.push_str(" OMEGA AGENT RUNTIME TOP\n");
    out.push_str(&format!(
        " state_dir: {}  |  captured: {}\n",
        snap.state_dir, snap.captured_at
    ));
    out.push_str("========================================================================\n");

    if let Some(d) = &snap.daemon {
        let state_label = if snap.daemon_online {
            "ONLINE"
        } else {
            "OFFLINE (stale status)"
        };
        out.push_str(&format!(
            " DAEMON       {}  pid={}  provider={}  interval={}s  ticks={}\n",
            state_label, d.pid, d.provider, d.heartbeat_interval_secs, d.ticks_completed
        ));
        out.push_str(&format!(
            " HEARTBEAT    last={}  started={}  encrypted={}\n",
            d.last_heartbeat_at, d.started_at, d.encrypt_state
        ));
        out.push_str("------------------------------------------------------------------------\n");
        out.push_str(&format!(
            " TASK QUEUE   queued={}  running={}  waiting_approval={}  completed={}\n",
            d.queued_tasks, d.running_tasks, d.waiting_approval_tasks, d.completed_tasks
        ));
        out.push_str(&format!(
            " GUARDRAILS   failed={}  tripped={}  recovered_interrupted={}  budget={}/{}/{}ms\n",
            d.failed_tasks,
            d.tripped_tasks,
            d.recovered_interrupted,
            d.budget.max_steps,
            d.budget.max_tokens,
            d.budget.wall_clock_timeout_ms
        ));
        out.push_str(&format!(
            " CLOSED LOOP  inbox_consumed={}  sensor_events={}  resumed={}  rejected={}\n",
            d.inbox_events_consumed,
            d.sensor_events_emitted,
            d.approvals_resumed,
            d.approvals_rejected
        ));
    } else {
        out.push_str(" DAEMON       OFFLINE (no runtime_status.json found)\n");
        out.push_str("------------------------------------------------------------------------\n");
        out.push_str(" TASK QUEUE   n/a (start with `omega-kernel daemon --state-dir ...`)\n");
    }

    out.push_str("------------------------------------------------------------------------\n");
    out.push_str(&format!(
        " APPROVALS    pending={}  approved={}  denied={}  expired={}  total={}\n",
        snap.approvals.pending,
        snap.approvals.approved,
        snap.approvals.denied,
        snap.approvals.expired,
        snap.approvals.total
    ));
    out.push_str(&format!(
        " MEMORY       files={} ({})  bytes={} ({})\n",
        snap.memory.files,
        fmt_signed(snap.memory.delta_files),
        snap.memory.total_bytes,
        fmt_signed(snap.memory.delta_bytes)
    ));
    out.push_str(&format!(
        " OBSERVE      traces={}  spans={}  inbox_events={}\n",
        snap.traces.traces, snap.traces.spans, snap.inbox_events
    ));
    if let Some(sm) = &snap.self_model {
        out.push_str(&format!(
            " SELF MODEL   health={:.1}%  tools={}  charter_blocks={}  limitations={}\n",
            f64::from(sm.health_score_bps) / 100.0,
            sm.tool_reliability.len(),
            sm.charter_blocks,
            sm.known_limitations.len()
        ));
    }
    out.push_str("========================================================================\n");
    out
}

/// Entrypoint for `omega-kernel top`.
pub(crate) fn run_top(args: &TopArgs) -> Result<()> {
    let mut prev_memory: Option<TopMemoryMetrics> = None;
    loop {
        let snap = collect_top_snapshot(&args.state_dir, prev_memory.as_ref())?;
        if args.json {
            println!("{}", serde_json::to_string_pretty(&snap)?);
            return Ok(());
        }
        if args.once {
            print!("{}", render_top_screen(&snap));
            return Ok(());
        }
        print!("\x1B[2J\x1B[1;1H{}", render_top_screen(&snap));
        println!(
            "Refreshing every {}s (press Ctrl+C to exit)...",
            args.interval_secs.max(1)
        );
        let _ = std::io::stdout().flush();
        prev_memory = Some(snap.memory);
        std::thread::sleep(Duration::from_secs(args.interval_secs.max(1)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omega_cognitive_kernel::runtime::{StepBudget, TraceStage};
    use serde_json::json;

    #[test]
    fn collect_top_snapshot_handles_empty_state_dir() {
        let dir = std::env::temp_dir().join(format!(
            "omega-top-empty-{}",
            omega_cognitive_kernel::new_uuid()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let snap = collect_top_snapshot(&dir, None).expect("collect snapshot");
        assert!(snap.daemon.is_none());
        assert_eq!(snap.approvals.total, 0);
        assert_eq!(snap.memory.files, 0);
        assert_eq!(snap.traces.traces, 0);
        assert_eq!(snap.inbox_events, 0);

        let screen = render_top_screen(&snap);
        assert!(screen.contains("OMEGA AGENT RUNTIME TOP"));
        assert!(screen.contains("OFFLINE"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn collect_top_snapshot_aggregates_status_approvals_memory_and_traces() {
        let dir = std::env::temp_dir().join(format!(
            "omega-top-full-{}",
            omega_cognitive_kernel::new_uuid()
        ));
        std::fs::create_dir_all(dir.join("memory")).expect("create memory dir");

        let status = RuntimeStatusSnapshot {
            pid: 4242,
            state_dir: dir.display().to_string(),
            provider: "dry-run-local".to_string(),
            encrypt_state: false,
            heartbeat_interval_secs: 15,
            budget: StepBudget::default(),
            started_at: "2026-12-10T00:00:00Z".to_string(),
            last_heartbeat_at: "2026-12-10T00:05:00Z".to_string(),
            ticks_completed: 20,
            recovered_interrupted: 1,
            queued_tasks: 2,
            running_tasks: 1,
            waiting_approval_tasks: 1,
            completed_tasks: 9,
            failed_tasks: 0,
            tripped_tasks: 1,
            inbox_events_consumed: 2,
            sensor_events_emitted: 3,
            approvals_resumed: 1,
            approvals_rejected: 0,
        };
        std::fs::write(
            dir.join("runtime_status.json"),
            serde_json::to_string_pretty(&status).expect("serialize status"),
        )
        .expect("write status");

        let store = ApprovalStore::open(dir.join("approvals.json")).expect("open approvals");
        let trace_id = omega_cognitive_kernel::new_uuid();
        let task_id = omega_cognitive_kernel::new_uuid();
        let t1 = store
            .create_ticket(trace_id, task_id, "fs", "rm", json!({}), "destructive", 300)
            .expect("ticket 1");
        let _t2 = store
            .create_ticket(trace_id, task_id, "sh", "exec", json!({}), "shell", 300)
            .expect("ticket 2");
        store
            .approve(t1.ticket_id, "operator", Some("ok".to_string()))
            .expect("approve t1");

        std::fs::write(dir.join("memory/note.md"), "# Memory\nhello world\n")
            .expect("write memory");
        std::fs::write(dir.join("events_inbox.jsonl"), "{\"topic\":\"test\"}\n")
            .expect("write inbox");

        let trace_log = TraceLog::new(dir.join("runtime-trace.jsonl"));
        trace_log
            .record_span(
                trace_id,
                task_id,
                TraceStage::Trigger,
                "heartbeat",
                "ok",
                5,
                true,
            )
            .expect("record trace span");

        let prev = TopMemoryMetrics {
            files: 0,
            total_bytes: 0,
            delta_files: 0,
            delta_bytes: 0,
        };
        // Without an active daemon.lock, stale runtime_status.json must report OFFLINE.
        let offline_snap =
            collect_top_snapshot(&dir, Some(&prev)).expect("collect offline snapshot");
        assert!(!offline_snap.daemon_online);
        let offline_screen = render_top_screen(&offline_snap);
        assert!(offline_screen.contains("OFFLINE (stale status)"));

        // Acquire daemon.lock to simulate a live daemon process and verify ONLINE status.
        let _daemon_lock = omega_cognitive_kernel::runtime::try_acquire_daemon_lock(&dir)
            .expect("acquire daemon lock");
        let snap = collect_top_snapshot(&dir, Some(&prev)).expect("collect snapshot");
        assert!(snap.daemon_online);
        assert!(snap.daemon.is_some());
        assert_eq!(snap.approvals.pending, 1);
        assert_eq!(snap.approvals.approved, 1);
        assert_eq!(snap.approvals.total, 2);
        assert_eq!(snap.memory.files, 1);
        assert_eq!(snap.memory.delta_files, 1);
        assert!(snap.memory.delta_bytes > 0);
        assert_eq!(snap.traces.traces, 1);
        assert_eq!(snap.traces.spans, 1);
        assert_eq!(snap.inbox_events, 1);

        let screen = render_top_screen(&snap);
        assert!(screen.contains("ONLINE"));
        assert!(screen.contains("pid=4242"));
        assert!(screen.contains("pending=1"));
        assert!(screen.contains("tripped=1"));
        assert!(screen.contains("traces=1"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
