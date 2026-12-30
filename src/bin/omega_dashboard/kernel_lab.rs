//! Legacy L0/L1/L2 `Kernel Lab (Sim)` dashboard tabs (`Overview`, `Run Sim`, `Audit`, `Replay`, `Strategies`).

use super::DashboardApp;
use crate::theme;
use eframe::egui::{self, Color32, RichText};
use omega_cognitive_kernel::audit::{AuditEvent, AuditLog, AuditRecord};

#[derive(PartialEq, Clone, Copy)]
pub(crate) enum LabTab {
    Overview,
    RunSim,
    Audit,
    Replay,
    Strategies,
}

#[derive(Clone, Debug)]
pub(crate) struct FixedPointEvent {
    pub(crate) kind: &'static str,
    pub(crate) timestamp: String,
    pub(crate) step: u64,
    pub(crate) alignment_score: f64,
    pub(crate) dwell_steps: Option<u64>,
}

pub(crate) fn fixed_point_events_from_rows(rows: &[AuditRecord]) -> Vec<FixedPointEvent> {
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

impl DashboardApp {
    pub(crate) fn ui_kernel_lab(&mut self, ui: &mut egui::Ui) {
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
                    if ui.small_button("-").on_hover_text("weight -0.1").clicked() {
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
}
