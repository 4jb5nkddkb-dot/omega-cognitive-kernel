//! `v8.0` Autonomous Fleet Queue & Federated A2A Peer Control Panel for `Agent Studio`.
//!
//! Keeps `studio/mod.rs` and `studio/ui.rs` compact while giving desktop operators:
//! - Multi-repo durable [`FleetJobStore`] inspection, one-click enqueue, cancel, recovery,
//!   and global Fleet KillSwitch toggle
//! - Federated A2A `v0.2.5` peer registration (env-var token names only, never raw secrets),
//!   background non-blocking `/.well-known/agent.json` governance discovery, and peer health badges.

use crate::theme::{
    self, ACCENT_AMBER, ACCENT_BLUE, ACCENT_CYAN, ACCENT_GREEN, ACCENT_RED, TEXT_MUTED,
};
use eframe::egui::{self, RichText};
use omega_cognitive_kernel::agent::{
    FederatedAgentRegistry, FederatedGovernancePolicy, FederatedPeerHealth, FederatedPeerRecord,
    FederatedPeerSpec, FleetJobEngine, FleetJobPriority, FleetJobRecord, FleetJobSpec,
    FleetJobStatus, FleetJobStore, FleetQueueSummary,
};
use omega_cognitive_kernel::contracts::AutonomyLevel;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;

/// Non-secret `v8.0` Fleet & Federation state owned by `StudioPanelState`.
pub(crate) struct V8FleetPanelState {
    pub store_path: String,
    pub job_id_input: String,
    pub priority: FleetJobPriority,
    pub engine: FleetJobEngine,
    pub fleet_kill_switch: Arc<AtomicBool>,
    pub jobs: Vec<FleetJobRecord>,
    pub summary: FleetQueueSummary,
    pub peer_id_input: String,
    pub peer_url_input: String,
    pub peer_token_env_input: String,
    pub federation: Arc<FederatedAgentRegistry>,
    pub peers: Vec<FederatedPeerRecord>,
    pub status_notice: Option<String>,
    pub last_error: Option<String>,
    discover_rx: Option<Receiver<Result<Vec<FederatedPeerRecord>, String>>>,
}

impl Default for V8FleetPanelState {
    fn default() -> Self {
        let default_store = std::env::temp_dir()
            .join("omega-studio")
            .join("fleet_jobs.json")
            .display()
            .to_string();
        Self {
            store_path: default_store,
            job_id_input: "studio-job-1".into(),
            priority: FleetJobPriority::Normal,
            engine: FleetJobEngine::MultiRole,
            fleet_kill_switch: Arc::new(AtomicBool::new(false)),
            jobs: Vec::new(),
            summary: FleetQueueSummary::default(),
            peer_id_input: "peer-local".into(),
            peer_url_input: "http://127.0.0.1:8787".into(),
            peer_token_env_input: "OMEGA_COLLAB_TOKEN".into(),
            federation: Arc::new(FederatedAgentRegistry::new(
                FederatedGovernancePolicy::default(),
            )),
            peers: Vec::new(),
            status_notice: None,
            last_error: None,
            discover_rx: None,
        }
    }
}

impl V8FleetPanelState {
    /// Refreshes cached jobs & summary from the durable [`FleetJobStore`].
    pub(crate) fn refresh_fleet(&mut self) -> Result<(), String> {
        let path = PathBuf::from(self.store_path.trim());
        let store = FleetJobStore::open(&path).map_err(|e| e.to_string())?;
        self.jobs = store.list();
        self.summary = store.summary();
        self.last_error = None;
        Ok(())
    }

    /// Enqueues a new job targeting `repo_path` with `objective` and `test_cmd` fail-closed.
    pub(crate) fn enqueue_job(
        &mut self,
        repo_path: &str,
        objective: &str,
        test_cmd: &str,
        autonomy_level: AutonomyLevel,
    ) -> Result<FleetJobRecord, String> {
        let argv: Vec<String> = test_cmd
            .split_whitespace()
            .map(ToString::to_string)
            .collect();
        let path = PathBuf::from(self.store_path.trim());
        let store = FleetJobStore::open(&path).map_err(|e| e.to_string())?;
        let spec = FleetJobSpec {
            job_id: self.job_id_input.trim().to_string(),
            repo_root: PathBuf::from(repo_path.trim()),
            objective: objective.trim().to_string(),
            test_command: argv,
            engine: self.engine,
            autonomy_level,
            priority: self.priority,
            max_turns: 8,
            max_tokens: None,
            max_cost_micros: None,
            sandbox_mode: "strict".into(),
            max_retries: 1,
        };
        let rec = store.enqueue(spec).map_err(|e| e.to_string())?;
        self.jobs = store.list();
        self.summary = store.summary();
        self.status_notice = Some(format!("Queued fleet job '{}'", rec.spec.job_id));
        self.last_error = None;
        Ok(rec)
    }

    /// Cancels a non-terminal fleet job fail-closed.
    pub(crate) fn cancel_job(&mut self, job_id: &str) -> Result<(), String> {
        let path = PathBuf::from(self.store_path.trim());
        let store = FleetJobStore::open(&path).map_err(|e| e.to_string())?;
        store
            .cancel(job_id, "canceled from Omega Studio")
            .map_err(|e| e.to_string())?;
        self.jobs = store.list();
        self.summary = store.summary();
        self.status_notice = Some(format!("Canceled fleet job '{job_id}'"));
        self.last_error = None;
        Ok(())
    }

    /// Registers a federated A2A peer using env-var token names only (never raw secrets).
    pub(crate) fn register_peer_from_inputs(&mut self) -> Result<FederatedPeerRecord, String> {
        let token_env = {
            let t = self.peer_token_env_input.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        };
        let rec = self
            .federation
            .register_peer(FederatedPeerSpec {
                peer_id: self.peer_id_input.trim().to_string(),
                base_url: self.peer_url_input.trim().to_string(),
                bearer_token_env: token_env,
                timeout_secs: 10,
                allow_insecure_http: false,
                priority: 100,
            })
            .map_err(|e| e.to_string())?;
        self.peers = self.federation.list_peers();
        self.status_notice = Some(format!("Registered peer '{}'", rec.spec.peer_id));
        self.last_error = None;
        Ok(rec)
    }

    /// Starts non-blocking background discovery of all registered A2A peers.
    pub(crate) fn start_peer_discovery(&mut self) {
        if self.discover_rx.is_some() {
            return;
        }
        let reg = Arc::clone(&self.federation);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let res = reg.discover_all().map_err(|e| e.to_string());
            let _ = tx.send(res);
        });
        self.discover_rx = Some(rx);
        self.status_notice = Some("Discovering federated A2A peers...".into());
    }

    /// Polls any in-flight background peer discovery without blocking the UI frame.
    pub(crate) fn poll_background(&mut self) {
        let Some(ref rx) = self.discover_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(discovered)) => {
                let healthy = discovered
                    .iter()
                    .filter(|p| p.health == FederatedPeerHealth::Healthy)
                    .count();
                self.status_notice = Some(format!(
                    "Discovered {} peer(s): {} healthy",
                    discovered.len(),
                    healthy
                ));
                self.peers = discovered;
                self.last_error = None;
                self.discover_rx = None;
            }
            Ok(Err(err)) => {
                self.last_error = Some(err);
                self.discover_rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.discover_rx = None;
            }
        }
    }

    /// Renders the collapsible `v8.0 Fleet Queue & Federated A2A Control Tower` section.
    pub(crate) fn render_ui(
        &mut self,
        ui: &mut egui::Ui,
        repo_path: &str,
        objective: &str,
        test_cmd: &str,
        autonomy_level: AutonomyLevel,
    ) {
        self.poll_background();

        ui.separator();
        egui::CollapsingHeader::new(
            RichText::new("v8.0 Fleet Queue & Federated Control Tower")
                .strong()
                .size(12.5)
                .color(ACCENT_CYAN),
        )
        .default_open(false)
        .show(ui, |ui| {
            // Fleet KPI strip & KillSwitch toggle
            let ks_tripped = self.fleet_kill_switch.load(Ordering::SeqCst);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "Jobs: {} total · {} queued · {} running · {} done · {} failed/blocked",
                        self.summary.total,
                        self.summary.queued,
                        self.summary.running,
                        self.summary.completed,
                        self.summary.failed + self.summary.blocked,
                    ))
                    .small()
                    .color(TEXT_MUTED),
                );
                let ks_label = if ks_tripped {
                    RichText::new("Fleet KillSwitch: ARMED (Reset)")
                        .small()
                        .strong()
                        .color(ACCENT_RED)
                } else {
                    RichText::new("Trip Fleet KillSwitch")
                        .small()
                        .color(ACCENT_AMBER)
                };
                if ui.button(ks_label).clicked() {
                    self.fleet_kill_switch.store(!ks_tripped, Ordering::SeqCst);
                    self.status_notice = Some(if !ks_tripped {
                        "Global Fleet KillSwitch TRIPPED (fail-closed)".into()
                    } else {
                        "Global Fleet KillSwitch cleared".into()
                    });
                }
            });

            // Fleet store & enqueue controls
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Store:").small().color(TEXT_MUTED));
                ui.add(
                    egui::TextEdit::singleline(&mut self.store_path)
                        .desired_width(240.0)
                        .hint_text("fleet_jobs.json"),
                );
                ui.label(RichText::new("Job ID:").small().color(TEXT_MUTED));
                ui.add(
                    egui::TextEdit::singleline(&mut self.job_id_input)
                        .desired_width(130.0)
                        .hint_text("studio-job-1"),
                );
                if ui.button("Enqueue Current Goal").clicked() {
                    if let Err(err) =
                        self.enqueue_job(repo_path, objective, test_cmd, autonomy_level)
                    {
                        self.last_error = Some(err);
                    }
                }
                if ui.button("Refresh").clicked() {
                    if let Err(err) = self.refresh_fleet() {
                        self.last_error = Some(err);
                    }
                }
            });

            // Compact job rows
            let mut cancel_target: Option<String> = None;
            for job in self.jobs.iter().take(6) {
                ui.horizontal_wrapped(|ui| {
                    let status_color = match job.status {
                        FleetJobStatus::Completed => ACCENT_GREEN,
                        FleetJobStatus::Running => ACCENT_BLUE,
                        FleetJobStatus::Queued => ACCENT_CYAN,
                        FleetJobStatus::Failed | FleetJobStatus::BlockedByKillSwitch => ACCENT_RED,
                        FleetJobStatus::Canceled => TEXT_MUTED,
                    };
                    ui.label(RichText::new(&job.spec.job_id).monospace().small().strong());
                    ui.label(
                        RichText::new(format!("{:?}", job.status))
                            .small()
                            .color(status_color),
                    );
                    ui.label(RichText::new(&job.spec.objective).small().color(TEXT_MUTED));
                    if !job.status.is_terminal() && ui.small_button("Cancel").clicked() {
                        cancel_target = Some(job.spec.job_id.clone());
                    }
                });
            }
            if let Some(id) = cancel_target {
                if let Err(err) = self.cancel_job(&id) {
                    self.last_error = Some(err);
                }
            }

            ui.separator();
            ui.label(
                RichText::new("Federated A2A v0.2.5 Peers (Env-Var Tokens Only)")
                    .small()
                    .strong()
                    .color(ACCENT_BLUE),
            );
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.peer_id_input)
                        .desired_width(110.0)
                        .hint_text("peer-id"),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.peer_url_input)
                        .desired_width(190.0)
                        .hint_text("https://peer.example.com"),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.peer_token_env_input)
                        .desired_width(150.0)
                        .hint_text("OMEGA_PEER_TOKEN"),
                );
                if ui.button("Add Peer").clicked() {
                    if let Err(err) = self.register_peer_from_inputs() {
                        self.last_error = Some(err);
                    }
                }
                let busy = self.discover_rx.is_some();
                if ui
                    .add_enabled(!busy, egui::Button::new("Discover Peers"))
                    .clicked()
                {
                    self.start_peer_discovery();
                }
            });

            for peer in self.peers.iter().take(6) {
                let h_color = match peer.health {
                    FederatedPeerHealth::Healthy => ACCENT_GREEN,
                    FederatedPeerHealth::RejectedPolicy | FederatedPeerHealth::KillSwitched => {
                        ACCENT_RED
                    }
                    FederatedPeerHealth::Unreachable => ACCENT_AMBER,
                    FederatedPeerHealth::Unknown => TEXT_MUTED,
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(&peer.spec.peer_id)
                            .monospace()
                            .small()
                            .strong(),
                    );
                    ui.label(
                        RichText::new(format!("{:?}", peer.health))
                            .small()
                            .color(h_color),
                    );
                    ui.label(
                        RichText::new(&peer.spec.base_url)
                            .monospace()
                            .small()
                            .color(TEXT_MUTED),
                    );
                });
            }

            if let Some(ref notice) = self.status_notice {
                ui.label(RichText::new(notice).small().color(ACCENT_GREEN));
            }
            if let Some(ref err) = self.last_error {
                theme::card_frame().show(ui, |ui| {
                    ui.label(RichText::new(err).small().color(ACCENT_RED));
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn studio_v8_fleet_panel_enqueues_cancels_and_rejects_raw_peer_secrets() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("omega_studio_v8_panel_{unique}"));
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).expect("mkdir repo");

        let mut panel = V8FleetPanelState {
            store_path: root.join("fleet.json").display().to_string(),
            job_id_input: "ui-job-1".into(),
            ..V8FleetPanelState::default()
        };

        let rec = panel
            .enqueue_job(
                repo.to_str().unwrap(),
                "Fix panel test",
                "pytest -q",
                AutonomyLevel::L2BoundedReversible,
            )
            .expect("enqueue job");
        assert_eq!(rec.spec.job_id, "ui-job-1");
        assert_eq!(panel.summary.queued, 1);

        panel.cancel_job("ui-job-1").expect("cancel job");
        assert_eq!(panel.summary.canceled, 1);

        // Raw secret in peer_token_env_input must fail closed.
        panel.peer_id_input = "bad-peer".into();
        panel.peer_url_input = "https://peer.example.com".into();
        panel.peer_token_env_input = "sk-raw-secret".into();
        assert!(panel.register_peer_from_inputs().is_err());

        // Valid env var name registers cleanly.
        panel.peer_id_input = "good-peer".into();
        panel.peer_token_env_input = "OMEGA_GOOD_PEER_TOKEN".into();
        let peer = panel.register_peer_from_inputs().expect("register peer");
        assert_eq!(peer.spec.peer_id, "good-peer");
        assert_eq!(panel.peers.len(), 1);

        let _ = std::fs::remove_dir_all(&root);
    }
}
