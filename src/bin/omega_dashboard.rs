//! Omega Kernel Dashboard — desktop operator UI.
//!
//! ```bash
//! cargo run --release --features gui --bin omega-dashboard
//! ```

#![windows_subsystem = "windows"]

#[path = "omega_dashboard/agent_panel/mod.rs"]
mod agent_panel;
#[path = "omega_dashboard/diff_view.rs"]
mod diff_view;
#[path = "omega_dashboard/keyring_store.rs"]
mod keyring_store;
#[path = "omega_dashboard/mcp_panel.rs"]
mod mcp_panel;
#[path = "omega_dashboard/memory_panel.rs"]
mod memory_panel;
#[path = "omega_dashboard/prefs.rs"]
mod prefs;
#[path = "omega_dashboard/studio/mod.rs"]
mod studio;
#[path = "omega_dashboard/theme.rs"]
mod theme;

use eframe::egui::{self, Color32, RichText};
use omega_cognitive_kernel::agent::PlanRunOutcome;
use omega_cognitive_kernel::api::{Kernel, TrajectoryReplaySummary};
use omega_cognitive_kernel::audit::{AuditEvent, AuditLog, AuditRecord};
#[cfg(feature = "toml")]
use omega_cognitive_kernel::config_toml;
use std::path::PathBuf;

#[derive(PartialEq, Clone, Copy)]
enum NavSection {
    Studio,
    PlanHitl,
    MemorySkills,
    KernelLab,
    Settings,
}

#[derive(PartialEq, Clone, Copy)]
enum LabTab {
    Overview,
    RunSim,
    Audit,
    Replay,
    Strategies,
}

struct WorkspaceSlot {
    label: String,
    path: PathBuf,
}

#[derive(Clone, Debug)]
struct FixedPointEvent {
    kind: &'static str,
    timestamp: String,
    step: u64,
    alignment_score: f64,
    dwell_steps: Option<u64>,
}

fn fixed_point_events_from_rows(rows: &[AuditRecord]) -> Vec<FixedPointEvent> {
    rows.iter()
        .filter_map(|r| match &r.event {
            AuditEvent::FixedPointEntered {
                step,
                alignment_score,
            } => Some(FixedPointEvent {
                kind: "entered",
                timestamp: r.ts.to_rfc3339(),
                step: *step,
                alignment_score: *alignment_score,
                dwell_steps: None,
            }),
            AuditEvent::FixedPointExited {
                step,
                alignment_score,
                dwell_steps,
            } => Some(FixedPointEvent {
                kind: "exited",
                timestamp: r.ts.to_rfc3339(),
                step: *step,
                alignment_score: *alignment_score,
                dwell_steps: Some(*dwell_steps),
            }),
            _ => None,
        })
        .collect()
}

struct DashboardApp {
    section: NavSection,
    lab_tab: LabTab,
    kernel: Kernel,
    goal: String,
    steps_to_run: u32,
    last_log: Vec<String>,
    status_msg: String,
    error: Option<String>,
    config_path: Option<PathBuf>,
    self_modify: bool,
    dump_trajectory: bool,
    replay_tail: usize,
    replay_summary: Option<TrajectoryReplaySummary>,
    /// Recent workspaces for multi-instance operator switching.
    workspaces: Vec<WorkspaceSlot>,
    active_workspace: usize,
    /// Audit follow: byte cursor for AuditLog::poll_after.
    audit_offset: u64,
    audit_follow: bool,
    audit_live: Vec<String>,
    fixed_point_events: Vec<FixedPointEvent>,
    /// v6.4 Agent Studio one-click repo-fix launcher state.
    studio_panel: studio::StudioPanelState,
    /// v6 Bounded Autonomous Agent PlanGraph & HITL panel state.
    agent_panel: agent_panel::AgentPanelState,
    /// v6.4 Memory & Alaya Skills inspector state.
    memory_panel: memory_panel::MemoryPanelState,
    /// Strictly non-secret UI preferences persisted to disk.
    prefs: prefs::StudioPrefs,
    prefs_path: PathBuf,
}

impl DashboardApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::apply_studio_theme(&cc.egui_ctx);

        let state = std::env::temp_dir().join("omega-dashboard-state.json");
        let mut kernel = Kernel::with_state_path(&state);
        if state.exists() {
            let _ = kernel.load();
        }
        kernel.set_autosave(true);
        kernel.set_dump_trajectory(true);
        kernel.set_l1_self_modify_enabled(false);

        let prefs_path = prefs::StudioPrefs::default_path();
        let saved_prefs = prefs::StudioPrefs::load_from(&prefs_path);
        let mut studio_panel = studio::StudioPanelState::default();
        studio_panel.apply_prefs(&saved_prefs);

        let mut agent_panel = agent_panel::AgentPanelState::default();
        if !saved_prefs.last_state_path.trim().is_empty() {
            agent_panel.state_path_input = saved_prefs.last_state_path.clone();
            if let Some(first_repo) = saved_prefs.recent_repos.first() {
                agent_panel.repo_root_input = first_repo.clone();
            }
            if PathBuf::from(&saved_prefs.last_state_path).exists() {
                agent_panel.reload();
            }
        }

        let mut memory_panel = memory_panel::MemoryPanelState::default();
        if !saved_prefs.last_memory_path.trim().is_empty() {
            memory_panel.sync_from_studio_run(&PathBuf::from(&saved_prefs.last_memory_path));
        }

        let slot = WorkspaceSlot {
            label: "default".into(),
            path: state.clone(),
        };
        Self {
            section: NavSection::Studio,
            lab_tab: LabTab::Overview,
            kernel,
            goal: "maintain coherent self-model while acting in world".into(),
            steps_to_run: 8,
            last_log: Vec::new(),
            status_msg: "Ready — select a Git repo in Agent Studio".into(),
            error: None,
            config_path: None,
            self_modify: false,
            dump_trajectory: true,
            replay_tail: 20,
            replay_summary: None,
            workspaces: vec![slot],
            active_workspace: 0,
            audit_offset: 0,
            audit_follow: false,
            audit_live: Vec::new(),
            fixed_point_events: Vec::new(),
            studio_panel,
            agent_panel,
            memory_panel,
            prefs: saved_prefs,
            prefs_path,
        }
    }

    fn refresh_flags_from_kernel(&mut self) {
        self.self_modify = self.kernel.l1_self_modify_enabled();
        self.dump_trajectory = self.kernel.dump_trajectory();
    }

    fn apply_flags_to_kernel(&mut self) {
        self.kernel.set_l1_self_modify_enabled(self.self_modify);
        self.kernel.set_dump_trajectory(self.dump_trajectory);
    }

    fn refresh_fixed_point_events(&mut self) {
        match self.kernel.audit_tail(100) {
            Ok(rows) => self.fixed_point_events = fixed_point_events_from_rows(&rows),
            Err(e) => self.error = Some(format!("fixed-point events: {e}")),
        }
    }

    fn poll_audit_once(&mut self) {
        let log = AuditLog::beside_state(self.kernel.state_path());
        match log.poll_after(self.audit_offset) {
            Ok((rows, next)) => {
                for r in &rows {
                    self.audit_live
                        .push(format!("{}  {:?}", r.ts.to_rfc3339(), r.event));
                }
                self.refresh_fixed_point_events();
                if self.audit_live.len() > 200 {
                    let drop_n = self.audit_live.len() - 200;
                    self.audit_live.drain(0..drop_n);
                }
                self.audit_offset = next;
                if !rows.is_empty() {
                    self.status_msg = format!("audit +{} @{}", rows.len(), next);
                }
            }
            Err(e) => self.error = Some(format!("audit poll: {e}")),
        }
    }

    fn remember_workspace(&mut self, path: PathBuf, label: Option<String>) {
        if let Some(i) = self.workspaces.iter().position(|w| w.path == path) {
            self.active_workspace = i;
            return;
        }
        let label = label.unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("workspace")
                .to_string()
        });
        self.workspaces.push(WorkspaceSlot { label, path });
        self.active_workspace = self.workspaces.len() - 1;
    }

    fn switch_workspace(&mut self, idx: usize) {
        if idx >= self.workspaces.len() {
            return;
        }
        let path = self.workspaces[idx].path.clone();
        let _ = self.kernel.save();
        match Kernel::open(path.to_str()) {
            Ok(mut k) => {
                k.set_autosave(true);
                self.kernel = k;
                self.active_workspace = idx;
                self.refresh_flags_from_kernel();
                self.replay_summary = None;
                self.last_log.clear();
                self.fixed_point_events.clear();
                self.status_msg = format!("switched → {}", path.display());
                self.error = None;
            }
            Err(e) => self.error = Some(format!("switch failed: {e}")),
        }
    }

    fn new_workspace(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("New workspace state.json")
            .set_file_name("state.json")
            .save_file()
        {
            let _ = self.kernel.save();
            let mut k = Kernel::with_state_path(&path);
            k.set_autosave(true);
            k.set_dump_trajectory(self.dump_trajectory);
            k.set_l1_self_modify_enabled(self.self_modify);
            let _ = k.save();
            self.kernel = k;
            self.remember_workspace(path.clone(), None);
            self.replay_summary = None;
            self.last_log.clear();
            self.fixed_point_events.clear();
            self.status_msg = format!("new workspace {}", path.display());
            self.error = None;
        }
    }

    fn run_steps(&mut self) {
        self.apply_flags_to_kernel();
        self.last_log.clear();
        self.error = None;
        let goal = self.goal.clone();
        let n = self.steps_to_run;
        let mut ok = 0u32;
        for i in 1..=n {
            match self.kernel.step(&goal) {
                Ok(r) => {
                    ok += 1;
                    let act = r
                        .trajectory
                        .actions
                        .first()
                        .map(|a| a.name.as_str())
                        .unwrap_or("-");
                    let line = format!(
                        "step {i:>2}  act={act:<10} patched={}  damp={:.2}  err={:.3}  fp={}",
                        r.l1.patched,
                        self.kernel.inner().l0.memory.cognitive_effect.error_damping,
                        self.kernel.inner().l0.memory.cas.avg_prediction_error,
                        r.l2.in_fixed_point
                    );
                    self.last_log.push(line);
                }
                Err(e) => {
                    self.error = Some(format!("step {i} failed: {e}"));
                    break;
                }
            }
        }
        let _ = self.kernel.save();
        self.status_msg = format!("done {ok}/{n}");
        self.refresh_flags_from_kernel();
    }

    fn load_replay(&mut self) {
        match self.kernel.replay_trajectory(self.replay_tail) {
            Ok(sum) => {
                self.status_msg = format!("replay rows={}", sum.rows);
                self.replay_summary = Some(sum);
                self.error = None;
            }
            Err(e) => {
                self.replay_summary = None;
                self.error = Some(format!("replay failed: {e}"));
            }
        }
    }

    fn load_state_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Open state.json")
            .add_filter("JSON", &["json"])
            .pick_file()
        {
            match Kernel::open(path.to_str()) {
                Ok(mut k) => {
                    k.set_autosave(true);
                    self.kernel = k;
                    self.remember_workspace(path.clone(), None);
                    self.refresh_flags_from_kernel();
                    self.replay_summary = None;
                    self.fixed_point_events.clear();
                    self.status_msg = format!("loaded {}", path.display());
                    self.error = None;
                }
                Err(e) => self.error = Some(format!("load failed: {e}")),
            }
        }
    }

    fn load_config_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Open omega.toml")
            .add_filter("TOML", &["toml"])
            .pick_file()
        {
            #[cfg(feature = "toml")]
            let result = config_toml::KernelConfig::load(&path);
            #[cfg(not(feature = "toml"))]
            let result = Err("toml feature not enabled".into());
            match result {
                Ok(cfg) => {
                    self.kernel.apply_config(&cfg);
                    self.config_path = Some(path.clone());
                    self.refresh_flags_from_kernel();
                    self.status_msg = format!("config {}", path.display());
                    self.error = None;
                }
                Err(e) => self.error = Some(format!("config failed: {e}")),
            }
        }
    }
}

impl eframe::App for DashboardApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Keep polling active background Studio & HITL jobs even when viewing another section.
        if self.section != NavSection::Studio {
            if let Some((repo_root, state_path, report)) = self.studio_panel.poll_job() {
                self.handle_studio_completed(repo_root, state_path, &report);
            }
            if self.studio_panel.is_running() {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(120));
            }
        }
        if self.section != NavSection::PlanHitl {
            if self.agent_panel.poll_hitl_job() {
                self.status_msg = self.agent_panel.last_status.clone();
                if let Some(ref err) = self.agent_panel.last_error {
                    self.error = Some(err.clone());
                }
            }
            if self.agent_panel.is_hitl_running() {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(120));
            }
        }

        let waiting_hitl = self.agent_panel.waiting_hitl_count();
        let hitl_running = self.agent_panel.is_hitl_running();
        let studio_running = self.studio_panel.is_running();

        egui::Panel::left("omega_nav_sidebar")
            .resizable(false)
            .default_size(214.0)
            .frame(
                egui::Frame::NONE
                    .fill(theme::BG_SIDEBAR)
                    .stroke(egui::Stroke::new(1.0, theme::BORDER_SUBTLE))
                    .inner_margin(egui::Margin::same(14)),
            )
            .show(ui, |ui| {
                ui.label(
                    RichText::new("Omega Studio")
                        .strong()
                        .size(19.0)
                        .color(theme::TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new(format!("v{}  ·  Bounded Agent", env!("CARGO_PKG_VERSION")))
                        .size(11.5)
                        .color(theme::TEXT_MUTED),
                );
                ui.add_space(14.0);

                ui.label(
                    RichText::new("AGENT v6")
                        .size(10.5)
                        .strong()
                        .color(theme::TEXT_MUTED),
                );
                ui.add_space(4.0);
                let studio_label = if studio_running {
                    "▶  Agent Studio  (running)"
                } else {
                    "▶  Agent Studio"
                };
                if nav_button(ui, self.section == NavSection::Studio, studio_label) {
                    self.section = NavSection::Studio;
                }
                let plan_label = if hitl_running {
                    "◈  Plan & HITL  (resuming)".into()
                } else if waiting_hitl > 0 {
                    format!("◈  Plan & HITL  [{waiting_hitl}]")
                } else {
                    "◈  Plan & HITL".into()
                };
                if nav_button_accent(
                    ui,
                    self.section == NavSection::PlanHitl,
                    &plan_label,
                    if hitl_running {
                        Some(theme::ACCENT_CYAN)
                    } else if waiting_hitl > 0 {
                        Some(theme::ACCENT_AMBER)
                    } else {
                        None
                    },
                ) {
                    self.section = NavSection::PlanHitl;
                }
                if nav_button(
                    ui,
                    self.section == NavSection::MemorySkills,
                    "✦  Memory & Skills",
                ) {
                    self.section = NavSection::MemorySkills;
                }

                ui.add_space(14.0);
                ui.label(
                    RichText::new("SIMULATOR & SYSTEM")
                        .size(10.5)
                        .strong()
                        .color(theme::TEXT_MUTED),
                );
                ui.add_space(4.0);
                if nav_button(
                    ui,
                    self.section == NavSection::KernelLab,
                    "⚗  Kernel Lab (Sim)",
                ) {
                    self.section = NavSection::KernelLab;
                }
                if nav_button(ui, self.section == NavSection::Settings, "⚙  Settings") {
                    self.section = NavSection::Settings;
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.label(
                        RichText::new("Default L2 · Fail-Closed HITL")
                            .size(11.0)
                            .color(theme::TEXT_MUTED),
                    );
                    if studio_running {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new("Worker active")
                                    .size(11.5)
                                    .color(theme::ACCENT_CYAN),
                            );
                        });
                    }
                    ui.separator();
                });
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(theme::BG_BASE)
                    .inner_margin(egui::Margin::symmetric(18, 12)),
            )
            .show(ui, |ui| {
                // Top context bar.
                ui.horizontal(|ui| {
                    let active_title = match self.section {
                        NavSection::Studio => "Agent Studio",
                        NavSection::PlanHitl => "PlanGraph & HITL Console",
                        NavSection::MemorySkills => "Memory & Alaya Skills",
                        NavSection::KernelLab => "Kernel Lab (L0/L1/L2 Simulator)",
                        NavSection::Settings => "Settings & Preferences",
                    };
                    ui.label(
                        RichText::new(active_title)
                            .strong()
                            .size(14.0)
                            .color(theme::ACCENT_BLUE),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(&self.status_msg)
                                .small()
                                .color(theme::TEXT_MUTED),
                        );
                    });
                });
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(6.0);

                let footer_height =
                    ui.spacing().interact_size.y * 1.8 + ui.spacing().item_spacing.y;
                let content_size = egui::vec2(
                    ui.available_width(),
                    (ui.available_height() - footer_height).max(0.0),
                );
                ui.allocate_ui_with_layout(
                    content_size,
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_min_height(content_size.y);
                        match self.section {
                            NavSection::Studio => {
                                let recent_repos = self.prefs.recent_repos.clone();
                                let action = self.studio_panel.ui(ui, &recent_repos);
                                if let Some(msg) = action.status_msg {
                                    self.status_msg = msg;
                                }
                                self.error = action.error_msg;
                                if action.prefs_dirty {
                                    self.save_studio_prefs();
                                }
                                if let Some((repo_root, state_path, report)) = action.completed_run
                                {
                                    self.handle_studio_completed(repo_root, state_path, &report);
                                }
                                if action.open_plan_tab {
                                    self.section = NavSection::PlanHitl;
                                }
                            }
                            NavSection::PlanHitl => {
                                let (status, err) = self.agent_panel.ui(ui);
                                if let Some(msg) = status {
                                    self.status_msg = msg;
                                }
                                self.error = err;
                            }
                            NavSection::MemorySkills => {
                                let (status, err) = self.memory_panel.ui(ui);
                                if let Some(msg) = status {
                                    self.status_msg = msg;
                                }
                                self.error = err;
                            }
                            NavSection::KernelLab => self.ui_kernel_lab(ui),
                            NavSection::Settings => self.ui_settings(ui),
                        }
                    },
                );

                ui.separator();
                ui.horizontal(|ui| {
                    if !self.studio_panel.repo_path.trim().is_empty() {
                        ui.label(
                            RichText::new(format!("repo: {}", self.studio_panel.repo_path))
                                .small()
                                .color(theme::TEXT_MUTED),
                        );
                        ui.separator();
                    }
                    let st = self.kernel.status();
                    ui.label(
                        RichText::new(format!(
                            "kernel schema={}  sim_steps={}  self_modify={}",
                            st.schema_version, st.total_steps, st.self_modify_enabled
                        ))
                        .small()
                        .color(theme::TEXT_MUTED),
                    );
                    if let Some(ref e) = self.error {
                        ui.separator();
                        ui.colored_label(theme::ACCENT_RED, e);
                    }
                });
            });
    }
}

fn nav_button(ui: &mut egui::Ui, selected: bool, label: &str) -> bool {
    nav_button_accent(ui, selected, label, None)
}

fn nav_button_accent(
    ui: &mut egui::Ui,
    selected: bool,
    label: &str,
    accent: Option<Color32>,
) -> bool {
    let text_color = if let Some(c) = accent {
        c
    } else if selected {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_MUTED
    };
    let fill = if selected {
        Color32::from_rgb(33, 52, 86)
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if selected {
        egui::Stroke::new(1.0, theme::ACCENT_BLUE)
    } else {
        egui::Stroke::NONE
    };
    ui.add_sized(
        [ui.available_width(), 32.0],
        egui::Button::new(RichText::new(label).size(13.0).color(text_color).strong())
            .fill(fill)
            .stroke(stroke)
            .corner_radius(egui::CornerRadius::same(7)),
    )
    .clicked()
}

impl DashboardApp {
    fn save_studio_prefs(&mut self) {
        self.prefs = self.studio_panel.export_prefs(&self.prefs);
        if let Err(err) = self.prefs.save_to(&self.prefs_path) {
            self.error = Some(format!("save preferences failed: {err}"));
        }
    }

    fn handle_studio_completed(
        &mut self,
        repo_root: PathBuf,
        state_path: PathBuf,
        report: &omega_cognitive_kernel::agent::PlanRunReport,
    ) {
        self.agent_panel
            .sync_from_studio_run(&repo_root, &state_path);
        let mem_trimmed = self.studio_panel.memory_path.trim();
        if !mem_trimmed.is_empty() {
            self.memory_panel
                .sync_from_studio_run(&PathBuf::from(mem_trimmed));
        }
        self.save_studio_prefs();
        if matches!(report.outcome, PlanRunOutcome::PausedForHitl { .. }) {
            self.section = NavSection::PlanHitl;
            self.status_msg = "Paused for HITL approval — review and approve/deny below.".into();
        }
    }

    fn ui_kernel_lab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.lab_tab, LabTab::Overview, "Overview");
            ui.selectable_value(&mut self.lab_tab, LabTab::RunSim, "Run Sim");
            ui.selectable_value(&mut self.lab_tab, LabTab::Audit, "Audit");
            ui.selectable_value(&mut self.lab_tab, LabTab::Replay, "Replay");
            ui.selectable_value(&mut self.lab_tab, LabTab::Strategies, "Strategies");
        });
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(6.0);
        match self.lab_tab {
            LabTab::Overview => self.ui_dashboard(ui),
            LabTab::RunSim => self.ui_run(ui),
            LabTab::Audit => self.ui_audit(ui),
            LabTab::Replay => self.ui_replay(ui),
            LabTab::Strategies => self.ui_strategies(ui),
        }
    }

    fn stat_card(&self, ui: &mut egui::Ui, title: &str, value: &str, accent: Color32) {
        theme::metric_card(ui, title, value, accent);
    }

    fn ui_dashboard(&mut self, ui: &mut egui::Ui) {
        let st = self.kernel.status();
        ui.heading("Dashboard");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            self.stat_card(
                ui,
                "Schema",
                &st.schema_version.to_string(),
                Color32::from_rgb(160, 200, 255),
            );
            ui.add_space(10.0);
            self.stat_card(
                ui,
                "Steps",
                &st.total_steps.to_string(),
                Color32::from_rgb(80, 160, 255),
            );
            ui.add_space(10.0);
            self.stat_card(
                ui,
                "Pred err",
                &format!("{:.3}", st.avg_prediction_error),
                Color32::from_rgb(255, 180, 80),
            );
            ui.add_space(10.0);
            self.stat_card(
                ui,
                "Damping",
                &format!("{:.3}", st.error_damping),
                Color32::from_rgb(100, 200, 140),
            );
            ui.add_space(10.0);
            self.stat_card(
                ui,
                "Strategies",
                &st.strategy_count.to_string(),
                Color32::from_rgb(180, 140, 255),
            );
            ui.add_space(10.0);
            self.stat_card(
                ui,
                "Self-mod",
                if st.self_modify_enabled { "ON" } else { "OFF" },
                if st.self_modify_enabled {
                    Color32::from_rgb(255, 120, 100)
                } else {
                    Color32::from_rgb(100, 200, 140)
                },
            );
        });

        ui.add_space(16.0);
        ui.heading("L2 / fixed-point");
        ui.label(format!(
            "in_fp={}   dwell={}   align={:.3}   max_risk={:.2}",
            st.in_fixed_point, st.dwell_steps, st.last_alignment_score, st.max_risk
        ));
        ui.label(format!(
            "explore_bonus={:.3}   risk_tolerance={:.3}   modules={}   cases={}",
            st.explore_bonus, st.risk_tolerance, st.active_modules, st.case_count
        ));

        ui.add_space(10.0);
        ui.heading("Recent fixed-point events");
        if self.fixed_point_events.is_empty() {
            ui.label("(none loaded — click Refresh or poll Audit)");
        } else {
            egui::ScrollArea::vertical()
                .max_height(130.0)
                .show(ui, |ui| {
                    for event in self.fixed_point_events.iter().rev() {
                        let detail = match event.dwell_steps {
                            Some(dwell) => format!("dwell={dwell}"),
                            None => "dwell=-".into(),
                        };
                        let color = if event.kind == "entered" {
                            Color32::from_rgb(100, 220, 150)
                        } else {
                            Color32::from_rgb(255, 180, 80)
                        };
                        ui.colored_label(
                            color,
                            format!(
                                "{}  step={}  align={:.3}  {}",
                                event.kind, event.step, event.alignment_score, detail
                            ),
                        );
                        ui.label(RichText::new(&event.timestamp).small().weak());
                    }
                });
        }

        ui.add_space(16.0);
        ui.horizontal(|ui| {
            if ui.button("Refresh").clicked() {
                self.refresh_flags_from_kernel();
                self.refresh_fixed_point_events();
                self.status_msg = "refreshed".into();
            }
            if ui.button("Save state").clicked() {
                match self.kernel.save() {
                    Ok(()) => self.status_msg = "saved".into(),
                    Err(e) => self.error = Some(format!("{e}")),
                }
            }
            if ui.button("Run Sim").clicked() {
                self.lab_tab = LabTab::RunSim;
            }
            if ui.button("Replay").clicked() {
                self.lab_tab = LabTab::Replay;
            }
        });
    }

    fn ui_run(&mut self, ui: &mut egui::Ui) {
        ui.heading("Run loop");
        ui.label(RichText::new("self_modify defaults OFF — enable in Settings.").weak());
        ui.add_space(10.0);

        ui.horizontal(|ui| {
            ui.label("goal:");
            ui.add(
                egui::TextEdit::singleline(&mut self.goal)
                    .desired_width(520.0)
                    .hint_text("high-level goal"),
            );
        });
        ui.horizontal(|ui| {
            ui.label("steps:");
            ui.add(egui::DragValue::new(&mut self.steps_to_run).range(1..=200));
            if ui
                .button(RichText::new(format!("Run {} steps", self.steps_to_run)).strong())
                .clicked()
            {
                self.run_steps();
            }
        });

        ui.add_space(12.0);
        ui.heading("Batch output");
        egui::ScrollArea::vertical()
            .max_height(360.0)
            .show(ui, |ui| {
                if self.last_log.is_empty() {
                    ui.label("(empty)");
                } else {
                    for line in &self.last_log {
                        ui.monospace(line);
                    }
                }
            });
    }

    fn ui_audit(&mut self, ui: &mut egui::Ui) {
        ui.heading("Audit");
        let log = AuditLog::beside_state(self.kernel.state_path());
        match log.summarize() {
            Ok(s) => {
                ui.label(format!("log: {}", log.path.display()));
                ui.label(format!(
                    "events={}  steps={}  patches_ok={}  patches_rej={}  ckpts={}  rollbacks={}",
                    s.total_events,
                    s.steps,
                    s.patches_accepted,
                    s.patches_rejected,
                    s.checkpoints,
                    s.rollbacks
                ));
                if !s.action_counts.is_empty() {
                    ui.add_space(8.0);
                    ui.label("actions:");
                    for (name, n) in &s.action_counts {
                        ui.label(format!("  {name:<12} {n}"));
                    }
                }
            }
            Err(e) => {
                ui.colored_label(Color32::from_rgb(255, 120, 120), format!("{e}"));
            }
        }

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.audit_follow, "Follow (poll_after)");
            ui.label(format!("cursor={}", self.audit_offset));
            if ui.button("Poll once").clicked() {
                self.poll_audit_once();
            }
            if ui.button("Reset cursor").clicked() {
                self.audit_offset = 0;
                self.audit_live.clear();
                self.status_msg = "audit cursor reset".into();
            }
        });
        if self.audit_follow {
            self.poll_audit_once();
        }

        ui.add_space(8.0);
        ui.heading("Live stream");
        egui::ScrollArea::vertical()
            .max_height(160.0)
            .show(ui, |ui| {
                if self.audit_live.is_empty() {
                    ui.label("(empty — enable Follow or Poll once)");
                } else {
                    for line in &self.audit_live {
                        ui.monospace(line);
                    }
                }
            });

        ui.add_space(12.0);
        ui.heading("Recent events (tail)");
        match self.kernel.audit_tail(30) {
            Ok(rows) => {
                egui::ScrollArea::vertical()
                    .max_height(220.0)
                    .show(ui, |ui| {
                        if rows.is_empty() {
                            ui.label("(empty)");
                        }
                        for r in rows.iter().rev() {
                            ui.monospace(format!("{}  {:?}", r.ts.to_rfc3339(), r.event));
                        }
                    });
            }
            Err(e) => {
                ui.colored_label(Color32::from_rgb(255, 120, 120), format!("{e}"));
            }
        }
    }

    fn ui_replay(&mut self, ui: &mut egui::Ui) {
        ui.heading("Trajectory replay");
        ui.label(
            RichText::new("Offline summary of trajectory.jsonl (same as CLI omega-kernel replay).")
                .weak(),
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label("tail:");
            ui.add(egui::DragValue::new(&mut self.replay_tail).range(5..=200));
            if ui.button(RichText::new("Load replay").strong()).clicked() {
                self.load_replay();
            }
        });

        ui.add_space(12.0);
        match &self.replay_summary {
            None => {
                ui.label("(not loaded — run steps with dump_trajectory on)");
            }
            Some(sum) => {
                ui.label(format!("path: {}", sum.path));
                ui.label(format!("rows={}  patches={}", sum.rows, sum.patches));
                if let (Some(a), Some(b)) = (sum.first_avg_err, sum.last_avg_err) {
                    ui.label(format!("avg_err: {a:.4} -> {b:.4}"));
                }
                if !sum.action_counts.is_empty() {
                    ui.add_space(8.0);
                    ui.label("actions:");
                    for (name, n) in &sum.action_counts {
                        ui.label(format!("  {name:<12} {n}"));
                    }
                }
                ui.add_space(10.0);
                ui.heading("Tail steps");
                egui::ScrollArea::vertical()
                    .max_height(300.0)
                    .show(ui, |ui| {
                        for r in &sum.tail {
                            let err = r
                                .avg_err
                                .map(|e| format!("{e:.3}"))
                                .unwrap_or_else(|| "-".into());
                            ui.monospace(format!(
                                "step {:>4}  act={:<10}  patched={:<5}  avg_err={}",
                                r.step, r.action, r.patched, err
                            ));
                        }
                    });
            }
        }
    }

    fn ui_strategies(&mut self, ui: &mut egui::Ui) {
        ui.heading("Strategy memory");
        ui.label(
            RichText::new("Operator weight nudge (0.1–10). Does not enable self_modify.")
                .weak()
                .small(),
        );
        let strategies = self.kernel.inner().l0.memory.strategy.retrieve("", 50);
        if strategies.is_empty() {
            ui.label("(none yet — run some steps)");
            return;
        }
        ui.label(format!("{} entries", strategies.len()));
        ui.add_space(6.0);

        let mut nudges: Vec<(String, f64)> = Vec::new();
        egui::ScrollArea::vertical().show(ui, |ui| {
            for s in &strategies {
                ui.horizontal(|ui| {
                    ui.monospace(format!("{:<12}", s.name));
                    ui.label(format!(
                        "w={:.3}  ok={}  fail={}  idle={}",
                        s.weight, s.success_count, s.fail_count, s.idle_steps
                    ));
                    if ui.small_button("−").on_hover_text("weight −0.1").clicked() {
                        nudges.push((s.name.clone(), (s.weight - 0.1).max(0.1)));
                    }
                    if ui.small_button("+").on_hover_text("weight +0.1").clicked() {
                        nudges.push((s.name.clone(), (s.weight + 0.1).min(10.0)));
                    }
                    if ui
                        .small_button("1.0")
                        .on_hover_text("reset to 1.0")
                        .clicked()
                    {
                        nudges.push((s.name.clone(), 1.0));
                    }
                });
            }
        });
        for (name, w) in nudges {
            if self.kernel.set_strategy_weight(&name, w) {
                self.status_msg = format!("weight {name} → {w:.2}");
                let _ = self.kernel.save();
            }
        }
    }

    fn ui_settings(&mut self, ui: &mut egui::Ui) {
        theme::section_header(
            ui,
            "Settings & Preferences",
            "Manage non-secret Studio preferences, Kernel simulator flags, and multi-instance state workspaces.",
        );

        egui::ScrollArea::vertical()
            .id_salt("settings_main_scroll")
            .show(ui, |ui| {
                // Card 1: Non-Secret Studio Preferences.
                theme::card_frame().show(ui, |ui| {
                    ui.label(
                        RichText::new("Studio Preferences (Non-Secret)")
                            .strong()
                            .size(14.5)
                            .color(theme::ACCENT_BLUE),
                    );
                    ui.label(
                        RichText::new(
                            "Stores recent repo paths, selected provider preset, model name, and sanitized base URL. API key values and URL credentials are NEVER saved to disk.",
                        )
                        .small()
                        .color(theme::TEXT_MUTED),
                    );
                    ui.add_space(6.0);
                    ui.monospace(
                        RichText::new(format!("prefs file: {}", self.prefs_path.display()))
                            .size(11.5)
                            .color(theme::TEXT_MUTED),
                    );
                    ui.label(
                        RichText::new(format!(
                            "Saved recent repos: {}  ·  Preset: {}  ·  Model: {}",
                            self.prefs.recent_repos.len(),
                            if self.prefs.provider_preset.is_empty() {
                                "default"
                            } else {
                                &self.prefs.provider_preset
                            },
                            if self.prefs.model.is_empty() {
                                "default"
                            } else {
                                &self.prefs.model
                            }
                        ))
                        .size(12.0)
                        .color(theme::TEXT_PRIMARY),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("Save current Studio settings").clicked() {
                            self.save_studio_prefs();
                            if self.error.is_none() {
                                self.status_msg = format!(
                                    "Saved non-secret preferences to {}",
                                    self.prefs_path.display()
                                );
                            }
                        }
                        if ui
                            .button(
                                RichText::new("Clear saved preferences").color(theme::ACCENT_RED),
                            )
                            .clicked()
                        {
                            match prefs::StudioPrefs::delete_file(&self.prefs_path) {
                                Ok(()) => {
                                    self.prefs = prefs::StudioPrefs::default();
                                    self.error = None;
                                    self.status_msg = "Cleared saved Studio preferences.".into();
                                }
                                Err(err) => {
                                    self.error = Some(err);
                                }
                            }
                        }
                    });
                });

                ui.add_space(10.0);

                // Card 1b: OS Keyring Credential Vault.
                theme::card_frame().show(ui, |ui| {
                    ui.label(
                        RichText::new("OS Keyring Credential Vault")
                            .strong()
                            .size(14.5)
                            .color(theme::ACCENT_PURPLE),
                    );
                    ui.label(
                        RichText::new(
                            "Provider API keys can be stored in your OS encrypted vault or kept in session memory only. Keys are never written to prefs.json, plan_state.json, or child test environments.",
                        )
                        .small()
                        .color(theme::TEXT_MUTED),
                    );
                    ui.add_space(6.0);
                    ui.monospace(
                        RichText::new(format!(
                            "backend: {}  ·  service: {}",
                            self.studio_panel.keyring_backend_label(),
                            keyring_store::KEYRING_SERVICE,
                        ))
                        .size(11.5)
                        .color(theme::TEXT_MUTED),
                    );
                    let active_slot = self.studio_panel.current_keyring_account();
                    let slot_status = match &self.studio_panel.keyring_status {
                        studio::KeyringSlotState::Saved => "Saved in OS Keyring",
                        studio::KeyringSlotState::NotSaved => "Not saved (using session/env)",
                        studio::KeyringSlotState::Unknown => "Not probed yet",
                        studio::KeyringSlotState::Unavailable(err) => err.as_str(),
                    };
                    ui.label(
                        RichText::new(format!(
                            "Active provider slot: {active_slot}  ·  Status: {slot_status}"
                        ))
                        .size(12.0)
                        .color(theme::TEXT_PRIMARY),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("Refresh Keyring Status").clicked() {
                            self.studio_panel.sync_keyring_for_current_provider();
                            self.status_msg = format!("Checked OS Keyring slot {active_slot}.");
                        }
                        if ui
                            .button(
                                RichText::new("Delete active provider key from Keyring")
                                    .color(theme::ACCENT_RED),
                            )
                            .clicked()
                        {
                            match self.studio_panel.delete_current_keyring_entry() {
                                Ok(true) => {
                                    self.error = None;
                                    self.status_msg = format!(
                                        "Deleted OS Keyring entry for {active_slot}."
                                    );
                                }
                                Ok(false) => {
                                    self.error = None;
                                    self.status_msg = format!(
                                        "No OS Keyring entry existed for {active_slot}."
                                    );
                                }
                                Err(err) => {
                                    self.error = Some(err);
                                }
                            }
                        }
                    });
                });

                ui.add_space(10.0);

                // Card 2: Kernel Simulator Flags & State.
                theme::card_frame().show(ui, |ui| {
                    ui.label(
                        RichText::new("Kernel Lab Simulator Flags & State")
                            .strong()
                            .size(14.5)
                            .color(theme::ACCENT_BLUE),
                    );
                    ui.add_space(6.0);
                    ui.checkbox(&mut self.self_modify, "self_modify_enabled (default off)");
                    ui.checkbox(&mut self.dump_trajectory, "dump trajectory.jsonl");
                    if ui.button("Apply flags to Kernel").clicked() {
                        self.apply_flags_to_kernel();
                        self.status_msg = format!(
                            "applied self_modify={} dump={}",
                            self.self_modify, self.dump_trajectory
                        );
                    }

                    ui.add_space(10.0);
                    ui.monospace(
                        RichText::new(format!("state: {}", self.kernel.state_path().display()))
                            .size(11.5)
                            .color(theme::TEXT_MUTED),
                    );
                    ui.horizontal(|ui| {
                        if ui.button("Open state").clicked() {
                            self.load_state_dialog();
                        }
                        if ui.button("Load omega.toml").clicked() {
                            self.load_config_dialog();
                        }
                        if ui.button("Save state as").clicked() {
                            if let Some(path) = rfd::FileDialog::new()
                                .set_title("Save state")
                                .set_file_name("state.json")
                                .save_file()
                            {
                                self.kernel.set_state_path(path.clone());
                                match self.kernel.save() {
                                    Ok(()) => self.status_msg = format!("saved {}", path.display()),
                                    Err(e) => self.error = Some(format!("{e}")),
                                }
                            }
                        }
                    });

                    if let Some(ref p) = self.config_path {
                        ui.label(format!("last config: {}", p.display()));
                    }
                });

                ui.add_space(10.0);

                // Card 3: Workspaces (multi-instance).
                theme::card_frame().show(ui, |ui| {
                    ui.label(
                        RichText::new("Workspaces (Multi-Instance Simulator)")
                            .strong()
                            .size(14.5)
                            .color(theme::ACCENT_BLUE),
                    );
                    ui.label(
                        RichText::new(
                            "Each workspace is a separate state.json. Switch without restarting.",
                        )
                        .small()
                        .color(theme::TEXT_MUTED),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("New workspace…").clicked() {
                            self.new_workspace();
                        }
                        if ui.button("Open state").clicked() {
                            self.load_state_dialog();
                        }
                    });
                    ui.add_space(6.0);
                    let active = self.active_workspace;
                    let labels: Vec<(usize, String, String)> = self
                        .workspaces
                        .iter()
                        .enumerate()
                        .map(|(i, w)| (i, w.label.clone(), w.path.display().to_string()))
                        .collect();
                    for (i, label, path) in labels {
                        ui.horizontal(|ui| {
                            let selected = i == active;
                            if ui
                                .selectable_label(selected, label)
                                .on_hover_text(&path)
                                .clicked()
                                && !selected
                            {
                                self.switch_workspace(i);
                            }
                            ui.label(RichText::new(path).small().color(theme::TEXT_MUTED));
                        });
                    }
                });

                ui.add_space(12.0);
                ui.label(
                    RichText::new(
                        "Local-only operator UI. Keep self_modify=false until you intend L1 patches.",
                    )
                    .small()
                    .color(theme::TEXT_MUTED),
                );
            });
        ui.label(
            RichText::new(format!(
                "Omega Dashboard v{}  ·  MIT OR Apache-2.0",
                env!("CARGO_PKG_VERSION")
            ))
            .weak()
            .small(),
        );
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([860.0, 560.0])
            .with_title("Omega Studio — Cognitive Kernel Dashboard"),
        ..Default::default()
    };
    eframe::run_native(
        "Omega Studio — Cognitive Kernel Dashboard",
        options,
        Box::new(|cc| Ok(Box::new(DashboardApp::new(cc)))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fixed_point_enter_and_exit_events() {
        let rows = vec![
            AuditRecord {
                ts: omega_cognitive_kernel::UtcTimestamp::now(),
                event: AuditEvent::Step {
                    step: 1,
                    goal: "g".into(),
                    action: "observe".into(),
                    avg_err: 0.2,
                    damping: 1.0,
                },
            },
            AuditRecord {
                ts: omega_cognitive_kernel::UtcTimestamp::now(),
                event: AuditEvent::FixedPointEntered {
                    step: 4,
                    alignment_score: 0.91,
                },
            },
            AuditRecord {
                ts: omega_cognitive_kernel::UtcTimestamp::now(),
                event: AuditEvent::FixedPointExited {
                    step: 11,
                    alignment_score: 0.43,
                    dwell_steps: 7,
                },
            },
        ];

        let events = fixed_point_events_from_rows(&rows);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, "entered");
        assert_eq!(events[0].step, 4);
        assert!((events[0].alignment_score - 0.91).abs() < f64::EPSILON);
        assert_eq!(events[0].dwell_steps, None);
        assert_eq!(events[1].kind, "exited");
        assert_eq!(events[1].step, 11);
        assert_eq!(events[1].dwell_steps, Some(7));
    }
}
