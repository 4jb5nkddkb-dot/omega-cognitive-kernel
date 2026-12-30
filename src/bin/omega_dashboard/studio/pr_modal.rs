//! Fail-closed GitHub PR creation confirmation modal for Agent Studio (`v6.9`).
//!
//! Always runs `create_github_pr` in `dry_run: true` preview mode first so the operator
//! inspects the exact validated `gh pr create` argv and target branches before clicking
//! the explicit HITL confirmation button.

use crate::theme::{
    self, ACCENT_AMBER, ACCENT_CYAN, ACCENT_GREEN, ACCENT_RED, TEXT_MUTED, TEXT_PRIMARY,
};
use eframe::egui::{self, Color32, RichText};
use omega_cognitive_kernel::agent::{
    create_github_pr, GitHubPrCreateOptions, GitHubPrCreateReport,
};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

#[derive(Default)]
pub(crate) struct PrCreateModalState {
    pub open: bool,
    pub title: String,
    pub base_branch: String,
    pub draft: bool,
    pub preview_report: Option<GitHubPrCreateReport>,
    pub preview_error: Option<String>,
    running_rx: Option<Receiver<Result<GitHubPrCreateReport, String>>>,
    pub created_url: Option<String>,
    pub create_error: Option<String>,
}

impl PrCreateModalState {
    pub(crate) fn is_running(&self) -> bool {
        self.running_rx.is_some()
    }

    pub(crate) fn open_for(
        &mut self,
        repo_path: &Path,
        objective: &str,
        pr_summary_md: Option<&str>,
    ) {
        if self.title.trim().is_empty() {
            let clean: String = objective
                .trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(72)
                .collect();
            self.title = if clean.is_empty() {
                String::new()
            } else {
                format!("fix: {clean}")
            };
        }
        self.created_url = None;
        self.create_error = None;
        self.open = true;
        self.refresh_preview(repo_path, pr_summary_md);
    }

    fn build_options(&self, body: Option<String>, confirmed_live: bool) -> GitHubPrCreateOptions {
        let title = (!self.title.trim().is_empty()).then(|| self.title.trim().to_string());
        let base =
            (!self.base_branch.trim().is_empty()).then(|| self.base_branch.trim().to_string());
        GitHubPrCreateOptions {
            title,
            body,
            base,
            head: None,
            draft: self.draft,
            dry_run: !confirmed_live,
            confirmed: confirmed_live,
        }
    }

    pub(crate) fn refresh_preview(&mut self, repo_path: &Path, pr_summary_md: Option<&str>) {
        let opts = self.build_options(pr_summary_md.map(ToString::to_string), false);
        match create_github_pr(repo_path, &opts) {
            Ok(report) => {
                if self.title.trim().is_empty() {
                    self.title = report.title.clone();
                }
                self.preview_report = Some(report);
                self.preview_error = None;
            }
            Err(err) => {
                self.preview_report = None;
                self.preview_error = Some(err.to_string());
            }
        }
    }

    pub(crate) fn start_confirmed_create(
        &mut self,
        repo_path: PathBuf,
        pr_summary_md: Option<String>,
    ) {
        if self.running_rx.is_some() {
            return;
        }
        let opts = self.build_options(pr_summary_md, true);
        let (tx, rx) = mpsc::channel();
        self.created_url = None;
        self.create_error = None;
        self.running_rx = Some(rx);
        thread::spawn(move || {
            let res = create_github_pr(&repo_path, &opts).map_err(|e| e.to_string());
            let _ = tx.send(res);
        });
    }

    /// Polls any in-flight `gh pr create` background job and returns a status message if completed.
    pub(crate) fn poll(&mut self) -> Option<String> {
        let rx = self.running_rx.as_ref()?;
        match rx.try_recv() {
            Ok(Ok(report)) => {
                self.running_rx = None;
                let url = report
                    .pr_url
                    .clone()
                    .unwrap_or_else(|| report.stdout.clone());
                self.created_url = Some(url.clone());
                self.create_error = None;
                Some(format!("Created GitHub Pull Request: {url}"))
            }
            Ok(Err(err)) => {
                self.running_rx = None;
                self.create_error = Some(err.clone());
                Some(format!("GitHub PR creation failed: {err}"))
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.running_rx = None;
                self.create_error = Some("PR creation worker exited unexpectedly.".into());
                None
            }
        }
    }

    /// Renders the HITL confirmation modal window when `self.open` is true.
    pub(crate) fn show(
        &mut self,
        ctx: &egui::Context,
        repo_path: &Path,
        pr_summary_md: Option<&str>,
    ) {
        if !self.open {
            return;
        }
        let mut keep_open = self.open;
        let mut refresh_clicked = false;
        let mut confirm_clicked = false;
        let mut copy_url: Option<String> = None;

        egui::Window::new("Create GitHub Pull Request (HITL Confirmation)")
            .collapsible(false)
            .resizable(true)
            .default_width(560.0)
            .open(&mut keep_open)
            .show(ctx, |ui| {
                ui.label(
                    RichText::new(
                        "Fail-closed: review the exact `gh pr create` command preview before confirming.",
                    )
                    .size(12.0)
                    .color(TEXT_MUTED),
                );
                ui.add_space(6.0);

                egui::Grid::new("studio_pr_modal_grid")
                    .num_columns(2)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("PR Title:");
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut self.title)
                                    .desired_width(420.0)
                                    .hint_text("Single-line Pull Request title"),
                            )
                            .changed()
                        {
                            refresh_clicked = true;
                        }
                        ui.end_row();

                        ui.label("Base Branch:");
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut self.base_branch)
                                    .desired_width(220.0)
                                    .hint_text("(optional, e.g. main)"),
                            )
                            .changed()
                        {
                            refresh_clicked = true;
                        }
                        ui.end_row();

                        ui.label("Options:");
                        if ui.checkbox(&mut self.draft, "Open as Draft PR (--draft)").changed() {
                            refresh_clicked = true;
                        }
                        ui.end_row();
                    });

                ui.add_space(8.0);
                if let Some(ref preview) = self.preview_report {
                    theme::pill_badge(
                        ui,
                        &format!("Head: {}", preview.head_branch),
                        ACCENT_CYAN,
                        Color32::from_rgb(16, 40, 48),
                    );
                    ui.add_space(4.0);
                    ui.label(RichText::new("Validated Direct Command Preview:").small().color(TEXT_MUTED));
                    egui::Frame::NONE
                        .fill(Color32::from_rgb(12, 15, 22))
                        .stroke(egui::Stroke::new(1.0, theme::BORDER_SUBTLE))
                        .corner_radius(egui::CornerRadius::same(6))
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(preview.command_preview.join(" "))
                                        .monospace()
                                        .small()
                                        .color(TEXT_PRIMARY),
                                )
                                .wrap(),
                            );
                        });
                }
                if let Some(ref err) = self.preview_error {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("Validation blocked: {err}"))
                            .small()
                            .color(ACCENT_AMBER),
                    );
                }

                if let Some(ref url) = self.created_url {
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("PR Created:").strong().color(ACCENT_GREEN));
                        ui.monospace(RichText::new(url).color(ACCENT_CYAN));
                        if ui.small_button("Copy URL").clicked() {
                            copy_url = Some(url.clone());
                        }
                    });
                }
                if let Some(ref err) = self.create_error {
                    ui.add_space(8.0);
                    ui.label(RichText::new(err).small().color(ACCENT_RED));
                }

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Refresh Dry-Run").clicked() {
                        refresh_clicked = true;
                    }
                    let can_confirm =
                        self.preview_report.is_some() && self.preview_error.is_none() && !self.is_running();
                    if ui
                        .add_enabled(
                            can_confirm,
                            egui::Button::new(
                                RichText::new("Confirm & Create GitHub PR")
                                    .strong()
                                    .color(Color32::from_rgb(235, 255, 240)),
                            )
                            .fill(Color32::from_rgb(28, 128, 72)),
                        )
                        .clicked()
                    {
                        confirm_clicked = true;
                    }
                    if self.is_running() {
                        ui.spinner();
                        ui.label(RichText::new("Running `gh pr create`…").small().color(ACCENT_CYAN));
                    }
                });
            });

        self.open = keep_open;
        if let Some(url) = copy_url {
            ctx.copy_text(url);
        }
        if refresh_clicked {
            self.refresh_preview(repo_path, pr_summary_md);
        }
        if confirm_clicked {
            self.start_confirmed_create(
                repo_path.to_path_buf(),
                pr_summary_md.map(ToString::to_string),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn pr_modal_previews_isolated_branch_and_blocks_main_fail_closed() {
        let dir = std::env::temp_dir().join(format!(
            "omega-studio-pr-modal-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        for args in [
            &["init", "-q"][..],
            &["config", "user.email", "ui@omega.local"][..],
            &["config", "user.name", "Omega UI"][..],
            &["checkout", "-q", "-b", "main"][..],
        ] {
            assert!(Command::new("git")
                .args(args)
                .current_dir(&dir)
                .status()
                .unwrap()
                .success());
        }
        fs::write(dir.join("a.txt"), "hello\n").unwrap();
        assert!(Command::new("git")
            .args(["add", "."])
            .current_dir(&dir)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args(["commit", "-q", "-m", "init"])
            .current_dir(&dir)
            .status()
            .unwrap()
            .success());

        // On protected `main`, preview must block fail-closed.
        let mut modal = PrCreateModalState::default();
        modal.open_for(&dir, "Fix bug", Some("## Summary\n\nFixed."));
        assert!(modal.preview_report.is_none());
        assert!(modal.preview_error.is_some());

        // Switch to feature branch -> preview succeeds with validated argv.
        assert!(Command::new("git")
            .args(["checkout", "-q", "-b", "omega/fix-gui-modal"])
            .current_dir(&dir)
            .status()
            .unwrap()
            .success());
        modal.base_branch = "main".into();
        modal.draft = true;
        modal.refresh_preview(&dir, Some("## Summary\n\nFixed."));
        let rep = modal.preview_report.as_ref().expect("valid preview");
        assert!(rep.dry_run);
        assert_eq!(rep.head_branch, "omega/fix-gui-modal");
        assert_eq!(rep.base_branch.as_deref(), Some("main"));
        assert!(rep.command_preview.iter().any(|a| a == "--draft"));

        let _ = fs::remove_dir_all(&dir);
    }
}
