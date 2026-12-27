//! `v6` Bounded Autonomous Agent operator panel for `omega-dashboard`.
//!
//! Connects the desktop GUI directly to `omega-cognitive-agent` (`PlanFileStore`,
//! `PlanGraph`, `WorldState` perception, and fail-closed HITL `resume_repo_fix_hitl` /
//! `deny_repo_fix_hitl`) so operators can inspect durable DAG progress and approve or
//! deny destructive actions (`git_push`, etc.) with one click.

use eframe::egui::{self, Color32, RichText};
use omega_cognitive_kernel::agent::{
    deny_repo_fix_hitl, inspect_repo_world_json, render_plan_dag_ascii, resume_repo_fix_hitl,
    ActionRiskTier, PlanFileStore, PlanGraph, PlanNodeStatus, PlanRunOutcome, PlanStore,
    RepoFixOptions,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PlanStatusCounts {
    pub total: usize,
    pub verified: usize,
    pub waiting_hitl: usize,
    pub failed: usize,
    pub pending_or_ready: usize,
}

pub(crate) struct AgentPanelState {
    pub state_path_input: String,
    pub repo_root_input: String,
    pub deny_reason: String,
    pub auto_refresh: bool,
    pub last_refresh: Option<Instant>,
    pub graph: Option<PlanGraph>,
    pub world_fingerprint: Option<String>,
    pub world_revision: Option<u64>,
    pub ascii_top: String,
    pub activity_log: Vec<String>,
    pub last_error: Option<String>,
    pub last_status: String,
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
            world_fingerprint: None,
            world_revision: None,
            ascii_top: String::new(),
            activity_log: Vec::new(),
            last_error: None,
            last_status: "Select a v6 PlanGraph state JSON file to inspect.".into(),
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

    pub(crate) fn sync_from_studio_run(
        &mut self,
        repo_root: &std::path::Path,
        state_path: &std::path::Path,
    ) {
        self.repo_root_input = repo_root.display().to_string();
        self.state_path_input = state_path.display().to_string();
        self.reload();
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

    pub(crate) fn reload(&mut self) {
        self.last_refresh = Some(Instant::now());
        self.last_error = None;
        let trimmed_state = self.state_path_input.trim();
        if trimmed_state.is_empty() {
            self.graph = None;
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
                self.graph = Some(graph);
            }
            Ok(None) => {
                self.graph = None;
                self.ascii_top.clear();
                self.last_error = Some(format!("No PlanGraph found at '{}'", state_path.display()));
            }
            Err(err) => {
                self.graph = None;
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

    pub(crate) fn approve_and_resume_node(&mut self, node_id: &str) {
        self.last_error = None;
        let state_trimmed = self.state_path_input.trim();
        let repo_trimmed = self.repo_root_input.trim();
        if state_trimmed.is_empty() {
            self.last_error = Some("Plan state path is required to approve HITL.".into());
            return;
        }
        if repo_trimmed.is_empty() {
            self.last_error =
                Some("Repository path is required for Approve & Resume (fail-closed).".into());
            return;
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

        match resume_repo_fix_hitl(&repo_root, &state_path, node_id, &opts) {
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

    pub(crate) fn deny_hitl_node(&mut self, node_id: &str) {
        self.last_error = None;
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
        if self.auto_refresh && !self.state_path_input.trim().is_empty() {
            let should_poll = self
                .last_refresh
                .map(|t| t.elapsed() >= Duration::from_secs(2))
                .unwrap_or(true);
            if should_poll {
                self.reload();
            }
            ui.ctx().request_repaint_after(Duration::from_secs(2));
        }

        ui.heading("Agent v6 — Bounded Autonomous Plan & HITL Console");
        ui.label(
            RichText::new(
                "Inspect durable PlanGraph DAGs created by `omega-agent fix-repo` / `omega-kernel agent fix-repo`, check WorldState drift, and approve or deny WaitingApproval (HITL) nodes.",
            )
            .weak()
            .small(),
        );
        ui.add_space(6.0);

        // Path selector bar.
        ui.horizontal(|ui| {
            ui.label("Plan state:");
            ui.add(
                egui::TextEdit::singleline(&mut self.state_path_input)
                    .desired_width(340.0)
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
            if ui.button("Refresh").clicked() {
                self.reload();
            }
            ui.checkbox(&mut self.auto_refresh, "Auto (2s)");
        });

        ui.horizontal(|ui| {
            ui.label("Git repo:  ");
            ui.add(
                egui::TextEdit::singleline(&mut self.repo_root_input)
                    .desired_width(340.0)
                    .hint_text("/path/to/git-repo (required for Approve & WorldState)"),
            );
            if ui.button("Select repo…").clicked() {
                if let Some(dir) = rfd::FileDialog::new()
                    .set_title("Select target Git repository")
                    .pick_folder()
                {
                    self.repo_root_input = dir.display().to_string();
                    if !self.state_path_input.trim().is_empty() {
                        self.reload();
                    }
                }
            }
        });

        ui.add_space(6.0);
        if let Some(ref err) = self.last_error {
            ui.colored_label(Color32::from_rgb(255, 120, 120), format!("Error: {err}"));
        }

        // HITL action banner when any node is paused in WaitingApproval.
        let pending_hitl = self.waiting_hitl_nodes();
        let mut approve_target: Option<String> = None;
        let mut deny_target: Option<String> = None;
        if !pending_hitl.is_empty() {
            egui::Frame::NONE
                .fill(Color32::from_rgb(56, 36, 18))
                .corner_radius(6)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!(
                            "HITL Approval Required ({} node waiting — fail-closed)",
                            pending_hitl.len()
                        ))
                        .strong()
                        .color(Color32::from_rgb(255, 200, 90)),
                    );
                    ui.horizontal(|ui| {
                        ui.label("Deny reason:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.deny_reason)
                                .desired_width(280.0)
                                .hint_text("optional operator note"),
                        );
                    });
                    for (node_id, intent) in &pending_hitl {
                        ui.horizontal(|ui| {
                            ui.monospace(
                                RichText::new(node_id)
                                    .strong()
                                    .color(Color32::from_rgb(255, 160, 120)),
                            );
                            if ui
                                .button(
                                    RichText::new("Approve & Resume")
                                        .color(Color32::from_rgb(120, 230, 140)),
                                )
                                .clicked()
                            {
                                approve_target = Some(node_id.clone());
                            }
                            if ui
                                .button(
                                    RichText::new("Deny (Fail-Closed)")
                                        .color(Color32::from_rgb(255, 120, 120)),
                                )
                                .clicked()
                            {
                                deny_target = Some(node_id.clone());
                            }
                            ui.label(RichText::new(truncate_preview(intent, 96)).weak().small());
                        });
                    }
                });
            ui.add_space(6.0);
        }

        if let Some(node_id) = approve_target {
            self.approve_and_resume_node(&node_id);
        } else if let Some(node_id) = deny_target {
            self.deny_hitl_node(&node_id);
        }

        // Main PlanGraph summary + DAG table.
        if let Some(ref graph) = self.graph {
            let counts = Self::summarize_counts(graph);
            ui.horizontal(|ui| {
                stat_pill(
                    ui,
                    "Autonomy",
                    graph.goal.autonomy_level.as_str(),
                    Color32::from_rgb(130, 195, 255),
                );
                stat_pill(
                    ui,
                    "Verified",
                    &format!("{}/{}", counts.verified, counts.total),
                    Color32::from_rgb(120, 225, 140),
                );
                stat_pill(
                    ui,
                    "Waiting HITL",
                    &counts.waiting_hitl.to_string(),
                    if counts.waiting_hitl > 0 {
                        Color32::from_rgb(255, 195, 80)
                    } else {
                        Color32::from_rgb(160, 165, 180)
                    },
                );
                stat_pill(
                    ui,
                    "Replans",
                    &format!("{}/{}", graph.replans_used, graph.goal.max_replans),
                    Color32::from_rgb(190, 165, 255),
                );
                if let Some(ref fp) = self.world_fingerprint {
                    let short = fp.get(..12).unwrap_or(fp);
                    let rev = self.world_revision.unwrap_or(0);
                    stat_pill(
                        ui,
                        &format!("World r{rev}"),
                        short,
                        Color32::from_rgb(110, 220, 220),
                    );
                }
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "Goal {}: {}",
                    graph.goal.goal_id, graph.goal.objective
                ))
                .strong(),
            );
            ui.add_space(4.0);

            let ordered_ids = graph
                .validate()
                .unwrap_or_else(|_| graph.nodes.keys().cloned().collect());
            egui::ScrollArea::vertical()
                .id_salt("agent_v6_dag_nodes")
                .max_height(230.0)
                .show(ui, |ui| {
                    for node_id in ordered_ids {
                        let Some(node) = graph.nodes.get(&node_id) else {
                            continue;
                        };
                        let (badge, badge_color) = status_badge(node.status);
                        let (risk, risk_color) = risk_badge(node.risk_tier);
                        let deps = if node.depends_on.is_empty() {
                            "-".to_string()
                        } else {
                            node.depends_on.join(",")
                        };
                        ui.horizontal(|ui| {
                            ui.monospace(RichText::new(format!("{badge:<11}")).color(badge_color));
                            ui.monospace(RichText::new(&node_id).strong());
                            ui.monospace(RichText::new(format!("[{risk}]")).color(risk_color));
                            ui.label(
                                RichText::new(format!("deps=[{deps}] att={}", node.attempts))
                                    .small()
                                    .weak(),
                            );
                            if let Some(ckpt) = node.rollback_checkpoint_id {
                                ui.label(
                                    RichText::new(format!("ckpt={}", &ckpt.to_string()[..8]))
                                        .small()
                                        .color(Color32::from_rgb(140, 200, 255)),
                                );
                            }
                            ui.label(
                                RichText::new(truncate_preview(&node.intent, 84))
                                    .small()
                                    .weak(),
                            );
                        });
                    }
                });
        } else {
            ui.label(RichText::new(&self.last_status).weak());
        }

        // Collapsible ASCII `top` view & HITL activity log.
        if !self.ascii_top.is_empty() {
            ui.add_space(6.0);
            egui::CollapsingHeader::new("ASCII `omega-agent top` snapshot")
                .default_open(false)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("agent_v6_ascii_top")
                        .max_height(140.0)
                        .show(ui, |ui| {
                            ui.monospace(&self.ascii_top);
                        });
                });
        }

        if !self.activity_log.is_empty() {
            ui.add_space(6.0);
            ui.label(
                RichText::new("Recent HITL & execution log:")
                    .small()
                    .strong(),
            );
            egui::ScrollArea::vertical()
                .id_salt("agent_v6_activity_log")
                .max_height(100.0)
                .show(ui, |ui| {
                    for line in self.activity_log.iter().rev() {
                        ui.monospace(RichText::new(line).small());
                    }
                });
        }

        (Some(self.last_status.clone()), self.last_error.clone())
    }
}

fn stat_pill(ui: &mut egui::Ui, label: &str, value: &str, color: Color32) {
    egui::Frame::NONE
        .fill(Color32::from_rgb(28, 30, 38))
        .corner_radius(6)
        .inner_margin(8.0)
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(label).small().weak());
                ui.monospace(RichText::new(value).color(color).strong());
            });
        });
}

fn status_badge(status: PlanNodeStatus) -> (&'static str, Color32) {
    match status {
        PlanNodeStatus::Verified => ("[OK]", Color32::from_rgb(120, 225, 140)),
        PlanNodeStatus::WaitingApproval => ("[WAIT-HITL]", Color32::from_rgb(255, 195, 80)),
        PlanNodeStatus::Approved => ("[APPROVED]", Color32::from_rgb(130, 215, 255)),
        PlanNodeStatus::Ready => ("[READY]", Color32::from_rgb(160, 200, 255)),
        PlanNodeStatus::Running => ("[RUN]", Color32::from_rgb(110, 220, 220)),
        PlanNodeStatus::Failed => ("[FAIL]", Color32::from_rgb(255, 110, 110)),
        PlanNodeStatus::BlockedByUpstream => ("[BLOCKED]", Color32::from_rgb(255, 140, 120)),
        PlanNodeStatus::Replanned => ("[REPLANNED]", Color32::from_rgb(190, 165, 255)),
        PlanNodeStatus::Pending => ("[PEND]", Color32::from_rgb(155, 160, 175)),
        _ => ("[OTHER]", Color32::from_rgb(155, 160, 175)),
    }
}

fn risk_badge(tier: ActionRiskTier) -> (&'static str, Color32) {
    match tier {
        ActionRiskTier::Read => ("read", Color32::from_rgb(140, 190, 255)),
        ActionRiskTier::ClickSafe => ("click_safe", Color32::from_rgb(150, 220, 180)),
        ActionRiskTier::ReversibleWrite => ("reversible_write", Color32::from_rgb(255, 210, 120)),
        ActionRiskTier::Destructive => ("destructive", Color32::from_rgb(255, 105, 105)),
        _ => ("unknown", Color32::from_rgb(255, 160, 120)),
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
}
