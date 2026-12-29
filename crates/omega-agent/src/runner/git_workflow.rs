//! Git repository initialization, same-branch follow-up diff context, and PR summary helpers.

use crate::executor::PlanRunReport;
use omega_core::{OmegaError, Result};
use std::fmt::Write as _;
use std::path::Path;

const MAX_FOLLOW_UP_DIFF_BYTES: usize = 6 * 1024;

fn run_git_capture(dir: &Path, args: &[&str]) -> std::result::Result<String, String> {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| format!("failed to spawn git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Err(if stderr.is_empty() { stdout } else { stderr })
    }
}

/// Safely initializes a non-Git local folder as a Git repository with an initial baseline
/// commit so `omega-agent` / `Agent Studio` checkpoint rollback works immediately.
///
/// Fails closed if `dir` does not exist, is not a directory, or already contains `.git`.
pub fn init_git_repository(dir: &Path) -> Result<String> {
    if !dir.is_dir() {
        return Err(OmegaError::Config(format!(
            "'{}' is not an existing directory",
            dir.display()
        )));
    }
    if dir.join(".git").exists() {
        return Err(OmegaError::Config(format!(
            "'{}' is already a Git repository",
            dir.display()
        )));
    }

    run_git_capture(dir, &["init"])
        .map_err(|e| OmegaError::Persist(format!("git init failed: {e}")))?;

    // Ensure repo-local author metadata exists when the host has no global git config.
    if run_git_capture(dir, &["config", "user.name"])
        .map(|s| s.trim().is_empty())
        .unwrap_or(true)
    {
        let _ = run_git_capture(dir, &["config", "user.name", "Omega Operator"]);
    }
    if run_git_capture(dir, &["config", "user.email"])
        .map(|s| s.trim().is_empty())
        .unwrap_or(true)
    {
        let _ = run_git_capture(dir, &["config", "user.email", "omega@localhost"]);
    }

    run_git_capture(dir, &["add", "-A"])
        .map_err(|e| OmegaError::Persist(format!("git add -A failed: {e}")))?;
    run_git_capture(
        dir,
        &[
            "commit",
            "--allow-empty",
            "-m",
            "chore: initial baseline before Omega Studio",
        ],
    )
    .map_err(|e| OmegaError::Persist(format!("git commit baseline failed: {e}")))?;

    let branch = run_git_capture(dir, &["rev-parse", "--abbrev-ref", "HEAD"])
        .unwrap_or_else(|_| "main".into());
    Ok(branch.trim().to_string())
}

/// Collects a bounded follow-up context block (current branch, `git status`, recent diff,
/// and optional prior run outcome) so multi-turn follow-up refinements edit cleanly on top
/// of previous work on the same branch.
pub fn collect_follow_up_context(
    repo_root: &Path,
    prior_objective: Option<&str>,
    prior_report: Option<&PlanRunReport>,
) -> Result<String> {
    if !repo_root.join(".git").exists() {
        return Err(OmegaError::Config(format!(
            "'{}' is not a Git repository",
            repo_root.display()
        )));
    }

    let branch = run_git_capture(repo_root, &["rev-parse", "--abbrev-ref", "HEAD"])
        .unwrap_or_else(|_| "HEAD".into());
    let status = run_git_capture(repo_root, &["status", "--short"]).unwrap_or_default();
    let mut diff = run_git_capture(repo_root, &["diff", "HEAD", "--unified=2"]).unwrap_or_default();
    let mut diff_source = "working tree vs HEAD";
    if diff.trim().is_empty() {
        if let Ok(last_commit_diff) =
            run_git_capture(repo_root, &["diff", "HEAD~1..HEAD", "--unified=2"])
        {
            if !last_commit_diff.trim().is_empty() {
                diff = last_commit_diff;
                diff_source = "latest commit (HEAD~1..HEAD)";
            }
        }
    }

    let mut out = String::new();
    let _ = writeln!(out, "Current branch: {}", branch.trim());
    if let Some(obj) = prior_objective.map(str::trim).filter(|s| !s.is_empty()) {
        let _ = writeln!(out, "Prior iteration goal: {obj}");
    }
    if let Some(rep) = prior_report {
        let _ = writeln!(
            out,
            "Prior run outcome: {:?} (steps={}, replans={}, rollbacks={}, tokens={})",
            rep.outcome,
            rep.steps_executed,
            rep.replans_applied,
            rep.rollbacks_performed,
            rep.reasoning_ledger.total_tokens
        );
    }
    if !status.trim().is_empty() {
        let _ = writeln!(out, "Working tree status:\n{}", status.trim());
    }
    if !diff.trim().is_empty() {
        let clipped = if diff.len() > MAX_FOLLOW_UP_DIFF_BYTES {
            let mut end = MAX_FOLLOW_UP_DIFF_BYTES;
            while end > 0 && !diff.is_char_boundary(end) {
                end -= 1;
            }
            format!(
                "{}…\n[diff truncated to {MAX_FOLLOW_UP_DIFF_BYTES} bytes]",
                &diff[..end]
            )
        } else {
            diff
        };
        let _ = writeln!(
            out,
            "Recent changes ({diff_source}):\n```diff\n{}\n```",
            clipped.trim()
        );
    }
    Ok(out)
}

/// Builds a concise, ready-to-paste Markdown Pull Request description summarizing
/// the completed repository fix run, git diff stats, verification command, and usage.
pub fn build_pr_summary_markdown(
    repo_root: &Path,
    report: &PlanRunReport,
    objective: &str,
    test_command: &[String],
) -> String {
    let branch = run_git_capture(repo_root, &["rev-parse", "--abbrev-ref", "HEAD"])
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "HEAD".into());
    let mut diff_stat = run_git_capture(repo_root, &["diff", "--stat", "HEAD"]).unwrap_or_default();
    if diff_stat.trim().is_empty() {
        if let Ok(committed) = run_git_capture(repo_root, &["diff", "--stat", "HEAD~1..HEAD"]) {
            if !committed.trim().is_empty() {
                diff_stat = committed;
            }
        }
    }
    let outcome_label = match &report.outcome {
        crate::executor::PlanRunOutcome::Completed => "Completed (all tests verified)".to_string(),
        crate::executor::PlanRunOutcome::PausedForHitl { node_id, reason } => {
            format!("Paused for HITL approval at `{node_id}` ({reason})")
        }
        crate::executor::PlanRunOutcome::Halted { node_id, reason } => {
            format!("Halted at `{node_id}` ({reason})")
        }
        crate::executor::PlanRunOutcome::Failed { node_id, reason } => {
            format!("Failed at `{node_id}` ({reason})")
        }
    };
    let cost_usd = report.reasoning_ledger.total_cost_micros as f64 / 1_000_000.0;
    let test_cmd_display = if test_command.is_empty() {
        "(not specified)".to_string()
    } else {
        test_command.join(" ")
    };

    let mut md = String::new();
    let _ = writeln!(md, "## Summary\n");
    let _ = writeln!(md, "{}\n", objective.trim());
    let _ = writeln!(md, "- **Branch:** `{branch}`");
    let _ = writeln!(md, "- **Outcome:** {outcome_label}");
    let _ = writeln!(
        md,
        "- **Execution stats:** {} step(s), {} replan(s), {} rollback(s)",
        report.steps_executed, report.replans_applied, report.rollbacks_performed
    );
    let _ = writeln!(
        md,
        "- **LLM usage:** {} tokens (${cost_usd:.4} est.)\n",
        report.reasoning_ledger.total_tokens
    );
    if !diff_stat.trim().is_empty() {
        let _ = writeln!(md, "## Changed Files\n");
        let _ = writeln!(md, "```text\n{}\n```\n", diff_stat.trim());
    }
    let _ = writeln!(md, "## Verification\n");
    let _ = writeln!(md, "- `{test_cmd_display}`");
    md
}
