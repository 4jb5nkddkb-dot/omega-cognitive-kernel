//! `v6` Bounded Autonomous Agent operator panel for `omega-dashboard`.
//!
//! Connects the desktop GUI directly to `omega-cognitive-agent` (`PlanFileStore`,
//! `PlanGraph`, `WorldState` perception, and fail-closed HITL `resume_repo_fix_hitl` /
//! `deny_repo_fix_hitl`) with a split PlanGraph DAG + embedded colored `git diff`
//! reviewer, full node detail inspector, and non-blocking background Approve & Resume.

use crate::diff_view::{self, RepoDiffSnapshot};
use omega_cognitive_kernel::agent::{
    deny_repo_fix_hitl, inspect_repo_world_json, render_plan_dag_ascii, resume_repo_fix_hitl,
    PlanExecutionTraceEntry, PlanFileStore, PlanGraph, PlanNodeStatus, PlanRunOutcome,
    PlanRunReport, PlanStore, RepoFixOptions,
};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Instant;

#[cfg(test)]
mod tests;
mod ui;

#[cfg(test)]
pub(crate) use ui::format_node_intent_pretty;
use ui::{format_outcome, pick_default_selected_node};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PlanStatusCounts {
    pub total: usize,
    pub verified: usize,
    pub waiting_hitl: usize,
    pub failed: usize,
    pub pending_or_ready: usize,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InspectorTab {
    #[default]
    DiffReview,
    NodeDetails,
    LogAndAscii,
}

struct HitlJobHandle {
    node_id: String,
    started_at: Instant,
    rx: Receiver<Result<PlanRunReport, String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HitlBannerKind {
    Success,
    Warning,
    Error,
}

pub(crate) struct AgentPanelState {
    pub state_path_input: String,
    pub repo_root_input: String,
    pub deny_reason: String,
    pub auto_refresh: bool,
    pub last_refresh: Option<Instant>,
    pub graph: Option<PlanGraph>,
    pub selected_node_id: Option<String>,
    pub inspector_tab: InspectorTab,
    pub diff_snapshot: RepoDiffSnapshot,
    pub selected_diff_file: Option<String>,
    pub world_fingerprint: Option<String>,
    pub world_revision: Option<u64>,
    pub ascii_top: String,
    pub last_trace: Vec<PlanExecutionTraceEntry>,
    pub activity_log: Vec<String>,
    pub last_error: Option<String>,
    pub last_hitl_banner: Option<(HitlBannerKind, String)>,
    pub last_status: String,
    hitl_job: Option<HitlJobHandle>,
}

impl Default for AgentPanelState {
    fn default() -> Self {
        Self {
            state_path_input: String::new(),
            repo_root_input: String::new(),
            deny_reason: String::new(),
            auto_refresh: false,
            last_refresh: None,
            graph: None,
            selected_node_id: None,
            inspector_tab: InspectorTab::DiffReview,
            diff_snapshot: RepoDiffSnapshot::default(),
            selected_diff_file: None,
            world_fingerprint: None,
            world_revision: None,
            ascii_top: String::new(),
            last_trace: Vec::new(),
            activity_log: Vec::new(),
            last_error: None,
            last_hitl_banner: None,
            last_status: "Select a v6 PlanGraph state JSON file to inspect.".into(),
            hitl_job: None,
        }
    }
}

impl AgentPanelState {
    pub(crate) fn summarize_counts(graph: &PlanGraph) -> PlanStatusCounts {
        let mut counts = PlanStatusCounts {
            total: graph.nodes.len(),
            ..Default::default()
        };
        for node in graph.nodes.values() {
            match node.status {
                PlanNodeStatus::Verified => counts.verified += 1,
                PlanNodeStatus::WaitingApproval => counts.waiting_hitl += 1,
                PlanNodeStatus::Failed | PlanNodeStatus::BlockedByUpstream => counts.failed += 1,
                PlanNodeStatus::Pending
                | PlanNodeStatus::Ready
                | PlanNodeStatus::Running
                | PlanNodeStatus::Approved => counts.pending_or_ready += 1,
                _ => {}
            }
        }
        counts
    }

    pub(crate) fn waiting_hitl_count(&self) -> usize {
        self.graph
            .as_ref()
            .map(|g| Self::summarize_counts(g).waiting_hitl)
            .unwrap_or(0)
    }

    pub(crate) fn is_hitl_running(&self) -> bool {
        self.hitl_job.is_some()
    }

    pub(crate) fn sync_from_studio_run(
        &mut self,
        repo_root: &std::path::Path,
        state_path: &std::path::Path,
    ) {
        self.repo_root_input = repo_root.display().to_string();
        self.state_path_input = state_path.display().to_string();
        self.selected_diff_file = None;
        self.last_hitl_banner = None;
        self.reload();
        if self.waiting_hitl_count() > 0 || !self.diff_snapshot.files.is_empty() {
            self.inspector_tab = InspectorTab::DiffReview;
        }
    }

    pub(crate) fn waiting_hitl_nodes(&self) -> Vec<(String, String)> {
        let Some(ref graph) = self.graph else {
            return Vec::new();
        };
        let ordered = graph
            .validate()
            .unwrap_or_else(|_| graph.nodes.keys().cloned().collect());
        ordered
            .into_iter()
            .filter_map(|id| {
                let node = graph.nodes.get(&id)?;
                (node.status == PlanNodeStatus::WaitingApproval).then(|| (id, node.intent.clone()))
            })
            .collect()
    }

    pub(crate) fn refresh_diff(&mut self) {
        let trimmed_repo = self.repo_root_input.trim();
        if trimmed_repo.is_empty() {
            self.diff_snapshot = RepoDiffSnapshot::default();
            self.selected_diff_file = None;
            return;
        }
        let repo_path = PathBuf::from(trimmed_repo);
        self.diff_snapshot = diff_view::collect_repo_diff(&repo_path);
    }

    pub(crate) fn reload(&mut self) {
        self.last_refresh = Some(Instant::now());
        self.last_error = None;
        self.refresh_diff();

        let trimmed_state = self.state_path_input.trim();
        if trimmed_state.is_empty() {
            self.graph = None;
            self.selected_node_id = None;
            self.ascii_top.clear();
            self.last_status = "No PlanGraph state file selected.".into();
            return;
        }

        let state_path = PathBuf::from(trimmed_state);
        let store = PlanFileStore::new(&state_path);
        match store.load() {
            Ok(Some(graph)) => {
                self.refresh_world_snapshot();
                self.ascii_top = render_plan_dag_ascii(
                    &graph,
                    graph.goal.autonomy_level,
                    self.world_fingerprint.as_deref(),
                );
                let counts = Self::summarize_counts(&graph);
                self.last_status = format!(
                    "Loaded goal '{}' ({}/{} verified, {} waiting HITL)",
                    graph.goal.goal_id, counts.verified, counts.total, counts.waiting_hitl
                );
                // Keep existing selection if still present; otherwise auto-pick the most relevant node.
                let keep_selection = self
                    .selected_node_id
                    .as_ref()
                    .is_some_and(|id| graph.nodes.contains_key(id));
                if !keep_selection {
                    self.selected_node_id = pick_default_selected_node(&graph);
                }
                self.graph = Some(graph);
            }
            Ok(None) => {
                self.graph = None;
                self.selected_node_id = None;
                self.ascii_top.clear();
                self.last_error = Some(format!("No PlanGraph found at '{}'", state_path.display()));
            }
            Err(err) => {
                self.graph = None;
                self.selected_node_id = None;
                self.ascii_top.clear();
                self.last_error = Some(format!("Failed to load PlanGraph: {err}"));
            }
        }
    }

    fn refresh_world_snapshot(&mut self) {
        let trimmed_repo = self.repo_root_input.trim();
        if trimmed_repo.is_empty() {
            self.world_fingerprint = None;
            self.world_revision = None;
            return;
        }
        let repo_path = PathBuf::from(trimmed_repo);
        match inspect_repo_world_json(&repo_path, Vec::new()) {
            Ok(raw) => {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) {
                    self.world_fingerprint = parsed
                        .get("fingerprint")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    self.world_revision = parsed.get("revision").and_then(|v| v.as_u64());
                }
            }
            Err(err) => {
                self.world_fingerprint = None;
                self.world_revision = None;
                self.last_error = Some(format!("WorldState inspect failed: {err}"));
            }
        }
    }

    fn validate_approve_inputs(&mut self) -> Option<(PathBuf, PathBuf, RepoFixOptions)> {
        self.last_error = None;
        if self.hitl_job.is_some() {
            self.last_error =
                Some("A HITL resume job is already running in the background.".into());
            return None;
        }
        let state_trimmed = self.state_path_input.trim();
        let repo_trimmed = self.repo_root_input.trim();
        if state_trimmed.is_empty() {
            self.last_error = Some("Plan state path is required to approve HITL.".into());
            return None;
        }
        if repo_trimmed.is_empty() {
            self.last_error =
                Some("Repository path is required for Approve & Resume (fail-closed).".into());
            return None;
        }
        let state_path = PathBuf::from(state_trimmed);
        let repo_root = PathBuf::from(repo_trimmed);
        let level = self
            .graph
            .as_ref()
            .map(|g| g.goal.autonomy_level)
            .unwrap_or_default();
        let opts = RepoFixOptions {
            level,
            ..Default::default()
        };
        Some((repo_root, state_path, opts))
    }

    fn apply_approve_result(&mut self, node_id: &str, result: Result<PlanRunReport, String>) {
        match result {
            Ok(report) => {
                let outcome_summary = format_outcome(&report.outcome);
                self.push_log(format!(
                    "[APPROVE] node={node_id} -> {outcome_summary} (steps={}, rollbacks={}, replans={})",
                    report.steps_executed, report.rollbacks_performed, report.replans_applied
                ));
                for entry in &report.trace {
                    self.push_log(format!(
                        "  trace {} [{}]: {}",
                        entry.node_id, entry.event, entry.detail
                    ));
                }
                let banner = match &report.outcome {
                    PlanRunOutcome::Completed => (
                        HitlBannerKind::Success,
                        format!("✓ Approved '{node_id}' — Completed (all steps verified)."),
                    ),
                    PlanRunOutcome::PausedForHitl {
                        node_id: next_id,
                        reason,
                    } => (
                        HitlBannerKind::Warning,
                        format!("Approved '{node_id}' — paused at next HITL gate '{next_id}': {reason}"),
                    ),
                    PlanRunOutcome::Halted {
                        node_id: halted_id,
                        reason,
                    } => (
                        HitlBannerKind::Error,
                        format!("! Approved '{node_id}', but execution halted at '{halted_id}': {reason}"),
                    ),
                    PlanRunOutcome::Failed {
                        node_id: failed_id,
                        reason,
                    } => (
                        HitlBannerKind::Error,
                        format!("! Approved '{node_id}', but '{failed_id}' failed: {reason}"),
                    ),
                };
                self.last_trace = report.trace;
                self.reload();
                self.last_status = format!("Approved '{node_id}' -> {outcome_summary}");
                self.last_hitl_banner = Some(banner);
            }
            Err(err) => {
                let msg = format!("Approve '{node_id}' failed: {err}");
                self.push_log(format!("[ERROR] {msg}"));
                self.last_hitl_banner = Some((HitlBannerKind::Error, format!("! {msg}")));
                self.last_error = Some(msg);
            }
        }
    }

    /// Starts Approve & Resume on a background thread so `git push` or resumed
    /// verification commands never block the egui render loop.
    pub(crate) fn start_approve_and_resume_async(&mut self, node_id: &str) -> bool {
        let Some((repo_root, state_path, opts)) = self.validate_approve_inputs() else {
            return false;
        };
        let target_node = node_id.to_string();
        let worker_node = target_node.clone();
        let (tx, rx) = mpsc::channel();

        let spawn_res = std::thread::Builder::new()
            .name("omega-hitl-resume".into())
            .spawn(move || {
                let res = resume_repo_fix_hitl(&repo_root, &state_path, &worker_node, &opts)
                    .map_err(|e| e.to_string());
                let _ = tx.send(res);
            });

        match spawn_res {
            Ok(_) => {
                self.last_hitl_banner = None;
                self.last_status = format!("Approving '{target_node}' & resuming in background…");
                self.push_log(format!(
                    "[HITL] started async approve & resume for {target_node}"
                ));
                self.hitl_job = Some(HitlJobHandle {
                    node_id: target_node,
                    started_at: Instant::now(),
                    rx,
                });
                true
            }
            Err(err) => {
                self.last_error = Some(format!("Failed to spawn HITL resume worker: {err}"));
                false
            }
        }
    }

    /// Non-blocking poll of any active background Approve & Resume worker.
    /// Returns `true` when a job finished during this tick.
    pub(crate) fn poll_hitl_job(&mut self) -> bool {
        let Some(ref handle) = self.hitl_job else {
            return false;
        };
        match handle.rx.try_recv() {
            Ok(result) => {
                let node_id = self.hitl_job.take().map(|h| h.node_id).unwrap_or_default();
                self.apply_approve_result(&node_id, result);
                true
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => {
                let node_id = self.hitl_job.take().map(|h| h.node_id).unwrap_or_default();
                self.apply_approve_result(
                    &node_id,
                    Err("HITL background worker exited unexpectedly".into()),
                );
                true
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn approve_and_resume_node(&mut self, node_id: &str) {
        let Some((repo_root, state_path, opts)) = self.validate_approve_inputs() else {
            return;
        };
        let res = resume_repo_fix_hitl(&repo_root, &state_path, node_id, &opts)
            .map_err(|e| e.to_string());
        self.apply_approve_result(node_id, res);
    }

    pub(crate) fn deny_hitl_node(&mut self, node_id: &str) {
        self.last_error = None;
        if self.hitl_job.is_some() {
            self.last_error = Some("Wait for the active HITL job to finish before denying.".into());
            return;
        }
        let state_trimmed = self.state_path_input.trim();
        if state_trimmed.is_empty() {
            self.last_error = Some("Plan state path is required to deny HITL.".into());
            return;
        }
        let state_path = PathBuf::from(state_trimmed);
        let reason = if self.deny_reason.trim().is_empty() {
            "denied via omega-dashboard"
        } else {
            self.deny_reason.trim()
        };

        match deny_repo_fix_hitl(&state_path, node_id, reason) {
            Ok(report) => {
                let outcome_summary = format_outcome(&report.outcome);
                self.push_log(format!("[DENY] node={node_id} -> {outcome_summary}"));
                self.last_trace = report.trace;
                self.reload();
                self.last_status = format!("Denied '{node_id}' (fail-closed)");
                self.last_hitl_banner = Some((
                    HitlBannerKind::Warning,
                    format!("× Denied '{node_id}' (fail-closed) — downstream nodes frozen."),
                ));
            }
            Err(err) => {
                let msg = format!("Deny '{node_id}' failed: {err}");
                self.push_log(format!("[ERROR] {msg}"));
                self.last_hitl_banner = Some((HitlBannerKind::Error, format!("! {msg}")));
                self.last_error = Some(msg);
            }
        }
    }

    fn push_log(&mut self, line: String) {
        self.activity_log.push(line);
        if self.activity_log.len() > 200 {
            let excess = self.activity_log.len() - 200;
            self.activity_log.drain(0..excess);
        }
    }
}
