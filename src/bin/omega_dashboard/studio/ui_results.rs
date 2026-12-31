//! `Agent Studio` live execution console, latest run result summary,
//! iterative follow-up, and Pull Request modal rendering (`v6.4`–`v8.1`).

use super::helpers::{live_event_color, outcome_badge, truncate_text};
use super::StudioPanelState;
use crate::theme::{
    self, ACCENT_AMBER, ACCENT_BLUE, ACCENT_CYAN, ACCENT_GREEN, ACCENT_PURPLE, ACCENT_RED,
    TEXT_MUTED, TEXT_PRIMARY,
};
use eframe::egui::{self, Color32, RichText};

impl StudioPanelState {
    pub(super) fn render_live_and_results_section(
        &mut self,
        ui: &mut egui::Ui,
        open_plan_tab: &mut bool,
    ) {
        // Live Streaming Console & Real-Time Telemetry HUD Card (v6.9).
        if self.is_running() || !self.live_log.is_empty() || !self.live_token_stream.is_empty() {
            ui.add_space(8.0);
            theme::card_frame().show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "Live Execution Stream ({} events)",
                            self.live_log.len()
                        ))
                        .strong()
                        .size(13.5)
                        .color(ACCENT_CYAN),
                    );
                    let elapsed_secs = self
                        .active_job
                        .as_ref()
                        .map(|j| j.started_at.elapsed().as_secs_f64())
                        .or_else(|| self.last_elapsed.map(|d| d.as_secs_f64()))
                        .unwrap_or(0.0);
                    let tok_label = if self.max_tokens_budget > 0 {
                        format!(
                            "Tokens: {}/{}",
                            self.live_tokens_reported, self.max_tokens_budget
                        )
                    } else {
                        format!("Tokens: {}", self.live_tokens_reported)
                    };
                    let cost_usd = self.live_cost_micros_reported as f64 / 1_000_000.0;
                    let cost_label = if self.max_cost_cents > 0 {
                        format!(
                            "Cost: ${cost_usd:.4}/${:.2}",
                            self.max_cost_cents as f64 / 100.0
                        )
                    } else {
                        format!("Cost: ${cost_usd:.4}")
                    };
                    theme::pill_badge(
                        ui,
                        &format!("Phase: {}", self.live_phase),
                        ACCENT_BLUE,
                        Color32::from_rgb(20, 34, 58),
                    );
                    theme::pill_badge(
                        ui,
                        &format!("{elapsed_secs:.1}s"),
                        ACCENT_CYAN,
                        Color32::from_rgb(16, 40, 48),
                    );
                    theme::pill_badge(ui, &tok_label, TEXT_PRIMARY, Color32::from_rgb(26, 30, 42));
                    theme::pill_badge(ui, &cost_label, TEXT_PRIMARY, Color32::from_rgb(26, 30, 42));
                    if self.live_stream_chunks > 0 {
                        theme::pill_badge(
                            ui,
                            &format!("SSE: {} chunks", self.live_stream_chunks),
                            Color32::from_rgb(130, 235, 175),
                            Color32::from_rgb(18, 46, 32),
                        );
                    }
                    if !self.is_running() && ui.small_button("Clear log").clicked() {
                        self.live_log.clear();
                        self.live_token_stream.clear();
                        self.live_stream_chunks = 0;
                    }
                });
                ui.add_space(4.0);
                egui::Frame::NONE
                    .fill(Color32::from_rgb(12, 15, 22))
                    .stroke(egui::Stroke::new(1.0, theme::BORDER_SUBTLE))
                    .corner_radius(egui::CornerRadius::same(6))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .id_salt("studio_live_stream_scroll")
                            .max_height(150.0)
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                for entry in &self.live_log {
                                    let ev_color = live_event_color(&entry.event);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.monospace(
                                            RichText::new(format!("[{}]", entry.event))
                                                .small()
                                                .strong()
                                                .color(ev_color),
                                        );
                                        ui.monospace(
                                            RichText::new(&entry.node_id)
                                                .small()
                                                .color(ACCENT_BLUE),
                                        );
                                        ui.monospace(
                                            RichText::new(truncate_text(&entry.detail, 130))
                                                .small()
                                                .color(TEXT_PRIMARY),
                                        );
                                    });
                                }
                            });
                    });
                if !self.live_token_stream.is_empty() {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Live LLM Token Output (SSE)")
                            .small()
                            .strong()
                            .color(TEXT_MUTED),
                    );
                    egui::Frame::NONE
                        .fill(Color32::from_rgb(10, 13, 20))
                        .stroke(egui::Stroke::new(1.0, theme::BORDER_SUBTLE))
                        .corner_radius(egui::CornerRadius::same(6))
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            egui::ScrollArea::vertical()
                                .id_salt("studio_live_token_stream_scroll")
                                .max_height(110.0)
                                .stick_to_bottom(true)
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&self.live_token_stream)
                                                .monospace()
                                                .small()
                                                .color(Color32::from_rgb(188, 224, 210)),
                                        )
                                        .wrap(),
                                    );
                                });
                        });
                }
            });
        }

        if let Some(ref err) = self.last_error {
            ui.add_space(6.0);
            egui::Frame::NONE
                .fill(Color32::from_rgb(58, 22, 24))
                .stroke(egui::Stroke::new(1.0, ACCENT_RED))
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.label(RichText::new(format!("Run Error: {err}")).color(ACCENT_RED));
                });
        }

        // Last Run Summary Card.
        let mut trigger_follow_up = false;
        let mut copy_pr_md: Option<String> = None;
        let mut refresh_pr_clicked = false;
        if let Some(ref report) = self.last_report {
            let is_running = self.active_job.is_some();
            ui.add_space(10.0);
            theme::card_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Latest Run Result")
                            .strong()
                            .size(14.0)
                            .color(TEXT_PRIMARY),
                    );
                    let (badge_txt, badge_fg, badge_bg) = outcome_badge(&report.outcome);
                    theme::pill_badge(ui, badge_txt, badge_fg, badge_bg);
                    if let Some(elapsed) = self.last_elapsed {
                        ui.label(
                            RichText::new(format!("{:.1}s", elapsed.as_secs_f64()))
                                .small()
                                .color(TEXT_MUTED),
                        );
                    }
                    if ui.button("Inspect PlanGraph & Approve/Deny →").clicked() {
                        *open_plan_tab = true;
                    }
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    theme::metric_card(
                        ui,
                        "Steps",
                        &report.steps_executed.to_string(),
                        ACCENT_BLUE,
                    );
                    theme::metric_card(
                        ui,
                        "Rollbacks",
                        &report.rollbacks_performed.to_string(),
                        if report.rollbacks_performed > 0 {
                            ACCENT_AMBER
                        } else {
                            ACCENT_GREEN
                        },
                    );
                    theme::metric_card(
                        ui,
                        "Replans",
                        &report.replans_applied.to_string(),
                        ACCENT_PURPLE,
                    );
                    theme::metric_card(
                        ui,
                        "Tokens",
                        &report.reasoning_ledger.total_tokens.to_string(),
                        ACCENT_CYAN,
                    );
                });
                if self.max_tokens_budget > 0 || self.max_cost_cents > 0 {
                    ui.add_space(6.0);
                    if self.max_tokens_budget > 0 {
                        let frac = (report.reasoning_ledger.total_tokens as f32
                            / self.max_tokens_budget as f32)
                            .clamp(0.0, 1.0);
                        ui.add(egui::ProgressBar::new(frac).text(format!(
                            "Token budget: {} / {}",
                            report.reasoning_ledger.total_tokens, self.max_tokens_budget
                        )));
                    }
                    if self.max_cost_cents > 0 {
                        let cap_micros = u64::from(self.max_cost_cents) * 10_000;
                        let frac = (report.reasoning_ledger.total_cost_micros as f32
                            / cap_micros as f32)
                            .clamp(0.0, 1.0);
                        ui.add(egui::ProgressBar::new(frac).text(format!(
                            "Cost budget: ${:.4} / ${:.2}",
                            report.reasoning_ledger.total_cost_micros as f64 / 1_000_000.0,
                            f64::from(self.max_cost_cents) / 100.0
                        )));
                    }
                }

                ui.add_space(8.0);
                ui.separator();
                ui.label(
                    RichText::new("Iterative Follow-Up (Same Branch)")
                        .strong()
                        .size(12.5)
                        .color(ACCENT_BLUE),
                );
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.follow_up_input)
                            .desired_width(380.0)
                            .hint_text(
                                "Refine on current branch (e.g. add edge-case unit test or simplify helper)…",
                            ),
                    );
                    if ui
                        .add_enabled(
                            !is_running && !self.follow_up_input.trim().is_empty(),
                            egui::Button::new("Run Follow-Up"),
                        )
                        .clicked()
                    {
                        trigger_follow_up = true;
                    }
                });

                ui.add_space(6.0);
                let mut open_pr_modal = false;
                ui.horizontal_wrapped(|ui| {
                    if let Some(ref md) = self.pr_summary_markdown {
                        if ui.button("Copy PR Summary Markdown").clicked() {
                            copy_pr_md = Some(md.clone());
                        }
                    }
                    if ui.button("Create GitHub PR…").clicked() {
                        open_pr_modal = true;
                    }
                    if ui.small_button("Refresh PR Summary").clicked() {
                        refresh_pr_clicked = true;
                    }
                });
                if open_pr_modal {
                    let repo = std::path::Path::new(self.repo_path.trim());
                    self.pr_modal.open_for(
                        repo,
                        &self.objective,
                        self.pr_summary_markdown.as_deref(),
                    );
                }
                if let Some(ref md) = self.pr_summary_markdown {
                    egui::CollapsingHeader::new("Pull Request Summary (Markdown preview)")
                        .default_open(false)
                        .show(ui, |ui| {
                            ui.monospace(RichText::new(md).small().color(TEXT_PRIMARY));
                        });
                }
                if !report.trace.is_empty() {
                    ui.add_space(6.0);
                    egui::CollapsingHeader::new(format!(
                        "Execution trace ({} events)",
                        report.trace.len()
                    ))
                    .default_open(true)
                    .show(ui, |ui| {
                        for entry in &report.trace {
                            ui.monospace(
                                RichText::new(format!(
                                    "[{}] {} — {}",
                                    entry.event,
                                    entry.node_id,
                                    truncate_text(&entry.detail, 120)
                                ))
                                .small(),
                            );
                        }
                    });
                }
            });
        }
        if let Some(md) = copy_pr_md {
            ui.ctx().copy_text(md);
            self.last_status = "Copied PR Summary Markdown to clipboard.".into();
        }
        if refresh_pr_clicked {
            let _ = self.refresh_pr_summary();
        }
        if trigger_follow_up {
            if let Err(err) = self.start_follow_up_run() {
                self.last_error = Some(err);
            }
        }
        if let Some(pr_status) = self.pr_modal.poll() {
            self.last_status = pr_status;
        }
        if self.pr_modal.open {
            let repo = std::path::Path::new(self.repo_path.trim());
            self.pr_modal
                .show(ui.ctx(), repo, self.pr_summary_markdown.as_deref());
        }
    }
}
