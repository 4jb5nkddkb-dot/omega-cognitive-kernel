//! `v10.0` LSP Semantic Refactoring, Federated Fleet Audit & OTel/Prometheus Control Plane panel for `Agent Studio`.

use crate::theme::{self, ACCENT_AMBER, ACCENT_CYAN, ACCENT_GREEN, ACCENT_RED, TEXT_MUTED};
use eframe::egui::{self, RichText};
use omega_cognitive_kernel::agent::{
    lsp_query_workspace_symbols, render_prometheus_metrics, EnterpriseMetricsSnapshot,
    FederatedAuditAggregator, FederatedAuditSummary, GitRepoHandler, LspSemanticBackend,
    LspWorkspaceSymbol, OtelSpanKind, OtelSpanStatus, OtelTraceBuffer,
};
use std::collections::BTreeMap;
use std::path::Path;

/// Non-secret `v10.0` Enterprise Control Plane & Semantic Refactoring state owned by `StudioPanelState`.
pub(crate) struct V10ControlPanelState {
    pub symbol_query: String,
    pub federated_audit_path: String,
    pub cluster_id: String,
    pub workspace_symbols: Vec<LspWorkspaceSymbol>,
    pub workspace_backend: Option<LspSemanticBackend>,
    pub federated_summary: Option<FederatedAuditSummary>,
    pub prometheus_preview: String,
    pub otlp_preview: String,
    pub last_error: Option<String>,
}

impl Default for V10ControlPanelState {
    fn default() -> Self {
        let base = std::env::temp_dir().join("omega-studio");
        Self {
            symbol_query: String::new(),
            federated_audit_path: base.join("federated_audit.json").display().to_string(),
            cluster_id: "default-cluster".into(),
            workspace_symbols: Vec::new(),
            workspace_backend: None,
            federated_summary: None,
            prometheus_preview: String::new(),
            otlp_preview: String::new(),
            last_error: None,
        }
    }
}

impl V10ControlPanelState {
    pub(crate) fn search_workspace_symbols(&mut self, repo_path: &str) {
        let trimmed = repo_path.trim();
        if trimmed.is_empty() {
            self.last_error =
                Some("Enter a repository path before searching workspace symbols.".into());
            return;
        }
        match GitRepoHandler::new(Path::new(trimmed))
            .and_then(|h| lsp_query_workspace_symbols(&h, self.symbol_query.trim(), None))
        {
            Ok((backend, syms)) => {
                self.workspace_backend = Some(backend);
                self.workspace_symbols = syms;
                self.last_error = None;
            }
            Err(err) => {
                self.last_error = Some(format!("Workspace symbol search failed: {err}"));
            }
        }
    }

    pub(crate) fn verify_federated_audit(&mut self) {
        match FederatedAuditAggregator::load_or_default(Path::new(self.federated_audit_path.trim()))
            .and_then(|agg| agg.verify_all())
        {
            Ok(summary) => {
                self.federated_summary = Some(summary);
                self.last_error = None;
            }
            Err(err) => {
                self.federated_summary = None;
                self.last_error = Some(format!("FEDERATED AUDIT ALERT: {err}"));
            }
        }
    }

    pub(crate) fn refresh_telemetry_preview(&mut self) {
        let (nodes, audit_entries) = self
            .federated_summary
            .as_ref()
            .map(|s| (s.node_count as u64, s.total_entries as u64))
            .unwrap_or((0, 0));
        let snap = EnterpriseMetricsSnapshot {
            cluster_id: self.cluster_id.trim().to_string(),
            node_id: "omega-studio".into(),
            fleet_nodes_registered: nodes,
            federated_audit_entries: audit_entries,
            lsp_queries_live: u64::from(
                self.workspace_backend == Some(LspSemanticBackend::LspLive),
            ),
            lsp_queries_fallback: u64::from(
                self.workspace_backend == Some(LspSemanticBackend::StaticFallback),
            ),
            otel_spans_recorded: 1,
            ..EnterpriseMetricsSnapshot::default()
        };
        self.prometheus_preview = render_prometheus_metrics(&snap);
        let mut buf =
            OtelTraceBuffer::new("omega-studio", Some(self.cluster_id.trim().to_string()));
        let mut attrs = BTreeMap::new();
        attrs.insert("omega.surface".into(), "studio-v10".into());
        attrs.insert("omega.nodes".into(), nodes.to_string());
        buf.record_span(
            "omega.studio.control_plane_snapshot",
            OtelSpanKind::Internal,
            None,
            1,
            OtelSpanStatus::Ok,
            None,
            attrs,
        );
        self.otlp_preview = serde_json::to_string_pretty(&buf.to_otlp_json()).unwrap_or_default();
        self.last_error = None;
    }

    pub(crate) fn render_ui(&mut self, ui: &mut egui::Ui, repo_path: &str) {
        ui.add_space(6.0);
        theme::card_frame().show(ui, |ui| {
            egui::CollapsingHeader::new(
                RichText::new("v10.0 Semantic LSP Refactor, Federated Audit & OTel/Prometheus")
                    .strong()
                    .color(ACCENT_CYAN),
            )
            .id_salt("studio_v10_control_panel")
            .default_open(false)
            .show(ui, |ui| {
                // 1. Workspace Symbol Search (Route B).
                ui.horizontal(|ui| {
                    ui.label("Workspace Symbol:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.symbol_query)
                            .desired_width(240.0)
                            .hint_text("symbol substring"),
                    );
                    if ui.small_button("Search Symbols").clicked() {
                        self.search_workspace_symbols(repo_path);
                    }
                    if let Some(be) = self.workspace_backend {
                        let (lbl, col) = if be == LspSemanticBackend::LspLive {
                            ("LSP LIVE", ACCENT_GREEN)
                        } else {
                            ("STATIC FALLBACK", ACCENT_AMBER)
                        };
                        theme::pill_badge(ui, lbl, col, egui::Color32::from_rgb(20, 30, 44));
                    }
                });
                for sym in self.workspace_symbols.iter().take(6) {
                    ui.label(
                        RichText::new(format!(
                            "• ({}) {} — {}:{}",
                            sym.kind,
                            sym.name,
                            sym.relative_path,
                            sym.range.start.line + 1
                        ))
                        .small()
                        .color(TEXT_MUTED),
                    );
                }

                ui.add_space(6.0);
                ui.separator();
                // 2. Federated Multi-Node SHA-256 Audit Verification (Route C1).
                ui.horizontal(|ui| {
                    ui.label("Federated Audit:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.federated_audit_path)
                            .desired_width(260.0)
                            .hint_text("path/to/federated_audit.json"),
                    );
                    if ui.small_button("Verify Cluster Root").clicked() {
                        self.verify_federated_audit();
                    }
                });
                if let Some(ref sum) = self.federated_summary {
                    let short_root: String = sum.federated_root_sha256.chars().take(16).collect();
                    ui.horizontal_wrapped(|ui| {
                        theme::pill_badge(
                            ui,
                            &format!(
                                "VERIFIED ({} nodes / {} entries)",
                                sum.node_count, sum.total_entries
                            ),
                            ACCENT_GREEN,
                            egui::Color32::from_rgb(20, 30, 44),
                        );
                        ui.label(
                            RichText::new(format!("root: {short_root}…"))
                                .small()
                                .monospace()
                                .color(TEXT_MUTED),
                        );
                    });
                }

                ui.add_space(6.0);
                ui.separator();
                // 3. Enterprise OTel OTLP/JSON & Prometheus /metrics Snapshot (Route C2).
                ui.horizontal(|ui| {
                    ui.label("Cluster ID:");
                    ui.add(egui::TextEdit::singleline(&mut self.cluster_id).desired_width(180.0));
                    if ui.small_button("Generate Prometheus & OTLP").clicked() {
                        self.refresh_telemetry_preview();
                    }
                });
                if !self.prometheus_preview.is_empty() {
                    ui.label(RichText::new("Prometheus 0.0.4 Snapshot:").small().strong());
                    ui.add(
                        egui::TextEdit::multiline(&mut self.prometheus_preview.clone())
                            .desired_rows(5)
                            .desired_width(f32::INFINITY)
                            .code_editor(),
                    );
                }

                if let Some(ref err) = self.last_error {
                    ui.add_space(4.0);
                    ui.label(RichText::new(err).small().color(ACCENT_RED));
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omega_cognitive_kernel::agent::{FleetAuditEventKind, FleetAuditLedger, NodeAuditBundle};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn studio_v10_control_panel_searches_symbols_verifies_federated_root_and_renders_telemetry() {
        let base = std::env::temp_dir().join(format!(
            "omega-studio-v10-panel-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(base.join(".git")).unwrap();
        fs::write(
            base.join("service.py"),
            "def process_order():\n    return 1\n",
        )
        .unwrap();

        let fed_path = base.join("federated_audit.json");
        let mut ledger = FleetAuditLedger::new();
        ledger
            .append(
                FleetAuditEventKind::JobCompleted,
                Some("job-studio-1".into()),
                Some("demo".into()),
                "worker-1",
                "verified",
            )
            .unwrap();
        let mut agg = FederatedAuditAggregator::new();
        agg.ingest_bundle(NodeAuditBundle {
            node_id: "worker-1".into(),
            cluster_id: "studio-cluster".into(),
            entries: ledger.entries().to_vec(),
        })
        .unwrap();
        agg.save_to(&fed_path).unwrap();

        let mut panel = V10ControlPanelState {
            symbol_query: "process_order".into(),
            federated_audit_path: fed_path.display().to_string(),
            cluster_id: "studio-cluster".into(),
            ..V10ControlPanelState::default()
        };
        panel.search_workspace_symbols(&base.display().to_string());
        assert!(panel.last_error.is_none());
        assert!(panel
            .workspace_symbols
            .iter()
            .any(|s| s.name == "process_order"));

        panel.verify_federated_audit();
        assert!(panel.last_error.is_none());
        let sum = panel.federated_summary.as_ref().expect("federated summary");
        assert_eq!(sum.node_count, 1);
        assert_eq!(sum.total_entries, 1);

        panel.refresh_telemetry_preview();
        assert!(panel
            .prometheus_preview
            .contains("omega_federated_audit_entries_total{cluster=\"studio-cluster\"} 1"));
        assert!(panel
            .otlp_preview
            .contains("omega.studio.control_plane_snapshot"));

        let _ = fs::remove_dir_all(&base);
    }
}
