//! `Agent Studio` egui rendering cards (`v6.4`–`v6.6`).

use super::helpers::truncate_text;
use super::{KeyringSlotState, ProviderPreset, StudioPanelState, StudioUiAction};
use crate::prefs::sanitize_env_var_name;
use crate::theme::{
    self, ACCENT_AMBER, ACCENT_BLUE, ACCENT_CYAN, ACCENT_GREEN, ACCENT_PURPLE, ACCENT_RED,
    TEXT_MUTED, TEXT_PRIMARY,
};
use eframe::egui::{self, Color32, RichText};
use omega_cognitive_kernel::agent::AutonomyLevel;
use std::path::Path;
use std::time::Duration;

impl StudioPanelState {
    pub(crate) fn ui(&mut self, ui: &mut egui::Ui, recent_repos: &[String]) -> StudioUiAction {
        let completed_run = self.poll_job();
        if self.active_job.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(120));
        }

        let mut open_plan_tab = false;
        let mut prefs_dirty = false;

        theme::section_header(
            ui,
            "Agent Studio — Bounded Autonomous Repo Fixer",
            "Point at any local Git repo, pick a model, and run reversible edits with automatic checkpoint rollback and fail-closed HITL gates.",
        );

        egui::ScrollArea::vertical()
            .id_salt("studio_main_scroll")
            .show(ui, |ui| {
                // Card 1: Target Repository & Test Verification.
                theme::card_frame().show(ui, |ui| {
                    ui.label(
                        RichText::new("1. Target Repository & Verification")
                            .strong()
                            .size(14.0)
                            .color(ACCENT_BLUE),
                    );
                    ui.add_space(4.0);

                    ui.horizontal(|ui| {
                        ui.label("Git repo:");
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut self.repo_path)
                                .desired_width(420.0)
                                .hint_text("/path/to/your-git-repository"),
                        );
                        if resp.lost_focus() && !self.repo_path.trim().is_empty() {
                            self.refresh_repo_summary();
                            prefs_dirty = true;
                        }
                        if ui.button("Select folder…").clicked() {
                            if let Some(dir) = rfd::FileDialog::new()
                                .set_title("Select target Git repository")
                                .pick_folder()
                            {
                                self.set_repo_path(&dir);
                                prefs_dirty = true;
                            }
                        }
                        if ui.button("Scan").clicked() {
                            self.refresh_repo_summary();
                        }
                    });

                    if !recent_repos.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Recent:").small().color(TEXT_MUTED));
                            for repo in recent_repos.iter().take(6) {
                                let name = Path::new(repo)
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .filter(|n| !n.is_empty())
                                    .unwrap_or(repo.as_str());
                                let active = self.repo_path.trim() == repo.as_str();
                                if ui
                                    .selectable_label(active, RichText::new(name).small())
                                    .on_hover_text(repo)
                                    .clicked()
                                {
                                    self.set_repo_path(Path::new(repo));
                                    prefs_dirty = true;
                                }
                            }
                        });
                    }

                    let mut init_git_clicked = false;
                    if let Some(ref summary) = self.repo_summary {
                        ui.horizontal_wrapped(|ui| {
                            if summary.is_git_repo {
                                theme::pill_badge(
                                    ui,
                                    &format!("git: {}", summary.branch),
                                    ACCENT_GREEN,
                                    Color32::from_rgb(20, 48, 34),
                                );
                                theme::pill_badge(
                                    ui,
                                    summary.project_kind,
                                    ACCENT_CYAN,
                                    Color32::from_rgb(18, 44, 48),
                                );
                                if summary.dirty_count == 0 {
                                    theme::pill_badge(
                                        ui,
                                        "working tree clean",
                                        ACCENT_GREEN,
                                        Color32::from_rgb(20, 48, 34),
                                    );
                                } else {
                                    theme::pill_badge(
                                        ui,
                                        &format!("{} uncommitted file(s)", summary.dirty_count),
                                        ACCENT_AMBER,
                                        Color32::from_rgb(56, 42, 16),
                                    );
                                }
                            } else {
                                theme::pill_badge(
                                    ui,
                                    "Not a Git repository (.git missing)",
                                    ACCENT_RED,
                                    Color32::from_rgb(60, 22, 24),
                                );
                                if ui
                                    .button("+ Init Git Repo")
                                    .on_hover_text(
                                        "Runs `git init`, stages files, and creates a baseline commit so checkpoint rollback works.",
                                    )
                                    .clicked()
                                {
                                    init_git_clicked = true;
                                }
                            }
                        });
                    }
                    if init_git_clicked {
                        if let Err(err) = self.init_git_repo_from_studio() {
                            self.last_error = Some(err);
                        } else {
                            prefs_dirty = true;
                        }
                    }

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label("Test cmd:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.test_cmd)
                                .desired_width(420.0)
                                .hint_text("cargo test  |  pytest  |  python3 -B -m unittest  |  npm test  |  go test ./..."),
                        );
                    });

                    ui.add_space(4.0);
                    ui.label("Bug-fix objective (--goal):");
                    ui.add(
                        egui::TextEdit::multiline(&mut self.objective)
                            .desired_rows(3)
                            .desired_width(f32::INFINITY)
                            .hint_text("Describe the bug or failing test clearly (e.g. Fix off-by-one tax calculation in billing.py so unit tests pass)."),
                    );
                });

                ui.add_space(10.0);

                // Card 2: LLM Provider & Safety Controls.
                theme::card_frame().show(ui, |ui| {
                    ui.label(
                        RichText::new("2. Model Provider & Safety Guardrails")
                            .strong()
                            .size(14.0)
                            .color(ACCENT_PURPLE),
                    );
                    ui.add_space(4.0);

                    ui.horizontal_wrapped(|ui| {
                        ui.label("Provider:");
                        for preset in ProviderPreset::ALL {
                            if ui
                                .selectable_label(self.preset == preset, preset.label())
                                .clicked()
                            {
                                self.apply_preset(preset);
                            }
                        }
                    });

                    ui.horizontal(|ui| {
                        ui.label("Model:    ");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.model)
                                .desired_width(220.0)
                                .hint_text("claude-sonnet-4-5 / gemini-2.5-pro / qwen2.5-coder:7b"),
                        );
                        ui.label("Base URL:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.base_url)
                                .desired_width(280.0),
                        );
                    });

                    if self.preset.requires_api_key() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label("API Key: ");
                            let hint = if matches!(self.keyring_status, KeyringSlotState::Saved) {
                                "Saved in OS Keyring (leave blank to use, or paste override)"
                            } else {
                                "Paste API key (memory only or save to OS Keyring)"
                            };
                            ui.add(
                                egui::TextEdit::singleline(&mut self.session_api_key)
                                    .password(!self.show_api_key)
                                    .desired_width(260.0)
                                    .hint_text(hint),
                            );
                            if ui
                                .button(if self.show_api_key { "Hide" } else { "Show" })
                                .clicked()
                            {
                                self.show_api_key = !self.show_api_key;
                            }
                            let has_input = !self.session_api_key.trim().is_empty();
                            if ui
                                .add_enabled(has_input, egui::Button::new("Save to Keyring"))
                                .on_hover_text(format!(
                                    "Encrypt & store in {} (never saved to prefs.json)",
                                    self.keyring_backend_label()
                                ))
                                .clicked()
                            {
                                if let Err(err) = self.save_session_key_to_keyring() {
                                    self.keyring_notice = Some(format!("Keyring save error: {err}"));
                                    self.keyring_status = KeyringSlotState::Unavailable(err);
                                }
                            }
                            if matches!(self.keyring_status, KeyringSlotState::Saved)
                                && ui
                                    .button(RichText::new("Delete Keyring").color(ACCENT_RED))
                                    .clicked()
                            {
                                if let Err(err) = self.delete_current_keyring_entry() {
                                    self.keyring_notice =
                                        Some(format!("Keyring delete error: {err}"));
                                }
                            }
                            if has_input && ui.button("Clear").clicked() {
                                self.clear_session_api_key();
                            }
                        });
                    }

                    ui.horizontal_wrapped(|ui| {
                        ui.label("Key env: ");
                        let env_resp = ui.add(
                            egui::TextEdit::singleline(&mut self.api_key_env)
                                .desired_width(170.0)
                                .hint_text("(optional for local Ollama)"),
                        );
                        if env_resp.lost_focus() {
                            self.sync_keyring_for_current_provider();
                        }
                        if !self.api_key_env.trim().is_empty()
                            && sanitize_env_var_name(&self.api_key_env).is_empty()
                        {
                            theme::pill_badge(
                                ui,
                                "! Paste raw keys in API Key above, not Key env",
                                ACCENT_AMBER,
                                Color32::from_rgb(56, 42, 16),
                            );
                        } else if !self.session_api_key.trim().is_empty() {
                            theme::pill_badge(
                                ui,
                                "✓ Active: Session memory only (not on disk)",
                                ACCENT_GREEN,
                                Color32::from_rgb(20, 48, 34),
                            );
                        } else if matches!(self.keyring_status, KeyringSlotState::Saved) {
                            theme::pill_badge(
                                ui,
                                "✓ Active: OS Keyring",
                                ACCENT_GREEN,
                                Color32::from_rgb(20, 48, 34),
                            );
                        } else {
                            match self.api_key_env_ready() {
                                Some((name, true)) => {
                                    theme::pill_badge(
                                        ui,
                                        &format!("✓ Active: ${name} (env)"),
                                        ACCENT_GREEN,
                                        Color32::from_rgb(20, 48, 34),
                                    );
                                }
                                Some((name, false)) if self.preset.requires_api_key() => {
                                    theme::pill_badge(
                                        ui,
                                        &format!("! Paste key above, save to Keyring, or set ${name}"),
                                        ACCENT_AMBER,
                                        Color32::from_rgb(56, 42, 16),
                                    );
                                }
                                Some((name, false)) => {
                                    theme::pill_badge(
                                        ui,
                                        &format!("${name} unset (optional)"),
                                        TEXT_MUTED,
                                        Color32::from_rgb(29, 35, 49),
                                    );
                                }
                                None => {
                                    theme::pill_badge(
                                        ui,
                                        "Local / unauthenticated endpoint",
                                        ACCENT_CYAN,
                                        Color32::from_rgb(18, 44, 48),
                                    );
                                }
                            }
                        }
                    });

                    if let Some(ref notice) = self.keyring_notice {
                        ui.label(RichText::new(notice).small().color(TEXT_MUTED));
                    } else if let KeyringSlotState::Unavailable(ref reason) = self.keyring_status {
                        ui.label(
                            RichText::new(format!(
                                "OS Keyring unavailable ({reason}) — session memory & env var still work."
                            ))
                            .small()
                            .color(ACCENT_AMBER),
                        );
                    }
                    let running = self.is_running();
                    self.v7_cascade.render_ui(ui, running);
                    self.v8_fleet.render_ui(
                        ui,
                        &self.repo_path,
                        &self.objective,
                        &self.test_cmd,
                        self.autonomy_level,
                    );
                    self.v9_intel.render_ui(ui, &self.repo_path);
                    self.v10_control.render_ui(ui, &self.repo_path);

                    ui.separator();
                    ui.label(
                        RichText::new("Git Workflow & Safety Gates")
                            .strong()
                            .size(12.5)
                            .color(ACCENT_CYAN),
                    );
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(
                            &mut self.create_isolated_branch,
                            "Isolate on new branch (`omega/fix-*`)",
                        );
                        if self.create_isolated_branch {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.branch_name_override)
                                    .desired_width(210.0)
                                    .hint_text("auto (omega/fix-<goal>)"),
                            );
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(
                            &mut self.auto_commit_verified,
                            "Auto-commit verified modified files locally",
                        );
                        if self.auto_commit_verified {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.commit_message_override)
                                    .desired_width(260.0)
                                    .hint_text("fix: <objective>"),
                            );
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(
                            &mut self.include_git_push,
                            "Append `git_push` (forces fail-closed HITL pause before remote push)",
                        );
                        ui.checkbox(&mut self.use_memory, "Persist HybridMemoryStore lessons");
                    });

                    egui::CollapsingHeader::new("Advanced options (state paths, replans, target files, verifier)")
                        .default_open(false)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label("Max replans:");
                                ui.add(egui::DragValue::new(&mut self.max_replans).range(0..=8));
                                ui.label("Timeout (s):");
                                ui.add(egui::DragValue::new(&mut self.timeout_secs).range(10..=600));
                                ui.label("Autonomy:");
                                egui::ComboBox::from_id_salt("studio_autonomy_combo")
                                    .selected_text(self.autonomy_level.as_str())
                                    .show_ui(ui, |ui| {
                                        for lvl in [
                                            AutonomyLevel::L1Suggest,
                                            AutonomyLevel::L2BoundedReversible,
                                            AutonomyLevel::L3ScopedAutonomous,
                                            AutonomyLevel::L4SandboxUnattended,
                                        ] {
                                            ui.selectable_value(
                                                &mut self.autonomy_level,
                                                lvl,
                                                lvl.as_str(),
                                            );
                                        }
                                    });
                            });
                            ui.horizontal(|ui| {
                                ui.label("Execution sandbox:");
                                let prev_sb = self.sandbox_mode;
                                egui::ComboBox::from_id_salt("studio_sandbox_combo")
                                    .selected_text(self.sandbox_mode.as_str())
                                    .show_ui(ui, |ui| {
                                        for mode in [
                                            omega_cognitive_kernel::agent::SandboxMode::Strict,
                                            omega_cognitive_kernel::agent::SandboxMode::Host,
                                            omega_cognitive_kernel::agent::SandboxMode::Auto,
                                            omega_cognitive_kernel::agent::SandboxMode::Bubblewrap,
                                            omega_cognitive_kernel::agent::SandboxMode::Seatbelt,
                                            omega_cognitive_kernel::agent::SandboxMode::Docker,
                                        ] {
                                            ui.selectable_value(
                                                &mut self.sandbox_mode,
                                                mode,
                                                mode.as_str(),
                                            );
                                        }
                                    });
                                if self.sandbox_mode != prev_sb {
                                    prefs_dirty = true;
                                }
                                if matches!(
                                    self.sandbox_mode,
                                    omega_cognitive_kernel::agent::SandboxMode::Docker
                                        | omega_cognitive_kernel::agent::SandboxMode::Strict
                                        | omega_cognitive_kernel::agent::SandboxMode::Auto
                                ) {
                                    ui.label("Image:");
                                    if ui
                                        .add(
                                            egui::TextEdit::singleline(&mut self.sandbox_image)
                                                .desired_width(160.0)
                                                .hint_text("python:3.12-slim"),
                                        )
                                        .changed()
                                    {
                                        prefs_dirty = true;
                                    }
                                }
                                let (badge_txt, badge_color) = match self.sandbox_mode {
                                    omega_cognitive_kernel::agent::SandboxMode::Host => {
                                        ("Warning: unisolated host process (L4 blocked)", ACCENT_AMBER)
                                    }
                                    omega_cognitive_kernel::agent::SandboxMode::Auto => {
                                        ("Warning: auto-probe may fall back to host", ACCENT_AMBER)
                                    }
                                    _ => ("Hard sandbox (no-net, L4 ready)", ACCENT_GREEN),
                                };
                                ui.label(RichText::new(badge_txt).small().color(badge_color));
                            });
                            ui.horizontal(|ui| {
                                ui.label("Monorepo subdir (optional):");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.repo_subdir)
                                        .desired_width(220.0)
                                        .hint_text("e.g. packages/api (blank = whole repo)"),
                                );
                            });
                            ui.horizontal(|ui| {
                                ui.label("Token cap (0=off):");
                                ui.add(
                                    egui::DragValue::new(&mut self.max_tokens_budget)
                                        .speed(500)
                                        .range(0..=5_000_000),
                                );
                                ui.label("Cost cap ¢ (0=off):");
                                ui.add(
                                    egui::DragValue::new(&mut self.max_cost_cents)
                                        .speed(5)
                                        .range(0..=100_000),
                                );
                                if self.max_cost_cents > 0 {
                                    ui.label(
                                        RichText::new(format!(
                                            "(${:.2} fail-closed limit)",
                                            f64::from(self.max_cost_cents) / 100.0
                                        ))
                                        .small()
                                        .color(ACCENT_AMBER),
                                    );
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.label("Target files (comma-separated, optional):");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.target_files_csv)
                                        .desired_width(320.0)
                                        .hint_text("auto-explored when blank"),
                                );
                            });
                            ui.horizontal(|ui| {
                                ui.label("Verifier model (optional):");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.verifier_model)
                                        .desired_width(220.0)
                                        .hint_text("defaults to primary model"),
                                );
                                ui.checkbox(&mut self.skip_verifier, "Skip Verifier");
                                ui.checkbox(&mut self.allow_insecure_http, "Allow non-loopback HTTP");
                            });
                            ui.horizontal(|ui| {
                                ui.label("State file:");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.state_path)
                                        .desired_width(420.0),
                                );
                            });
                            ui.horizontal(|ui| {
                                ui.label("Memory file:");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.memory_path)
                                        .desired_width(420.0),
                                );
                            });
                        });
                });

                ui.add_space(10.0);

                // Card 3: External MCP Servers (Fail-Closed Read Context).
                if self
                    .mcp_panel
                    .ui_card(ui, self.autonomy_level, self.timeout_secs.max(5))
                {
                    prefs_dirty = true;
                }

                ui.add_space(10.0);

                // Action Bar.
                let mut cancel_clicked = false;
                ui.horizontal_wrapped(|ui| {
                    let running = self.is_running();
                    let run_btn = ui.add_enabled(
                        !running,
                        egui::Button::new(
                            RichText::new(if running {
                                "Running Autonomous Fix…"
                            } else {
                                "▶  Start Autonomous Fix"
                            })
                            .strong()
                            .size(14.0)
                            .color(if running { TEXT_MUTED } else { TEXT_PRIMARY }),
                        )
                        .fill(if running {
                            Color32::from_rgb(35, 42, 56)
                        } else {
                            Color32::from_rgb(32, 92, 184)
                        })
                        .min_size(egui::vec2(210.0, 34.0)),
                    );
                    if run_btn.clicked() {
                        match self.start_background_run() {
                            Ok(()) => prefs_dirty = true,
                            Err(err) => self.last_error = Some(err),
                        }
                    }

                    if let Some(ref job) = self.active_job {
                        let cancel_btn = ui.add_enabled(
                            !job.cancel_requested,
                            egui::Button::new(
                                RichText::new(if job.cancel_requested {
                                    "×  Cancelling…"
                                } else {
                                    "×  Cancel / KillSwitch"
                                })
                                .strong()
                                .size(13.0)
                                .color(if job.cancel_requested {
                                    TEXT_MUTED
                                } else {
                                    Color32::from_rgb(255, 235, 235)
                                }),
                            )
                            .fill(if job.cancel_requested {
                                Color32::from_rgb(56, 30, 32)
                            } else {
                                Color32::from_rgb(168, 38, 44)
                            })
                            .min_size(egui::vec2(170.0, 34.0)),
                        );
                        if cancel_btn.clicked() {
                            cancel_clicked = true;
                        }
                        ui.spinner();
                        ui.label(
                            RichText::new(format!(
                                "Elapsed {:.1}s — {}",
                                job.started_at.elapsed().as_secs_f64(),
                                truncate_text(&job.goal_preview, 54)
                            ))
                            .color(ACCENT_CYAN),
                        );
                    } else if self.last_report.is_some()
                        && ui.button("Open Plan & HITL View →").clicked()
                    {
                        open_plan_tab = true;
                    }
                });
                if cancel_clicked {
                    self.cancel_active_run();
                }

                self.render_live_and_results_section(ui, &mut open_plan_tab);
            });

        StudioUiAction {
            completed_run,
            open_plan_tab,
            prefs_dirty,
            status_msg: Some(self.last_status.clone()),
            error_msg: self.last_error.clone(),
        }
    }
}
