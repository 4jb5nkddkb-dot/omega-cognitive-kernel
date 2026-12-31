//! `v9.0` Semantic LSP Intelligence, Cross-Repo Memory Graph & SHA-256 Audit Ledger panel for `Agent Studio`.

use crate::theme::{
    self, ACCENT_AMBER, ACCENT_BLUE, ACCENT_CYAN, ACCENT_GREEN, ACCENT_RED, TEXT_MUTED,
};
use eframe::egui::{self, RichText};
use omega_cognitive_kernel::agent::{
    detect_lsp_server_for_repo, CrossRepoMemoryGraph, CrossRepoRecallHit, FleetAuditLedger,
    LspProbeReport, MemoryGraphStats,
};
use std::path::Path;

/// Non-secret `v9.0` LSP, Cross-Repo Memory Graph, and Audit Ledger state owned by `StudioPanelState`.
pub(crate) struct V9IntelPanelState {
    pub graph_path: String,
    pub audit_path: String,
    pub recall_query: String,
    pub lsp_probe: Option<LspProbeReport>,
    pub graph_stats: Option<MemoryGraphStats>,
    pub recall_hits: Vec<CrossRepoRecallHit>,
    pub audit_verified_count: Option<usize>,
    pub audit_head_hash: Option<String>,
    pub last_error: Option<String>,
}

impl Default for V9IntelPanelState {
    fn default() -> Self {
        let base = std::env::temp_dir().join("omega-studio");
        Self {
            graph_path: base.join("memory_graph.json").display().to_string(),
            audit_path: base.join("fleet_audit.json").display().to_string(),
            recall_query: String::new(),
            lsp_probe: None,
            graph_stats: None,
            recall_hits: Vec::new(),
            audit_verified_count: None,
            audit_head_hash: None,
            last_error: None,
        }
    }
}

impl V9IntelPanelState {
    pub(crate) fn probe_lsp(&mut self, repo_path: &str) {
        let trimmed = repo_path.trim();
        if trimmed.is_empty() {
            self.last_error = Some("Enter a repository path before probing LSP.".into());
            return;
        }
        self.lsp_probe = Some(detect_lsp_server_for_repo(Path::new(trimmed)));
        self.last_error = None;
    }

    pub(crate) fn refresh_graph_and_recall(&mut self, repo_path: &str) {
        match CrossRepoMemoryGraph::load_or_default(Path::new(self.graph_path.trim())) {
            Ok(graph) => {
                self.graph_stats = Some(graph.stats());
                let target_repo = Path::new(repo_path.trim())
                    .file_name()
                    .and_then(|s| s.to_str());
                if !self.recall_query.trim().is_empty() {
                    self.recall_hits =
                        graph.recall_cross_repo(self.recall_query.trim(), target_repo, 5);
                } else {
                    self.recall_hits.clear();
                }
                self.last_error = None;
            }
            Err(err) => {
                self.last_error = Some(format!("Memory graph load failed: {err}"));
            }
        }
    }

    pub(crate) fn verify_audit_ledger(&mut self) {
        match FleetAuditLedger::load_or_default(Path::new(self.audit_path.trim())) {
            Ok(ledger) => match ledger.verify_chain() {
                Ok(n) => {
                    self.audit_verified_count = Some(n);
                    self.audit_head_hash = Some(ledger.head_hash().to_string());
                    self.last_error = None;
                }
                Err(err) => {
                    self.audit_verified_count = None;
                    self.last_error = Some(format!("AUDIT TAMPER ALERT: {err}"));
                }
            },
            Err(err) => {
                self.audit_verified_count = None;
                self.last_error = Some(format!("Audit ledger verification failed: {err}"));
            }
        }
    }

    pub(crate) fn render_ui(&mut self, ui: &mut egui::Ui, repo_path: &str) {
        ui.add_space(6.0);
        theme::card_frame().show(ui, |ui| {
            egui::CollapsingHeader::new(
                RichText::new("v9.0 Semantic LSP, Cross-Repo Memory Graph & Audit Ledger")
                    .strong()
                    .color(ACCENT_CYAN),
            )
            .id_salt("studio_v9_intel_panel")
            .default_open(false)
            .show(ui, |ui| {
                // 1. LSP Semantic Bridge Probe.
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Probe LSP Server").clicked() {
                        self.probe_lsp(repo_path);
                    }
                    if let Some(ref probe) = self.lsp_probe {
                        let (label, color) = if probe.server_available {
                            (
                                format!(
                                    "LSP LIVE ({})",
                                    probe.server_program.as_deref().unwrap_or("unknown")
                                ),
                                ACCENT_GREEN,
                            )
                        } else {
                            ("STATIC FALLBACK".to_string(), ACCENT_AMBER)
                        };
                        theme::pill_badge(ui, &label, color, egui::Color32::from_rgb(20, 30, 44));
                        ui.label(
                            RichText::new(&probe.fallback_mode)
                                .small()
                                .color(TEXT_MUTED),
                        );
                    }
                });

                ui.add_space(6.0);
                ui.separator();
                // 2. Cross-Repo Memory Graph telemetry & recall tester.
                ui.horizontal(|ui| {
                    ui.label("Memory Graph:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.graph_path)
                            .desired_width(280.0)
                            .hint_text("path/to/memory_graph.json"),
                    );
                    if ui.small_button("Load / Recall").clicked() {
                        self.refresh_graph_and_recall(repo_path);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Recall Query:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.recall_query)
                            .desired_width(320.0)
                            .hint_text("e.g. basis points divisor off by 10x"),
                    );
                });
                if let Some(ref st) = self.graph_stats {
                    ui.label(
                        RichText::new(format!(
                            "Nodes: {} (Repos: {} | Episodes: {} | Patterns: {} | Recipes: {}) | Edges: {} (Transfers: {})",
                            st.total_nodes,
                            st.repositories,
                            st.episodes,
                            st.patterns,
                            st.fix_recipes,
                            st.total_edges,
                            st.cross_repo_transfers
                        ))
                        .small()
                        .color(ACCENT_BLUE),
                    );
                }
                for hit in &self.recall_hits {
                    let scope = if hit.cross_repo { "CROSS-REPO" } else { "LOCAL" };
                    ui.monospace(
                        RichText::new(format!(
                            "[{scope} | {:.0}% | {}] {}",
                            hit.confidence * 100.0,
                            hit.origin_repo.as_deref().unwrap_or("?"),
                            hit.label
                        ))
                        .small(),
                    );
                }

                ui.add_space(6.0);
                ui.separator();
                // 3. SHA-256 Fleet Audit Ledger verification.
                ui.horizontal_wrapped(|ui| {
                    ui.label("Audit Ledger:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.audit_path)
                            .desired_width(260.0)
                            .hint_text("path/to/fleet_audit.json"),
                    );
                    if ui.small_button("Verify SHA-256 Chain").clicked() {
                        self.verify_audit_ledger();
                    }
                    if let Some(n) = self.audit_verified_count {
                        theme::pill_badge(
                            ui,
                            &format!("CHAIN INTACT ({n})"),
                            ACCENT_GREEN,
                            egui::Color32::from_rgb(18, 44, 30),
                        );
                    }
                });
                if let Some(ref err) = self.last_error {
                    ui.label(RichText::new(err).small().color(ACCENT_RED));
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omega_cognitive_kernel::agent::{EpisodeGraphInput, FleetAuditEventKind};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn studio_v9_intel_panel_probes_lsp_recalls_memory_and_verifies_audit_chain() {
        let dir = std::env::temp_dir().join(format!(
            "omega-studio-v9-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Cargo.toml"), "[package]\nname=\"demo\"\n").unwrap();

        let graph_file = dir.join("mem_graph.json");
        let mut graph = CrossRepoMemoryGraph::new();
        graph
            .record_episode(EpisodeGraphInput {
                episode_id: None,
                repo_id: "upstream-svc".into(),
                objective: "Fix mutex poison recovery".into(),
                succeeded: true,
                summary: "Use unwrap_or_else(|e| e.into_inner())".into(),
                patterns: vec!["mutex_poison".into()],
                fix_recipe: Some("Recover poisoned mutex with into_inner".into()),
                files_touched: vec!["src/lib.rs".into()],
                tags: vec!["rust".into()],
                timestamp_epoch_secs: Some(1_700_000_000),
            })
            .unwrap();
        graph.save_to(&graph_file).unwrap();

        let audit_file = dir.join("audit.json");
        let mut ledger = FleetAuditLedger::new();
        ledger
            .append(
                FleetAuditEventKind::JobCompleted,
                Some("job-1".into()),
                Some("upstream-svc".into()),
                "studio",
                "Verified",
            )
            .unwrap();
        ledger.save_to(&audit_file).unwrap();

        let mut panel = V9IntelPanelState {
            graph_path: graph_file.display().to_string(),
            audit_path: audit_file.display().to_string(),
            recall_query: "mutex_poison recovery".into(),
            ..V9IntelPanelState::default()
        };
        panel.probe_lsp(&dir.display().to_string());
        assert!(panel.lsp_probe.is_some());
        panel.refresh_graph_and_recall(&dir.display().to_string());
        assert_eq!(panel.graph_stats.as_ref().unwrap().episodes, 1);
        assert!(!panel.recall_hits.is_empty());
        panel.verify_audit_ledger();
        assert_eq!(panel.audit_verified_count, Some(1));
        assert!(panel.last_error.is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
