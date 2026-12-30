//! Fail-closed one-click GitHub Pull Request creation via direct `gh pr create` argv (`v6.9`).
//!
//! Security & HITL invariants:
//! - Defaults to `dry_run = true` and `confirmed = false`: never mutates GitHub without
//!   explicit operator confirmation (`dry_run = false && confirmed = true`)
//! - Validates `repo_root` as a real Git repository via [`GitRepoHandler::new`]
//! - Refuses creating PRs from detached `HEAD` or protected branches (`main` / `master`)
//! - Validates `head` and `base` refs via [`validate_safe_git_ref`] (blocks flag injection,
//!   path traversal, whitespace, and control characters)
//! - Passes all options as `--flag=value` direct argv to `Command::new("gh")` (never spawns a
//!   shell) and pipes the PR body safely over stdin via `--body-file=-`

use crate::repo_fix::{validate_safe_git_ref, GitRepoHandler};
use omega_core::{OmegaError, Result};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Maximum Pull Request title length in bytes.
pub const MAX_PR_TITLE_BYTES: usize = 256;
/// Maximum Pull Request body length in bytes (`64 KiB`).
pub const MAX_PR_BODY_BYTES: usize = 64 * 1024;

/// Options controlling fail-closed GitHub PR creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubPrCreateOptions {
    /// Optional PR title (defaults to latest commit subject when `None` or blank).
    pub title: Option<String>,
    /// Optional Markdown PR body (defaults to a git branch/diff summary when `None` or blank).
    pub body: Option<String>,
    /// Optional target base branch (defaults to repository default branch when `None`).
    pub base: Option<String>,
    /// Optional head branch (defaults to currently checked-out branch; rejects `main`/`master`/`HEAD`).
    pub head: Option<String>,
    /// Open the PR as a draft (`--draft`).
    pub draft: bool,
    /// When `true` (default), validates inputs and returns exact command preview without invoking `gh`.
    pub dry_run: bool,
    /// Explicit HITL operator confirmation required whenever `dry_run == false`.
    pub confirmed: bool,
}

impl Default for GitHubPrCreateOptions {
    fn default() -> Self {
        Self {
            title: None,
            body: None,
            base: None,
            head: None,
            draft: false,
            dry_run: true,
            confirmed: false,
        }
    }
}

/// Structured result returned by [`create_github_pr`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubPrCreateReport {
    /// Whether this call ran in dry-run preview mode (`true`) or invoked `gh pr create` (`false`).
    pub dry_run: bool,
    /// Validated head branch name.
    pub head_branch: String,
    /// Optional validated base branch name.
    pub base_branch: Option<String>,
    /// Validated PR title.
    pub title: String,
    /// Validated PR Markdown body (truncated only if displayed; full body sent via stdin).
    pub body_preview: String,
    /// Exact direct argv vector (`["gh", "pr", "create", ...]`) previewed or executed.
    pub command_preview: Vec<String>,
    /// Parsed GitHub Pull Request URL when `gh pr create` succeeds.
    pub pr_url: Option<String>,
    /// Raw stdout returned by `gh` (empty in dry-run mode).
    pub stdout: String,
}

fn run_git_capture(dir: &Path, args: &[&str]) -> std::result::Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|err| format!("failed to spawn git: {err}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Err(if stderr.is_empty() { stdout } else { stderr })
    }
}

fn validate_pr_head_branch(head: &str) -> Result<String> {
    let trimmed = head.trim();
    validate_safe_git_ref("head branch", trimmed)?;
    if trimmed.eq_ignore_ascii_case("main")
        || trimmed.eq_ignore_ascii_case("master")
        || trimmed == "HEAD"
    {
        return Err(OmegaError::ExecutionBlocked(format!(
            "refusing to open PR from protected/detached head branch '{trimmed}'; switch to an isolated feature/fix branch first"
        )));
    }
    Ok(trimmed.to_string())
}

fn validate_pr_title(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(OmegaError::Config("PR title must not be empty".into()));
    }
    if trimmed.len() > MAX_PR_TITLE_BYTES {
        return Err(OmegaError::Config(format!(
            "PR title exceeds maximum length ({} > {MAX_PR_TITLE_BYTES} bytes)",
            trimmed.len()
        )));
    }
    if trimmed
        .chars()
        .any(|c| c == '\0' || c == '\n' || c == '\r' || c.is_control())
    {
        return Err(OmegaError::Config(
            "PR title must be single-line and contain no control characters".into(),
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_pr_body(raw: &str) -> Result<String> {
    if raw.len() > MAX_PR_BODY_BYTES {
        return Err(OmegaError::Config(format!(
            "PR body exceeds maximum length ({} > {MAX_PR_BODY_BYTES} bytes)",
            raw.len()
        )));
    }
    if raw.contains('\0') {
        return Err(OmegaError::Config(
            "PR body must not contain NUL bytes".into(),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(OmegaError::Config("PR body must not be empty".into()));
    }
    Ok(trimmed.to_string())
}

fn default_pr_title(repo_root: &Path, head_branch: &str) -> String {
    if let Ok(subject) = run_git_capture(repo_root, &["log", "-1", "--pretty=%s"]) {
        let s = subject.trim();
        if !s.is_empty()
            && s.len() <= MAX_PR_TITLE_BYTES
            && !s.chars().any(|c| c.is_control() || c == '\0')
        {
            return s.to_string();
        }
    }
    format!("fix: verified changes from {head_branch}")
}

fn default_pr_body(repo_root: &Path, head_branch: &str) -> String {
    let diff_stat = run_git_capture(repo_root, &["diff", "--stat", "HEAD~1..HEAD"])
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            run_git_capture(repo_root, &["diff", "--stat", "HEAD"])
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_default();
    let commits = run_git_capture(repo_root, &["log", "-n", "5", "--oneline"]).unwrap_or_default();

    let mut body = format!("## Summary\n\nChanges prepared on branch `{head_branch}`.\n");
    if !commits.trim().is_empty() {
        body.push_str("\n## Recent Commits\n\n```text\n");
        body.push_str(commits.trim());
        body.push_str("\n```\n");
    }
    if !diff_stat.trim().is_empty() {
        body.push_str("\n## Changed Files\n\n```text\n");
        body.push_str(diff_stat.trim());
        body.push_str("\n```\n");
    }
    body
}

fn extract_pr_url(stdout: &str) -> Option<String> {
    stdout
        .split_whitespace()
        .find(|tok| tok.starts_with("https://") && tok.contains("/pull/"))
        .map(ToString::to_string)
}

/// Validates inputs and either previews (`dry_run = true`) or executes (`dry_run = false && confirmed = true`)
/// GitHub Pull Request creation via direct `gh pr create` argv without invoking a shell.
pub fn create_github_pr(
    repo_root: &Path,
    opts: &GitHubPrCreateOptions,
) -> Result<GitHubPrCreateReport> {
    let handler = GitRepoHandler::new(repo_root)?;
    let root = handler.repo_root();

    let head_raw = match opts
        .head
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(h) => h.to_string(),
        None => run_git_capture(root, &["rev-parse", "--abbrev-ref", "HEAD"])
            .map(|s| s.trim().to_string())
            .map_err(|err| {
                OmegaError::Persist(format!("failed to detect current git branch: {err}"))
            })?,
    };
    let head_branch = validate_pr_head_branch(&head_raw)?;

    let base_branch = match opts
        .base
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(b) => {
            validate_safe_git_ref("base branch", b)?;
            if b == head_branch {
                return Err(OmegaError::Config(format!(
                    "base branch '{b}' must differ from head branch '{head_branch}'"
                )));
            }
            Some(b.to_string())
        }
        None => None,
    };

    let title_raw = match opts
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(t) => t.to_string(),
        None => default_pr_title(root, &head_branch),
    };
    let title = validate_pr_title(&title_raw)?;

    let body_raw = match opts
        .body
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(b) => b.to_string(),
        None => default_pr_body(root, &head_branch),
    };
    let body = validate_pr_body(&body_raw)?;

    let mut gh_args = vec![
        "pr".to_string(),
        "create".to_string(),
        format!("--title={title}"),
        "--body-file=-".to_string(),
        format!("--head={head_branch}"),
    ];
    if let Some(ref base) = base_branch {
        gh_args.push(format!("--base={base}"));
    }
    if opts.draft {
        gh_args.push("--draft".to_string());
    }

    let mut command_preview = Vec::with_capacity(gh_args.len() + 1);
    command_preview.push("gh".to_string());
    command_preview.extend(gh_args.iter().cloned());

    if opts.dry_run {
        return Ok(GitHubPrCreateReport {
            dry_run: true,
            head_branch,
            base_branch,
            title,
            body_preview: body,
            command_preview,
            pr_url: None,
            stdout: String::new(),
        });
    }

    if !opts.confirmed {
        return Err(OmegaError::ExecutionBlocked(
            "GitHub PR creation is gated fail-closed behind explicit HITL confirmation (set confirmed=true / --confirm, or use dry_run=true to preview)".into(),
        ));
    }

    let mut child = Command::new("gh")
        .args(&gh_args)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| {
            OmegaError::ExecutionBlocked(format!(
                "failed to spawn `gh` CLI (ensure GitHub CLI is installed and authenticated): {err}"
            ))
        })?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(body.as_bytes()).map_err(|err| {
            OmegaError::Persist(format!("failed to write PR body to `gh` stdin: {err}"))
        })?;
    }

    let output = child
        .wait_with_output()
        .map_err(|err| OmegaError::ExecutionBlocked(format!("failed waiting for `gh`: {err}")))?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !output.status.success() {
        let detail = if stderr.is_empty() { &stdout } else { &stderr };
        return Err(OmegaError::ExecutionBlocked(format!(
            "`gh pr create` exited with status {}: {detail}",
            output.status
        )));
    }

    let pr_url = extract_pr_url(&stdout);
    Ok(GitHubPrCreateReport {
        dry_run: false,
        head_branch,
        base_branch,
        title,
        body_preview: body,
        command_preview,
        pr_url,
        stdout,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_branch_repo(branch: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "omega-gh-pr-unit-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        assert!(run_git_capture(&dir, &["init", "-q"]).is_ok());
        assert!(run_git_capture(&dir, &["config", "user.email", "pr@omega.local"]).is_ok());
        assert!(run_git_capture(&dir, &["config", "user.name", "Omega PR Test"]).is_ok());
        fs::write(dir.join("lib.rs"), "pub fn ok() -> bool { true }\n").unwrap();
        assert!(run_git_capture(&dir, &["add", "."]).is_ok());
        assert!(run_git_capture(&dir, &["commit", "-q", "-m", "init"]).is_ok());
        if !branch.is_empty() {
            assert!(run_git_capture(&dir, &["checkout", "-q", "-b", branch]).is_ok());
            fs::write(dir.join("lib.rs"), "pub fn ok() -> bool { !false }\n").unwrap();
            assert!(run_git_capture(&dir, &["add", "."]).is_ok());
            assert!(run_git_capture(&dir, &["commit", "-q", "-m", "fix: tighten check"]).is_ok());
        }
        dir
    }

    #[test]
    fn dry_run_builds_safe_argv_and_non_confirmed_live_run_fails_closed() {
        let repo = make_branch_repo("omega/fix-pr-unit");
        let report = create_github_pr(
            &repo,
            &GitHubPrCreateOptions {
                title: Some("fix: safe PR preview".into()),
                body: Some("## Summary\n\nVerified.".into()),
                base: Some("main".into()),
                head: None,
                draft: true,
                dry_run: true,
                confirmed: false,
            },
        )
        .expect("dry run preview");
        assert!(report.dry_run);
        assert_eq!(report.head_branch, "omega/fix-pr-unit");
        assert_eq!(report.base_branch.as_deref(), Some("main"));
        assert_eq!(
            report.command_preview,
            vec![
                "gh",
                "pr",
                "create",
                "--title=fix: safe PR preview",
                "--body-file=-",
                "--head=omega/fix-pr-unit",
                "--base=main",
                "--draft",
            ]
        );

        // Live execution without confirmed=true MUST fail closed.
        let unconfirmed = create_github_pr(
            &repo,
            &GitHubPrCreateOptions {
                dry_run: false,
                confirmed: false,
                ..Default::default()
            },
        )
        .expect_err("must require explicit confirmation");
        assert!(unconfirmed.to_string().contains("confirmation"));

        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn rejects_protected_head_flag_injection_and_control_char_titles() {
        let repo = make_branch_repo("omega/fix-validate");

        // Protected head branches rejected.
        for bad_head in ["main", "master", "HEAD", "-evil", "a..b"] {
            assert!(
                create_github_pr(
                    &repo,
                    &GitHubPrCreateOptions {
                        head: Some(bad_head.into()),
                        ..Default::default()
                    }
                )
                .is_err(),
                "expected head '{bad_head}' to be rejected"
            );
        }

        // Flag injection in base rejected.
        for bad_base in ["--repo=evil/repo", "-f", "a..b", "bad space"] {
            assert!(
                create_github_pr(
                    &repo,
                    &GitHubPrCreateOptions {
                        base: Some(bad_base.into()),
                        ..Default::default()
                    }
                )
                .is_err(),
                "expected base '{bad_base}' to be rejected"
            );
        }

        // Multi-line or NUL title rejected.
        assert!(create_github_pr(
            &repo,
            &GitHubPrCreateOptions {
                title: Some("line1\nline2".into()),
                ..Default::default()
            }
        )
        .is_err());

        let _ = fs::remove_dir_all(&repo);
    }
}
