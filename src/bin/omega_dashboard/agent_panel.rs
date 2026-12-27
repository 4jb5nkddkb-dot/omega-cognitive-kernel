//! `v6` Bounded Autonomous Agent operator panel for `omega-dashboard`.
//!
//! Connects the desktop GUI directly to `omega-cognitive-agent` (`PlanFileStore`,
//! `PlanGraph`, `WorldState` perception, and fail-closed HITL `resume_repo_fix_hitl` /
//! `deny_repo_fix_hitl`) with a split PlanGraph DAG + embedded colored `git diff`
//! reviewer, full node detail inspector, and non-blocking background Approve & Resume.

use crate::diff_view::{self, RepoDiffSnapshot};
use crate::theme;
use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke};
use omega_cognitive_kernel::agent::{
    deny_repo_fix_hitl, inspect_repo_world_json, render_plan_dag_ascii, resume_repo_fix_hitl,
    ActionRiskTier, PlanExecutionTraceEntry, PlanFileStore, PlanGraph, PlanNode, PlanNodeStatus,
    PlanRunOutcome, PlanRunReport, PlanStore, RepoFixOptions,
};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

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
                self.last_trace = report.trace;
                self.last_status = format!("Approved '{node_id}' -> {outcome_summary}");
                self.reload();
            }
            Err(err) => {
                let msg = format!("Approve '{node_id}' failed: {err}");
                self.push_log(format!("[ERROR] {msg}"));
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
                self.last_status = format!("Denied '{node_id}' (fail-closed)");
                self.reload();
            }
            Err(err) => {
                let msg = format!("Deny '{node_id}' failed: {err}");
                self.push_log(format!("[ERROR] {msg}"));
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

    pub(crate) fn ui(&mut self, ui: &mut egui::Ui) -> (Option<String>, Option<String>) {
        self.poll_hitl_job();
        if self.is_hitl_running() {
            ui.ctx().request_repaint_after(Duration::from_millis(120));
        }

        if self.auto_refresh && !self.is_hitl_running() && !self.state_path_input.trim().is_empty()
        {
            let should_poll = self
                .last_refresh
                .map(|t| t.elapsed() >= Duration::from_secs(2))
                .unwrap_or(true);
            if should_poll {
                self.reload();
            }
            ui.ctx().request_repaint_after(Duration::from_secs(2));
        }

        theme::section_header(
            ui,
            "Plan & HITL Review",
            "Audit PlanGraph DAG nodes, review live colored Git diffs, and approve or deny fail-closed HITL checkpoints.",
        );

        // Compact path selector card.
        theme::card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Plan state")
                        .size(12.0)
                        .color(theme::TEXT_MUTED),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.state_path_input)
                        .desired_width(360.0)
                        .hint_text("/path/to/plan_state.json"),
                );
                if ui.button("Open state…").clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .set_title("Open v6 PlanGraph state JSON")
                        .add_filter("JSON", &["json"])
                        .pick_file()
                    {
                        self.state_path_input = path.display().to_string();
                        self.reload();
                    }
                }
                if ui
                    .add_enabled(!self.is_hitl_running(), egui::Button::new("↻ Refresh"))
                    .clicked()
                {
                    self.reload();
                }
                ui.checkbox(&mut self.auto_refresh, "Auto (2s)");
            });

            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Git repo  ")
                        .size(12.0)
                        .color(theme::TEXT_MUTED),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.repo_root_input)
                        .desired_width(360.0)
                        .hint_text("/path/to/git-repo (required for Diff, WorldState & Approve)"),
                );
                if ui.button("Select repo…").clicked() {
                    if let Some(dir) = rfd::FileDialog::new()
                        .set_title("Select target Git repository")
                        .pick_folder()
                    {
                        self.repo_root_input = dir.display().to_string();
                        if !self.state_path_input.trim().is_empty() {
                            self.reload();
                        } else {
                            self.refresh_diff();
                        }
                    }
                }
            });
        });

        ui.add_space(8.0);
        if let Some(ref err) = self.last_error {
            egui::Frame::NONE
                .fill(Color32::from_rgb(56, 22, 26))
                .stroke(Stroke::new(1.0, theme::ACCENT_RED))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.colored_label(theme::ACCENT_RED, format!("Error: {err}"));
                });
            ui.add_space(8.0);
        }

        // Active background HITL job banner.
        if let Some(ref job) = self.hitl_job {
            let elapsed = job.started_at.elapsed().as_secs_f32();
            egui::Frame::NONE
                .fill(Color32::from_rgb(20, 36, 56))
                .stroke(Stroke::new(1.0, theme::ACCENT_CYAN))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            RichText::new(format!(
                                "Approving '{}' & resuming execution in background ({elapsed:.1}s)…",
                                job.node_id
                            ))
                            .strong()
                            .color(theme::ACCENT_CYAN),
                        );
                    });
                });
            ui.add_space(8.0);
        }

        // HITL approval action banner when any node is paused in WaitingApproval.
        let pending_hitl = self.waiting_hitl_nodes();
        let mut approve_target: Option<String> = None;
        let mut deny_target: Option<String> = None;
        let mut inspect_target: Option<String> = None;
        let busy = self.is_hitl_running();

        if !pending_hitl.is_empty() {
            egui::Frame::NONE
                .fill(Color32::from_rgb(50, 34, 16))
                .stroke(Stroke::new(1.0, theme::ACCENT_AMBER))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "⚠ HITL Approval Required ({} node waiting — fail-closed)",
                                pending_hitl.len()
                            ))
                            .strong()
                            .color(theme::ACCENT_AMBER),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if !self.diff_snapshot.files.is_empty() {
                                theme::pill_badge(
                                    ui,
                                    &format!(
                                        "{} changed file(s)  +{} / -{}",
                                        self.diff_snapshot.files.len(),
                                        self.diff_snapshot.total_additions,
                                        self.diff_snapshot.total_deletions
                                    ),
                                    theme::ACCENT_GREEN,
                                    Color32::from_rgb(18, 42, 28),
                                );
                            }
                        });
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Deny reason:")
                                .size(12.0)
                                .color(theme::TEXT_MUTED),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut self.deny_reason)
                                .desired_width(300.0)
                                .hint_text("optional operator note recorded on denial"),
                        );
                    });
                    ui.add_space(4.0);
                    for (node_id, intent) in &pending_hitl {
                        ui.horizontal_wrapped(|ui| {
                            ui.monospace(
                                RichText::new(node_id)
                                    .strong()
                                    .color(Color32::from_rgb(255, 190, 120)),
                            );
                            if ui
                                .add_enabled(
                                    !busy,
                                    egui::Button::new(
                                        RichText::new("✓ Approve & Resume")
                                            .strong()
                                            .color(Color32::from_rgb(15, 25, 18)),
                                    )
                                    .fill(theme::ACCENT_GREEN),
                                )
                                .clicked()
                            {
                                approve_target = Some(node_id.clone());
                            }
                            if ui
                                .add_enabled(
                                    !busy,
                                    egui::Button::new(
                                        RichText::new("✕ Deny (Fail-Closed)")
                                            .color(theme::ACCENT_RED),
                                    ),
                                )
                                .clicked()
                            {
                                deny_target = Some(node_id.clone());
                            }
                            if ui.small_button("Inspect node").clicked() {
                                inspect_target = Some(node_id.clone());
                            }
                            ui.label(
                                RichText::new(truncate_preview(intent, 84))
                                    .size(11.5)
                                    .color(theme::TEXT_MUTED),
                            );
                        });
                    }
                });
            ui.add_space(8.0);
        }

        if let Some(node_id) = inspect_target {
            self.selected_node_id = Some(node_id);
            self.inspector_tab = InspectorTab::NodeDetails;
        }
        if let Some(node_id) = approve_target {
            self.start_approve_and_resume_async(&node_id);
        } else if let Some(node_id) = deny_target {
            self.deny_hitl_node(&node_id);
        }

        // KPI metrics strip.
        if let Some(ref graph) = self.graph {
            let counts = Self::summarize_counts(graph);
            ui.horizontal_wrapped(|ui| {
                theme::metric_card(
                    ui,
                    "Autonomy",
                    graph.goal.autonomy_level.as_str(),
                    theme::ACCENT_BLUE,
                );
                theme::metric_card(
                    ui,
                    "Verified Steps",
                    &format!("{}/{}", counts.verified, counts.total),
                    theme::ACCENT_GREEN,
                );
                theme::metric_card(
                    ui,
                    "Waiting HITL",
                    &counts.waiting_hitl.to_string(),
                    if counts.waiting_hitl > 0 {
                        theme::ACCENT_AMBER
                    } else {
                        theme::TEXT_MUTED
                    },
                );
                theme::metric_card(
                    ui,
                    "Replans",
                    &format!("{}/{}", graph.replans_used, graph.goal.max_replans),
                    theme::ACCENT_PURPLE,
                );
                if let Some(ref fp) = self.world_fingerprint {
                    let short = fp.get(..10).unwrap_or(fp);
                    let rev = self.world_revision.unwrap_or(0);
                    theme::metric_card(ui, &format!("World r{rev}"), short, theme::ACCENT_CYAN);
                }
            });
            ui.add_space(8.0);
        }

        // Main two-column split: Left = PlanGraph DAG list, Right = Diff / Node Inspector / Log.
        let avail_w = ui.available_width();
        let avail_h = ui.available_height().max(320.0);
        let left_w = (avail_w * 0.40).clamp(290.0, 440.0);
        let right_w = (avail_w - left_w - 10.0).max(320.0);
        let mut jump_to_node: Option<String> = None;
        let mut refresh_diff_requested = false;

        ui.horizontal_top(|ui| {
            // LEFT PANE: PlanGraph DAG nodes
            ui.allocate_ui_with_layout(
                egui::vec2(left_w, avail_h),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    theme::card_frame().show(ui, |ui| {
                        ui.set_min_height(avail_h - 32.0);
                        ui.set_width(left_w - 30.0);

                        if let Some(ref graph) = self.graph {
                            ui.label(
                                RichText::new(format!("PlanGraph · {}", graph.goal.goal_id))
                                    .strong()
                                    .size(14.5)
                                    .color(theme::TEXT_PRIMARY),
                            );
                            ui.label(
                                RichText::new(&graph.goal.objective)
                                    .size(12.0)
                                    .color(theme::TEXT_MUTED),
                            );
                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(4.0);

                            let ordered_ids = graph
                                .validate()
                                .unwrap_or_else(|_| graph.nodes.keys().cloned().collect());

                            egui::ScrollArea::vertical()
                                .id_salt("agent_v6_dag_nodes_v2")
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    for node_id in ordered_ids {
                                        let Some(node) = graph.nodes.get(&node_id) else {
                                            continue;
                                        };
                                        let is_selected = self.selected_node_id.as_deref()
                                            == Some(node_id.as_str());
                                        if render_dag_node_card(ui, node, is_selected) {
                                            jump_to_node = Some(node_id.clone());
                                        }
                                        ui.add_space(5.0);
                                    }
                                });
                        } else {
                            ui.label(
                                RichText::new("PlanGraph DAG")
                                    .strong()
                                    .size(14.5)
                                    .color(theme::TEXT_PRIMARY),
                            );
                            ui.add_space(6.0);
                            ui.label(RichText::new(&self.last_status).color(theme::TEXT_MUTED));
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(
                                    "Launch a task from Agent Studio or open a `plan_state.json` file above.",
                                )
                                .small()
                                .color(theme::TEXT_MUTED),
                            );
                        }
                    });
                },
            );

            ui.add_space(2.0);

            // RIGHT PANE: Tabbed Diff Reviewer / Node Inspector / Log & ASCII
            ui.allocate_ui_with_layout(
                egui::vec2(right_w, avail_h),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    theme::card_frame().show(ui, |ui| {
                        ui.set_min_height(avail_h - 32.0);
                        ui.set_width(right_w - 30.0);

                        let diff_tab_label = if self.diff_snapshot.files.is_empty() {
                            "Git Diff".to_string()
                        } else {
                            format!("Git Diff ({})", self.diff_snapshot.files.len())
                        };
                        let node_tab_label = match self.selected_node_id {
                            Some(ref id) => format!("Node: {}", truncate_preview(id, 18)),
                            None => "Node Inspector".into(),
                        };
                        let log_tab_label = format!("Log & ASCII ({})", self.activity_log.len());

                        ui.horizontal(|ui| {
                            ui.selectable_value(
                                &mut self.inspector_tab,
                                InspectorTab::DiffReview,
                                RichText::new(diff_tab_label).strong(),
                            );
                            ui.selectable_value(
                                &mut self.inspector_tab,
                                InspectorTab::NodeDetails,
                                RichText::new(node_tab_label).strong(),
                            );
                            ui.selectable_value(
                                &mut self.inspector_tab,
                                InspectorTab::LogAndAscii,
                                RichText::new(log_tab_label).strong(),
                            );
                        });
                        ui.separator();
                        ui.add_space(4.0);

                        match self.inspector_tab {
                            InspectorTab::DiffReview => {
                                if self.repo_root_input.trim().is_empty() {
                                    ui.label(
                                        RichText::new(
                                            "Select a Git repository path above to inspect live colored diffs.",
                                        )
                                        .color(theme::TEXT_MUTED),
                                    );
                                } else if diff_view::render_diff_viewer(
                                    ui,
                                    &self.diff_snapshot,
                                    &mut self.selected_diff_file,
                                ) {
                                    refresh_diff_requested = true;
                                }
                            }
                            InspectorTab::NodeDetails => {
                                let selected_node = self.graph.as_ref().and_then(|g| {
                                    self.selected_node_id
                                        .as_ref()
                                        .and_then(|id| g.nodes.get(id))
                                });
                                if let Some(node) = selected_node {
                                    if let Some(dep_jump) = render_node_inspector(
                                        ui,
                                        node,
                                        &self.last_trace,
                                    ) {
                                        jump_to_node = Some(dep_jump);
                                    }
                                } else {
                                    ui.label(
                                        RichText::new(
                                            "Click any step in the PlanGraph DAG on the left to inspect its full intent, postcondition, risk tier, and checkpoint.",
                                        )
                                        .color(theme::TEXT_MUTED),
                                    );
                                }
                            }
                            InspectorTab::LogAndAscii => {
                                render_log_and_ascii_tab(ui, &self.activity_log, &self.ascii_top);
                            }
                        }
                    });
                },
            );
        });

        if let Some(node_id) = jump_to_node {
            self.selected_node_id = Some(node_id);
            self.inspector_tab = InspectorTab::NodeDetails;
        }
        if refresh_diff_requested {
            self.refresh_diff();
        }

        (Some(self.last_status.clone()), self.last_error.clone())
    }
}

fn pick_default_selected_node(graph: &PlanGraph) -> Option<String> {
    let ordered = graph
        .validate()
        .unwrap_or_else(|_| graph.nodes.keys().cloned().collect());
    for target_status in [
        PlanNodeStatus::WaitingApproval,
        PlanNodeStatus::Failed,
        PlanNodeStatus::Running,
        PlanNodeStatus::BlockedByUpstream,
    ] {
        if let Some(id) = ordered.iter().find(|id| {
            graph
                .nodes
                .get(*id)
                .is_some_and(|n| n.status == target_status)
        }) {
            return Some(id.clone());
        }
    }
    ordered.into_iter().next()
}

fn render_dag_node_card(ui: &mut egui::Ui, node: &PlanNode, selected: bool) -> bool {
    let (badge, badge_color) = status_badge(node.status);
    let (risk, risk_color) = risk_badge(node.risk_tier);

    let (fill, stroke) = if selected {
        (
            Color32::from_rgb(30, 44, 72),
            Stroke::new(1.5, theme::ACCENT_BLUE),
        )
    } else if node.status == PlanNodeStatus::WaitingApproval {
        (
            Color32::from_rgb(44, 33, 18),
            Stroke::new(1.0, theme::ACCENT_AMBER.linear_multiply(0.75)),
        )
    } else {
        (theme::BG_CARD_ALT, Stroke::new(1.0, theme::BORDER_SUBTLE))
    };

    let resp = egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.monospace(RichText::new(badge).size(11.0).strong().color(badge_color));
                ui.monospace(
                    RichText::new(&node.node_id)
                        .size(12.5)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                );
                ui.monospace(
                    RichText::new(format!("[{risk}]"))
                        .size(10.5)
                        .color(risk_color),
                );
                if node.attempts > 0 {
                    ui.label(
                        RichText::new(format!("att={}", node.attempts))
                            .size(10.5)
                            .color(theme::TEXT_MUTED),
                    );
                }
            });
            ui.label(
                RichText::new(truncate_preview(&node.intent, 86))
                    .size(11.5)
                    .color(theme::TEXT_MUTED),
            );
            if !node.depends_on.is_empty() || node.rollback_checkpoint_id.is_some() {
                ui.horizontal_wrapped(|ui| {
                    if !node.depends_on.is_empty() {
                        ui.label(
                            RichText::new(format!("deps: {}", node.depends_on.join(", ")))
                                .size(10.5)
                                .color(theme::TEXT_MUTED),
                        );
                    }
                    if let Some(ckpt) = node.rollback_checkpoint_id {
                        ui.label(
                            RichText::new(format!("ckpt: {}", &ckpt.to_string()[..8]))
                                .size(10.5)
                                .color(theme::ACCENT_CYAN),
                        );
                    }
                });
            }
        })
        .response;

    resp.interact(egui::Sense::click()).clicked()
}

fn render_node_inspector(
    ui: &mut egui::Ui,
    node: &PlanNode,
    trace: &[PlanExecutionTraceEntry],
) -> Option<String> {
    let mut dep_jump: Option<String> = None;
    let (badge, badge_color) = status_badge(node.status);
    let (risk, risk_color) = risk_badge(node.risk_tier);

    egui::ScrollArea::vertical()
        .id_salt("agent_v6_node_inspector_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.monospace(
                    RichText::new(&node.node_id)
                        .size(15.5)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                );
                theme::pill_badge(ui, badge, badge_color, Color32::from_rgb(22, 28, 40));
                theme::pill_badge(ui, risk, risk_color, Color32::from_rgb(28, 24, 34));
                theme::pill_badge(
                    ui,
                    &format!("attempts: {}", node.attempts),
                    theme::TEXT_MUTED,
                    theme::BG_CARD_ALT,
                );
            });
            ui.add_space(8.0);

            // Dependencies (clickable chips to jump upstream).
            ui.label(
                RichText::new("Upstream dependencies")
                    .size(11.5)
                    .strong()
                    .color(theme::TEXT_MUTED),
            );
            if node.depends_on.is_empty() {
                ui.label(
                    RichText::new("None (root step)")
                        .small()
                        .color(theme::TEXT_MUTED),
                );
            } else {
                ui.horizontal_wrapped(|ui| {
                    for dep in &node.depends_on {
                        if ui.small_button(format!("↳ {dep}")).clicked() {
                            dep_jump = Some(dep.clone());
                        }
                    }
                });
            }
            ui.add_space(6.0);

            // Expected postcondition.
            ui.label(
                RichText::new("Expected postcondition")
                    .size(11.5)
                    .strong()
                    .color(theme::TEXT_MUTED),
            );
            egui::Frame::NONE
                .fill(theme::BG_CARD_ALT)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.monospace(
                        RichText::new(&node.expected_postcondition)
                            .size(11.5)
                            .color(theme::TEXT_PRIMARY),
                    );
                });
            ui.add_space(6.0);

            // Rollback checkpoint & mutation contract.
            if let Some(ckpt) = node.rollback_checkpoint_id {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Rollback checkpoint:")
                            .size(11.5)
                            .strong()
                            .color(theme::TEXT_MUTED),
                    );
                    ui.monospace(RichText::new(ckpt.to_string()).color(theme::ACCENT_CYAN));
                });
                ui.add_space(4.0);
            }

            if !node.allowed_mutated_keys.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "Allowed WorldState mutated keys: {}",
                        node.allowed_mutated_keys.join(", ")
                    ))
                    .size(11.5)
                    .color(theme::TEXT_MUTED),
                );
                ui.add_space(4.0);
            }

            if let Some(ref predicate) = node.expected_state_predicate {
                ui.label(
                    RichText::new("Expected StatePredicate")
                        .size(11.5)
                        .strong()
                        .color(theme::TEXT_MUTED),
                );
                let pred_json = serde_json::to_string_pretty(predicate)
                    .unwrap_or_else(|_| format!("{predicate:?}"));
                egui::Frame::NONE
                    .fill(Color32::from_rgb(14, 18, 26))
                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.monospace(
                            RichText::new(pred_json)
                                .size(11.0)
                                .color(theme::ACCENT_CYAN),
                        );
                    });
                ui.add_space(6.0);
            }

            // Full intent payload (pretty-printed if JSON).
            ui.label(
                RichText::new("Action intent payload")
                    .size(11.5)
                    .strong()
                    .color(theme::TEXT_MUTED),
            );
            let formatted_intent = format_node_intent_pretty(&node.intent);
            egui::Frame::NONE
                .fill(Color32::from_rgb(14, 18, 26))
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.monospace(
                        RichText::new(formatted_intent)
                            .size(11.5)
                            .color(theme::TEXT_PRIMARY),
                    );
                });

            // Node-specific trace events from the most recent resume/run.
            let node_events: Vec<&PlanExecutionTraceEntry> = trace
                .iter()
                .filter(|entry| entry.node_id == node.node_id)
                .collect();
            if !node_events.is_empty() {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!("Recent trace events ({})", node_events.len()))
                        .size(11.5)
                        .strong()
                        .color(theme::TEXT_MUTED),
                );
                for ev in node_events {
                    ui.monospace(
                        RichText::new(format!("[{}] {}", ev.event, ev.detail))
                            .size(11.0)
                            .color(theme::ACCENT_BLUE),
                    );
                }
            }
        });

    dep_jump
}

fn render_log_and_ascii_tab(ui: &mut egui::Ui, activity_log: &[String], ascii_top: &str) {
    egui::ScrollArea::vertical()
        .id_salt("agent_v6_log_and_ascii_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.label(
                RichText::new("Recent HITL & execution log")
                    .size(12.5)
                    .strong()
                    .color(theme::TEXT_PRIMARY),
            );
            ui.add_space(4.0);
            if activity_log.is_empty() {
                ui.label(
                    RichText::new("No HITL actions logged in this session yet.")
                        .small()
                        .color(theme::TEXT_MUTED),
                );
            } else {
                egui::Frame::NONE
                    .fill(Color32::from_rgb(14, 18, 26))
                    .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        for line in activity_log.iter().rev() {
                            let color = if line.starts_with("[ERROR]") || line.starts_with("[DENY]")
                            {
                                theme::ACCENT_RED
                            } else if line.starts_with("[APPROVE]") {
                                theme::ACCENT_GREEN
                            } else {
                                theme::TEXT_PRIMARY
                            };
                            ui.monospace(RichText::new(line).size(11.0).color(color));
                        }
                    });
            }

            if !ascii_top.is_empty() {
                ui.add_space(10.0);
                egui::CollapsingHeader::new("ASCII `omega-agent top` snapshot")
                    .default_open(true)
                    .show(ui, |ui| {
                        egui::Frame::NONE
                            .fill(Color32::from_rgb(14, 18, 26))
                            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::same(8))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.monospace(
                                    RichText::new(ascii_top)
                                        .size(11.0)
                                        .color(theme::TEXT_PRIMARY),
                                );
                            });
                    });
            }
        });
}

pub(crate) fn format_node_intent_pretty(intent: &str) -> String {
    let trimmed = intent.trim();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            if let Ok(pretty) = serde_json::to_string_pretty(&val) {
                return pretty;
            }
        }
    }
    intent.to_string()
}

fn status_badge(status: PlanNodeStatus) -> (&'static str, Color32) {
    match status {
        PlanNodeStatus::Verified => ("[OK]", theme::ACCENT_GREEN),
        PlanNodeStatus::WaitingApproval => ("[WAIT-HITL]", theme::ACCENT_AMBER),
        PlanNodeStatus::Approved => ("[APPROVED]", theme::ACCENT_BLUE),
        PlanNodeStatus::Ready => ("[READY]", Color32::from_rgb(160, 200, 255)),
        PlanNodeStatus::Running => ("[RUN]", theme::ACCENT_CYAN),
        PlanNodeStatus::Failed => ("[FAIL]", theme::ACCENT_RED),
        PlanNodeStatus::BlockedByUpstream => ("[BLOCKED]", Color32::from_rgb(255, 140, 120)),
        PlanNodeStatus::Replanned => ("[REPLANNED]", theme::ACCENT_PURPLE),
        PlanNodeStatus::Pending => ("[PEND]", theme::TEXT_MUTED),
        _ => ("[OTHER]", theme::TEXT_MUTED),
    }
}

fn risk_badge(tier: ActionRiskTier) -> (&'static str, Color32) {
    match tier {
        ActionRiskTier::Read => ("read", theme::ACCENT_BLUE),
        ActionRiskTier::ClickSafe => ("click_safe", theme::ACCENT_CYAN),
        ActionRiskTier::ReversibleWrite => ("reversible_write", theme::ACCENT_AMBER),
        ActionRiskTier::Destructive => ("destructive", theme::ACCENT_RED),
        _ => ("unknown", theme::ACCENT_AMBER),
    }
}

fn format_outcome(outcome: &PlanRunOutcome) -> String {
    match outcome {
        PlanRunOutcome::Completed => "completed".into(),
        PlanRunOutcome::PausedForHitl { node_id, reason } => {
            format!("paused_for_hitl({node_id}): {reason}")
        }
        PlanRunOutcome::Halted { node_id, reason } => format!("halted({node_id}): {reason}"),
        PlanRunOutcome::Failed { node_id, reason } => format!("failed({node_id}): {reason}"),
    }
}

fn truncate_preview(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use omega_cognitive_kernel::agent::{build_repo_bugfix_plan, run_repo_fix_plan_with_options};
    use std::fs;
    use std::path::Path;
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn git_ok(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .expect("spawn git");
        assert!(status.success(), "git {args:?} failed");
    }

    fn setup_paused_hitl_fixture(prefix: &str) -> (PathBuf, PathBuf, PathBuf) {
        let tmp = make_temp_dir(prefix);
        let repo = tmp.join("repo");
        let bare_remote = tmp.join("remote.git");
        fs::create_dir_all(&repo).expect("create repo");
        fs::create_dir_all(&bare_remote).expect("create bare remote");
        fs::write(repo.join(".gitignore"), "__pycache__/\n*.pyc\n").expect("gitignore");
        fs::write(repo.join("calc.py"), "def add_one(x):\n    return x + 2\n").expect("calc.py");
        fs::write(
            repo.join("test_calc.py"),
            "import unittest\nfrom calc import add_one\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add_one(3), 4)\n\nif __name__ == '__main__':\n    unittest.main()\n",
        )
        .expect("test_calc.py");

        git_ok(&bare_remote, &["init", "--bare", "-q"]);
        git_ok(&repo, &["init", "-q"]);
        git_ok(&repo, &["config", "user.email", "gui@example.com"]);
        git_ok(&repo, &["config", "user.name", "Omega GUI Test"]);
        git_ok(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                bare_remote.to_str().expect("utf8 remote"),
            ],
        );
        git_ok(&repo, &["add", "."]);
        git_ok(&repo, &["commit", "-q", "-m", "initial"]);

        let plan = build_repo_bugfix_plan(
            "gui-hitl-test",
            "Fix add_one off-by-one",
            "calc.py",
            "return x + 2",
            "return x + 1",
            vec![
                "python3".into(),
                "-B".into(),
                "-m".into(),
                "unittest".into(),
                "test_calc.py".into(),
            ],
            0,
        )
        .expect("build plan");

        let plan_path = tmp.join("plan.json");
        let state_path = tmp.join("state.json");
        fs::write(&plan_path, serde_json::to_string_pretty(&plan).unwrap()).expect("write plan");

        let report = run_repo_fix_plan_with_options(
            &repo,
            &plan_path,
            &state_path,
            &RepoFixOptions::default(),
        )
        .expect("run plan until HITL pause");
        assert!(matches!(
            report.outcome,
            PlanRunOutcome::PausedForHitl { ref node_id, .. } if node_id == "git_push"
        ));

        (tmp, repo, state_path)
    }

    #[test]
    fn agent_panel_loads_paused_plan_and_denies_hitl_fail_closed() {
        let (tmp, repo, state_path) = setup_paused_hitl_fixture("omega-gui-deny");
        let mut panel = AgentPanelState {
            state_path_input: state_path.display().to_string(),
            repo_root_input: repo.display().to_string(),
            deny_reason: "push blocked in operator review".into(),
            ..Default::default()
        };

        panel.reload();
        assert!(panel.last_error.is_none());
        let graph = panel.graph.as_ref().expect("loaded graph");
        let counts = AgentPanelState::summarize_counts(graph);
        assert_eq!(counts.waiting_hitl, 1);
        assert!(panel.world_fingerprint.is_some());
        assert_eq!(panel.waiting_hitl_nodes()[0].0, "git_push");
        // Auto-selects the WaitingApproval node and collects live git diff for calc.py.
        assert_eq!(panel.selected_node_id.as_deref(), Some("git_push"));
        assert!(panel
            .diff_snapshot
            .files
            .iter()
            .any(|f| f.path == "calc.py"));

        panel.deny_hitl_node("git_push");
        assert!(panel.last_error.is_none());
        assert!(panel.waiting_hitl_nodes().is_empty());
        let updated = panel.graph.as_ref().expect("reloaded graph");
        assert_eq!(updated.nodes["git_push"].status, PlanNodeStatus::Failed);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn agent_panel_approves_hitl_and_fails_closed_without_repo_path() {
        let (tmp, repo, state_path) = setup_paused_hitl_fixture("omega-gui-approve");
        let mut panel = AgentPanelState {
            state_path_input: state_path.display().to_string(),
            repo_root_input: String::new(),
            ..Default::default()
        };

        panel.reload();
        assert_eq!(panel.waiting_hitl_nodes().len(), 1);

        // Missing repo path must fail closed without mutating the waiting node.
        panel.approve_and_resume_node("git_push");
        assert!(panel
            .last_error
            .as_deref()
            .unwrap_or_default()
            .contains("Repository path is required"));
        assert_eq!(panel.waiting_hitl_nodes().len(), 1);

        // Commit patched file locally, then approve with valid repo path -> pushes cleanly!
        git_ok(&repo, &["add", "calc.py"]);
        git_ok(&repo, &["commit", "-q", "-m", "apply verified fix"]);
        panel.repo_root_input = repo.display().to_string();
        panel.approve_and_resume_node("git_push");
        assert!(
            panel.last_error.is_none(),
            "unexpected error: {:?}",
            panel.last_error
        );
        assert!(panel.waiting_hitl_nodes().is_empty());
        let updated = panel.graph.as_ref().expect("reloaded graph");
        assert_eq!(updated.nodes["git_push"].status, PlanNodeStatus::Verified);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn agent_panel_async_hitl_worker_resumes_without_blocking_and_formats_intent() {
        let (tmp, repo, state_path) = setup_paused_hitl_fixture("omega-gui-async-hitl");
        git_ok(&repo, &["add", "calc.py"]);
        git_ok(&repo, &["commit", "-q", "-m", "apply verified fix"]);

        let mut panel = AgentPanelState {
            state_path_input: state_path.display().to_string(),
            repo_root_input: repo.display().to_string(),
            ..Default::default()
        };
        panel.reload();
        assert_eq!(panel.waiting_hitl_count(), 1);
        assert!(panel.start_approve_and_resume_async("git_push"));
        assert!(panel.is_hitl_running());
        // Concurrent second approval must fail closed while busy.
        assert!(!panel.start_approve_and_resume_async("git_push"));

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut finished = false;
        while Instant::now() < deadline {
            if panel.poll_hitl_job() {
                finished = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(finished, "async HITL worker did not complete within 10s");
        assert!(!panel.is_hitl_running());
        assert!(
            panel.last_error.is_none(),
            "unexpected async error: {:?}",
            panel.last_error
        );
        assert_eq!(panel.waiting_hitl_count(), 0);
        assert_eq!(
            panel.graph.as_ref().unwrap().nodes["git_push"].status,
            PlanNodeStatus::Verified
        );

        let pretty = format_node_intent_pretty(r#"{"kind":"git_push","remote":"origin"}"#);
        assert!(pretty.contains('\n'));
        assert!(pretty.contains("\"kind\": \"git_push\""));
        assert_eq!(format_node_intent_pretty("plain intent"), "plain intent");

        let _ = fs::remove_dir_all(&tmp);
    }
}
