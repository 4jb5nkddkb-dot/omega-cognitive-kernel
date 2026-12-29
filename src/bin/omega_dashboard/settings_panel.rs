//! `Settings & Preferences` panel for `omega-dashboard`.

use super::DashboardApp;
use crate::{keyring_store, prefs, studio, theme};
use eframe::egui::{self, RichText};

impl DashboardApp {
    pub(crate) fn ui_settings(&mut self, ui: &mut egui::Ui) {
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
