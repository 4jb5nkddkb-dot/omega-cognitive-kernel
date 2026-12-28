//! Pure repository inspection, formatting, and badge helpers for `Agent Studio`.

use super::RepoSummary;
use crate::theme::{ACCENT_AMBER, ACCENT_CYAN, ACCENT_GREEN, ACCENT_PURPLE, ACCENT_RED};
use eframe::egui::Color32;
use omega_cognitive_kernel::agent::PlanRunOutcome;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) fn detect_default_test_command(repo_root: &Path) -> (&'static str, String) {
    if repo_root.join("Cargo.toml").exists() {
        return ("Rust (Cargo)", "cargo test".into());
    }
    if repo_root.join("go.mod").exists() {
        return ("Go", "go test ./...".into());
    }
    if repo_root.join("package.json").exists() {
        return ("Node.js", "npm test".into());
    }
    if repo_root.join("pytest.ini").exists() || repo_root.join("pyproject.toml").exists() {
        return ("Python", "pytest".into());
    }
    if let Ok(entries) = std::fs::read_dir(repo_root) {
        let has_py_unittest = entries.flatten().any(|e| {
            let name = e.file_name();
            let s = name.to_string_lossy();
            s.starts_with("test_") && s.ends_with(".py")
        });
        if has_py_unittest {
            return ("Python (unittest)", "python3 -B -m unittest".into());
        }
    }
    ("Generic Git", String::new())
}

pub(crate) fn detect_repo_summary(repo_root: &Path) -> RepoSummary {
    let is_git_repo = repo_root.join(".git").exists();
    let (project_kind, suggested_test_cmd) = detect_default_test_command(repo_root);
    if !is_git_repo {
        return RepoSummary {
            is_git_repo: false,
            branch: "-".into(),
            dirty_count: 0,
            project_kind,
            suggested_test_cmd,
        };
    }

    let branch = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "HEAD".into());

    let dirty_count = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter(|l| !l.trim().is_empty())
                .count()
        })
        .unwrap_or(0);

    RepoSummary {
        is_git_repo: true,
        branch,
        dirty_count,
        project_kind,
        suggested_test_cmd,
    }
}

pub(super) fn live_event_color(event: &str) -> Color32 {
    match event {
        "verified" | "plan_ready" => ACCENT_GREEN,
        "paused_hitl" => ACCENT_AMBER,
        "failed" | "halted" | "cancelled" | "cancel_requested" | "sensor_degraded" => ACCENT_RED,
        "replanned" | "rolled_back" | "world_drift" => ACCENT_PURPLE,
        _ => ACCENT_CYAN,
    }
}

/// Computes out-of-repo default `(plan_state.json, memory.json)` paths inside `temp_dir()/omega-studio/`
/// so GUI runs never dirty the target repository's working tree.
pub(crate) fn default_artifact_paths_for_repo(repo_root: &Path) -> (PathBuf, PathBuf) {
    let raw_name = repo_root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("repo");
    let sanitized: String = raw_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dir = std::env::temp_dir()
        .join("omega-studio")
        .join(if sanitized.is_empty() {
            "repo".into()
        } else {
            sanitized
        });
    (dir.join("plan_state.json"), dir.join("memory.json"))
}

pub(super) fn short_outcome(outcome: &PlanRunOutcome) -> &'static str {
    match outcome {
        PlanRunOutcome::Completed => "Completed",
        PlanRunOutcome::PausedForHitl { .. } => "Paused for HITL Approval",
        PlanRunOutcome::Halted { .. } => "Halted by Policy",
        PlanRunOutcome::Failed { .. } => "Failed",
    }
}

pub(super) fn outcome_badge(outcome: &PlanRunOutcome) -> (&'static str, Color32, Color32) {
    match outcome {
        PlanRunOutcome::Completed => ("COMPLETED", ACCENT_GREEN, Color32::from_rgb(20, 48, 34)),
        PlanRunOutcome::PausedForHitl { .. } => {
            ("HITL APPROVAL", ACCENT_AMBER, Color32::from_rgb(56, 42, 16))
        }
        PlanRunOutcome::Halted { .. } => ("HALTED", ACCENT_RED, Color32::from_rgb(60, 22, 24)),
        PlanRunOutcome::Failed { .. } => ("FAILED", ACCENT_RED, Color32::from_rgb(60, 22, 24)),
    }
}

pub(super) fn truncate_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}
