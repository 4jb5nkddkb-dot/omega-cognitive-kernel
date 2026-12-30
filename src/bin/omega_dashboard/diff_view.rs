//! Embedded colored `git diff` & untracked-file reviewer for `omega-dashboard`.
//!
//! Collects real Git working-tree changes (both staged and unstaged vs `HEAD`),
//! newly created untracked files, and unpushed-commit diffs (`@{u}..HEAD`) when
//! the working tree is clean so operators can audit every line before approving
//! a fail-closed HITL action (`git_push`, etc.).

use crate::theme;
use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

const MAX_LINES_PER_FILE: usize = 350;
const MAX_UNTRACKED_BYTES: u64 = 64 * 1024;
const MAX_DIFF_FILES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiffFileKind {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
}

impl DiffFileKind {
    pub(crate) fn badge(self) -> (&'static str, Color32) {
        match self {
            Self::Modified => ("M", theme::ACCENT_AMBER),
            Self::Added => ("A", theme::ACCENT_GREEN),
            Self::Deleted => ("D", theme::ACCENT_RED),
            Self::Renamed => ("R", theme::ACCENT_CYAN),
            Self::Untracked => ("?", theme::ACCENT_PURPLE),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiffLineKind {
    FileHeader,
    HunkHeader,
    Added,
    Removed,
    Context,
    Meta,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiffLine {
    pub kind: DiffLineKind,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiffFileEntry {
    pub path: String,
    pub kind: DiffFileKind,
    pub additions: usize,
    pub deletions: usize,
    pub lines: Vec<DiffLine>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RepoDiffSnapshot {
    pub branch: Option<String>,
    pub head_short: Option<String>,
    pub diff_scope_label: String,
    pub unpushed_commits: Vec<String>,
    pub files: Vec<DiffFileEntry>,
    pub total_additions: usize,
    pub total_deletions: usize,
    pub truncated_files: usize,
    pub error: Option<String>,
}

pub(crate) fn classify_diff_line(line: &str) -> DiffLineKind {
    if line.starts_with("diff --git ") || line.starts_with("--- ") || line.starts_with("+++ ") {
        DiffLineKind::FileHeader
    } else if line.starts_with("@@") {
        DiffLineKind::HunkHeader
    } else if line.starts_with('+') {
        DiffLineKind::Added
    } else if line.starts_with('-') {
        DiffLineKind::Removed
    } else if line.starts_with("index ")
        || line.starts_with("new file mode")
        || line.starts_with("deleted file mode")
        || line.starts_with("rename from ")
        || line.starts_with("rename to ")
        || line.starts_with("similarity index")
        || line.starts_with("Binary files ")
        || line.starts_with("\\ No newline")
    {
        DiffLineKind::Meta
    } else {
        DiffLineKind::Context
    }
}

fn run_git_stdout(repo_root: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(repo_root)
        .output()
        .map_err(|e| format!("failed to run git {}: {e}", args.join(" ")))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if stderr.is_empty() {
            format!("git {} exited with {}", args.join(" "), output.status)
        } else {
            stderr
        })
    }
}

pub(crate) fn parse_unified_diff(raw: &str) -> Vec<DiffFileEntry> {
    let mut entries: Vec<DiffFileEntry> = Vec::new();
    let mut current: Option<DiffFileEntry> = None;

    for raw_line in raw.lines() {
        if let Some(rest) = raw_line.strip_prefix("diff --git ") {
            if let Some(prev) = current.take() {
                entries.push(prev);
            }
            let path = extract_diff_target_path(rest);
            current = Some(DiffFileEntry {
                path,
                kind: DiffFileKind::Modified,
                additions: 0,
                deletions: 0,
                lines: vec![DiffLine {
                    kind: DiffLineKind::FileHeader,
                    text: raw_line.to_string(),
                }],
                truncated: false,
            });
            continue;
        }

        if let Some(ref mut entry) = current {
            if raw_line.starts_with("new file mode") {
                entry.kind = DiffFileKind::Added;
            } else if raw_line.starts_with("deleted file mode") {
                entry.kind = DiffFileKind::Deleted;
            } else if raw_line.starts_with("rename to ") {
                entry.kind = DiffFileKind::Renamed;
                if let Some(renamed) = raw_line.strip_prefix("rename to ") {
                    entry.path = renamed.trim().to_string();
                }
            }

            let kind = classify_diff_line(raw_line);
            match kind {
                DiffLineKind::Added => entry.additions += 1,
                DiffLineKind::Removed => entry.deletions += 1,
                _ => {}
            }

            if entry.lines.len() < MAX_LINES_PER_FILE {
                entry.lines.push(DiffLine {
                    kind,
                    text: raw_line.to_string(),
                });
            } else {
                entry.truncated = true;
            }
        }
    }

    if let Some(prev) = current {
        entries.push(prev);
    }
    entries
}

fn extract_diff_target_path(diff_git_rest: &str) -> String {
    // Typical format: `a/path/to/file b/path/to/file` or quoted `"a/..." "b/..."`.
    if let Some(idx) = diff_git_rest.rfind(" b/") {
        return diff_git_rest[idx + 3..].trim_matches('"').to_string();
    }
    diff_git_rest
        .split_whitespace()
        .last()
        .unwrap_or(diff_git_rest)
        .trim_matches('"')
        .trim_start_matches("b/")
        .to_string()
}

fn build_untracked_entry(repo_root: &Path, rel_path: &str) -> DiffFileEntry {
    let full = repo_root.join(rel_path);
    let mut entry = DiffFileEntry {
        path: rel_path.to_string(),
        kind: DiffFileKind::Untracked,
        additions: 0,
        deletions: 0,
        lines: vec![
            DiffLine {
                kind: DiffLineKind::FileHeader,
                text: format!("diff --git a/{rel_path} b/{rel_path} (untracked new file)"),
            },
            DiffLine {
                kind: DiffLineKind::FileHeader,
                text: format!("+++ b/{rel_path}"),
            },
        ],
        truncated: false,
    };

    match std::fs::metadata(&full) {
        Ok(meta) if meta.len() > MAX_UNTRACKED_BYTES => {
            entry.lines.push(DiffLine {
                kind: DiffLineKind::Meta,
                text: format!(
                    "[new file too large for inline preview: {} bytes]",
                    meta.len()
                ),
            });
            entry.truncated = true;
        }
        Ok(_) => match std::fs::read(&full) {
            Ok(bytes) => {
                if bytes.contains(&0) {
                    entry.lines.push(DiffLine {
                        kind: DiffLineKind::Meta,
                        text: format!("[binary untracked file: {} bytes]", bytes.len()),
                    });
                } else {
                    let text = String::from_utf8_lossy(&bytes);
                    let total_lines = text.lines().count();
                    entry.lines.push(DiffLine {
                        kind: DiffLineKind::HunkHeader,
                        text: format!("@@ -0,0 +1,{total_lines} @@"),
                    });
                    for line in text.lines() {
                        entry.additions += 1;
                        if entry.lines.len() < MAX_LINES_PER_FILE {
                            entry.lines.push(DiffLine {
                                kind: DiffLineKind::Added,
                                text: format!("+{line}"),
                            });
                        } else {
                            entry.truncated = true;
                        }
                    }
                }
            }
            Err(err) => {
                entry.lines.push(DiffLine {
                    kind: DiffLineKind::Meta,
                    text: format!("[unreadable untracked file: {err}]"),
                });
            }
        },
        Err(err) => {
            entry.lines.push(DiffLine {
                kind: DiffLineKind::Meta,
                text: format!("[unable to stat untracked file: {err}]"),
            });
        }
    }

    entry
}

/// Collects tracked (`HEAD` working tree + index), untracked, and unpushed commit
/// diffs for `repo_root`. Never mutates the repository.
pub(crate) fn collect_repo_diff(repo_root: &Path) -> RepoDiffSnapshot {
    if !repo_root.exists() {
        return RepoDiffSnapshot {
            error: Some(format!(
                "Repository path '{}' does not exist.",
                repo_root.display()
            )),
            ..Default::default()
        };
    }

    let mut snap = RepoDiffSnapshot {
        branch: run_git_stdout(repo_root, &["rev-parse", "--abbrev-ref", "HEAD"])
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        head_short: run_git_stdout(repo_root, &["rev-parse", "--short", "HEAD"])
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        diff_scope_label: "Working tree vs HEAD".into(),
        ..Default::default()
    };

    if snap.branch.is_none() && snap.head_short.is_none() {
        // Verify whether this is even a Git repository.
        if let Err(err) = run_git_stdout(repo_root, &["rev-parse", "--is-inside-work-tree"]) {
            snap.error = Some(format!("Not a Git repository: {err}"));
            return snap;
        }
    }

    // Collect unpushed commits relative to configured upstream (best-effort).
    if let Ok(ahead) = run_git_stdout(repo_root, &["log", "--oneline", "-n", "12", "@{u}..HEAD"]) {
        snap.unpushed_commits = ahead
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();
    }

    // 1. Tracked diff (staged + unstaged) vs HEAD; fall back to `git diff` if unborn HEAD.
    let diff_raw = run_git_stdout(
        repo_root,
        &[
            "diff",
            "HEAD",
            "--unified=3",
            "--no-color",
            "--find-renames",
        ],
    )
    .or_else(|_| {
        run_git_stdout(
            repo_root,
            &["diff", "--unified=3", "--no-color", "--find-renames"],
        )
    });

    let mut by_path: BTreeMap<String, DiffFileEntry> = BTreeMap::new();
    match diff_raw {
        Ok(raw) => {
            for entry in parse_unified_diff(&raw) {
                by_path.insert(entry.path.clone(), entry);
            }
        }
        Err(err) => {
            snap.error = Some(err);
            return snap;
        }
    }

    // 2. Untracked new files (`?? <path>`) via porcelain status.
    if let Ok(status_out) = run_git_stdout(repo_root, &["status", "--porcelain=v1", "-uall"]) {
        for line in status_out.lines() {
            if let Some(rel) = line.strip_prefix("?? ") {
                let rel = rel.trim().trim_matches('"');
                if !rel.is_empty() && !by_path.contains_key(rel) {
                    let entry = build_untracked_entry(repo_root, rel);
                    by_path.insert(entry.path.clone(), entry);
                }
            }
        }
    }

    // 3. If working tree is completely clean but there are unpushed commits,
    //    show the diff between upstream and HEAD so `git_push` HITL review still shows code!
    if by_path.is_empty() && !snap.unpushed_commits.is_empty() {
        if let Ok(raw) = run_git_stdout(
            repo_root,
            &[
                "diff",
                "@{u}..HEAD",
                "--unified=3",
                "--no-color",
                "--find-renames",
            ],
        ) {
            for entry in parse_unified_diff(&raw) {
                by_path.insert(entry.path.clone(), entry);
            }
            if !by_path.is_empty() {
                snap.diff_scope_label = "Unpushed commits (@{u}..HEAD)".into();
            }
        }
    }

    // 4. Brand-new isolated branch (e.g. `omega/fix-*`) before its first push has no `@{u}`.
    //    Fall back to `<base>..HEAD` (`main` / `master`) or `HEAD~1..HEAD` so HITL reviewers
    //    can still audit the committed patch before approving `git_push`.
    if by_path.is_empty() {
        let current_branch = snap.branch.as_deref().unwrap_or("");
        let mut fallback_candidates: Vec<(String, String)> = Vec::new();
        for base in ["main", "master"] {
            if base != current_branch
                && run_git_stdout(repo_root, &["rev-parse", "--verify", "--quiet", base]).is_ok()
            {
                fallback_candidates.push((
                    format!("{base}..HEAD"),
                    format!("Branch commits ({base}..HEAD)"),
                ));
            }
        }
        fallback_candidates.push(("HEAD~1..HEAD".into(), "Latest commit (HEAD~1..HEAD)".into()));

        for (range, label) in fallback_candidates {
            if let Ok(raw) = run_git_stdout(
                repo_root,
                &[
                    "diff",
                    &range,
                    "--unified=3",
                    "--no-color",
                    "--find-renames",
                ],
            ) {
                for entry in parse_unified_diff(&raw) {
                    by_path.insert(entry.path.clone(), entry);
                }
                if !by_path.is_empty() {
                    snap.diff_scope_label = label;
                    if snap.unpushed_commits.is_empty() {
                        if let Ok(log_out) =
                            run_git_stdout(repo_root, &["log", "--oneline", "-n", "12", &range])
                        {
                            snap.unpushed_commits = log_out
                                .lines()
                                .map(str::trim)
                                .filter(|l| !l.is_empty())
                                .map(str::to_string)
                                .collect();
                        }
                    }
                    break;
                }
            }
        }
    }

    let total_files = by_path.len();
    for (idx, (_, entry)) in by_path.into_iter().enumerate() {
        snap.total_additions += entry.additions;
        snap.total_deletions += entry.deletions;
        if idx < MAX_DIFF_FILES {
            snap.files.push(entry);
        }
    }
    if total_files > MAX_DIFF_FILES {
        snap.truncated_files = total_files - MAX_DIFF_FILES;
    }

    snap
}

/// Renders the embedded colored Git diff reviewer panel.
/// Returns `true` if the user clicked the inline Refresh Diff button.
pub(crate) fn render_diff_viewer(
    ui: &mut egui::Ui,
    snapshot: &RepoDiffSnapshot,
    selected_file: &mut Option<String>,
) -> bool {
    let mut refresh_clicked = false;

    ui.horizontal_wrapped(|ui| {
        if let Some(ref branch) = snapshot.branch {
            let head = snapshot
                .head_short
                .as_deref()
                .map(|h| format!(" @ {h}"))
                .unwrap_or_default();
            theme::pill_badge(
                ui,
                &format!("git: {branch}{head}"),
                theme::ACCENT_CYAN,
                Color32::from_rgb(18, 42, 46),
            );
        }
        if !snapshot.diff_scope_label.is_empty() {
            theme::pill_badge(
                ui,
                &snapshot.diff_scope_label,
                theme::ACCENT_BLUE,
                Color32::from_rgb(20, 34, 58),
            );
        }
        theme::pill_badge(
            ui,
            &format!(
                "{} file(s)",
                snapshot.files.len() + snapshot.truncated_files
            ),
            theme::TEXT_PRIMARY,
            theme::BG_CARD_ALT,
        );
        theme::pill_badge(
            ui,
            &format!("+{}", snapshot.total_additions),
            theme::ACCENT_GREEN,
            Color32::from_rgb(18, 42, 28),
        );
        theme::pill_badge(
            ui,
            &format!("-{}", snapshot.total_deletions),
            theme::ACCENT_RED,
            Color32::from_rgb(48, 22, 26),
        );
        if ui.small_button("Refresh Diff").clicked() {
            refresh_clicked = true;
        }
    });

    if let Some(ref err) = snapshot.error {
        ui.add_space(6.0);
        ui.colored_label(theme::ACCENT_RED, format!("Diff error: {err}"));
        return refresh_clicked;
    }

    if !snapshot.unpushed_commits.is_empty() {
        ui.add_space(6.0);
        egui::Frame::NONE
            .fill(Color32::from_rgb(24, 34, 52))
            .stroke(Stroke::new(1.0, theme::ACCENT_BLUE.linear_multiply(0.45)))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(format!(
                        "Unpushed commits ahead of upstream ({}):",
                        snapshot.unpushed_commits.len()
                    ))
                    .size(11.5)
                    .strong()
                    .color(theme::ACCENT_BLUE),
                );
                for commit in snapshot.unpushed_commits.iter().take(5) {
                    ui.monospace(RichText::new(commit).size(11.0).color(theme::TEXT_PRIMARY));
                }
            });
    }

    if snapshot.files.is_empty() {
        ui.add_space(10.0);
        egui::Frame::NONE
            .fill(theme::BG_CARD_ALT)
            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                ui.label(
                    RichText::new("Working tree matches HEAD — no uncommitted diff to display.")
                        .color(theme::TEXT_MUTED),
                );
            });
        return refresh_clicked;
    }

    // Clear stale file filter if the file is no longer in the snapshot.
    if let Some(ref sel) = selected_file {
        if !snapshot.files.iter().any(|f| &f.path == sel) {
            *selected_file = None;
        }
    }

    ui.add_space(6.0);
    // File selector strip.
    ui.horizontal_wrapped(|ui| {
        let all_selected = selected_file.is_none();
        if ui
            .selectable_label(all_selected, format!("All ({})", snapshot.files.len()))
            .clicked()
        {
            *selected_file = None;
        }
        for file in &snapshot.files {
            let (badge, badge_color) = file.kind.badge();
            let is_sel = selected_file.as_deref() == Some(file.path.as_str());
            let label = RichText::new(format!(
                "[{badge}] {} (+{}/-{})",
                file.path, file.additions, file.deletions
            ))
            .size(11.5)
            .color(if is_sel {
                theme::TEXT_PRIMARY
            } else {
                badge_color
            });
            if ui.selectable_label(is_sel, label).clicked() {
                *selected_file = Some(file.path.clone());
            }
        }
    });

    if snapshot.truncated_files > 0 {
        ui.label(
            RichText::new(format!(
                "… {} additional changed file(s) omitted for UI responsiveness.",
                snapshot.truncated_files
            ))
            .small()
            .color(theme::ACCENT_AMBER),
        );
    }

    ui.add_space(6.0);
    egui::ScrollArea::both()
        .id_salt("agent_v6_colored_diff_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for file in &snapshot.files {
                if let Some(ref sel) = selected_file {
                    if &file.path != sel {
                        continue;
                    }
                }
                render_single_file_diff(ui, file);
                ui.add_space(8.0);
            }
        });

    refresh_clicked
}

fn render_single_file_diff(ui: &mut egui::Ui, file: &DiffFileEntry) {
    let (badge, badge_color) = file.kind.badge();
    egui::Frame::NONE
        .fill(Color32::from_rgb(14, 18, 26))
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.monospace(
                    RichText::new(format!("[{badge}]"))
                        .strong()
                        .color(badge_color),
                );
                ui.monospace(
                    RichText::new(&file.path)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                );
                ui.monospace(
                    RichText::new(format!("+{}", file.additions))
                        .small()
                        .color(theme::ACCENT_GREEN),
                );
                ui.monospace(
                    RichText::new(format!("-{}", file.deletions))
                        .small()
                        .color(theme::ACCENT_RED),
                );
            });
            ui.separator();

            for line in &file.lines {
                let (fg, bg) = match line.kind {
                    DiffLineKind::Added => {
                        (theme::ACCENT_GREEN, Some(Color32::from_rgb(17, 38, 26)))
                    }
                    DiffLineKind::Removed => {
                        (theme::ACCENT_RED, Some(Color32::from_rgb(46, 20, 24)))
                    }
                    DiffLineKind::HunkHeader => {
                        (theme::ACCENT_CYAN, Some(Color32::from_rgb(20, 32, 46)))
                    }
                    DiffLineKind::FileHeader => (theme::ACCENT_BLUE, None),
                    DiffLineKind::Meta => (theme::TEXT_MUTED, None),
                    DiffLineKind::Context => (theme::TEXT_PRIMARY, None),
                };

                let text = RichText::new(&line.text).monospace().size(11.5).color(fg);
                if let Some(fill) = bg {
                    egui::Frame::NONE
                        .fill(fill)
                        .inner_margin(Margin::symmetric(4, 1))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.add(egui::Label::new(text).extend());
                        });
                } else {
                    ui.add(egui::Label::new(text).extend());
                }
            }

            if file.truncated {
                ui.label(
                    RichText::new(format!(
                        "… diff truncated after {MAX_LINES_PER_FILE} lines for responsiveness."
                    ))
                    .small()
                    .color(theme::ACCENT_AMBER),
                );
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn git_ok(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .expect("spawn git");
        assert!(status.success(), "git {args:?} failed");
    }

    #[test]
    fn collects_modified_and_untracked_files_with_accurate_line_counts() {
        let tmp = make_temp_dir("omega-gui-diff");
        git_ok(&tmp, &["init", "-q"]);
        git_ok(&tmp, &["config", "user.email", "diff@example.com"]);
        git_ok(&tmp, &["config", "user.name", "Omega Diff Test"]);
        fs::write(tmp.join("calc.py"), "def add_one(x):\n    return x + 2\n").unwrap();
        git_ok(&tmp, &["add", "."]);
        git_ok(&tmp, &["commit", "-q", "-m", "initial"]);

        // Modify tracked file and create a new untracked file.
        fs::write(tmp.join("calc.py"), "def add_one(x):\n    return x + 1\n").unwrap();
        fs::write(tmp.join("notes.txt"), "line 1\nline 2\n").unwrap();

        let snap = collect_repo_diff(&tmp);
        assert!(snap.error.is_none(), "unexpected error: {:?}", snap.error);
        assert!(snap.branch.is_some());
        assert!(snap.head_short.is_some());
        assert_eq!(snap.files.len(), 2);

        let calc = snap
            .files
            .iter()
            .find(|f| f.path == "calc.py")
            .expect("calc.py diff");
        assert_eq!(calc.kind, DiffFileKind::Modified);
        assert_eq!(calc.additions, 1);
        assert_eq!(calc.deletions, 1);
        assert!(calc
            .lines
            .iter()
            .any(|l| l.kind == DiffLineKind::HunkHeader && l.text.starts_with("@@")));
        assert!(calc
            .lines
            .iter()
            .any(|l| l.kind == DiffLineKind::Added && l.text.contains("return x + 1")));
        assert!(calc
            .lines
            .iter()
            .any(|l| l.kind == DiffLineKind::Removed && l.text.contains("return x + 2")));

        let notes = snap
            .files
            .iter()
            .find(|f| f.path == "notes.txt")
            .expect("notes.txt untracked");
        assert_eq!(notes.kind, DiffFileKind::Untracked);
        assert_eq!(notes.additions, 2);
        assert_eq!(notes.deletions, 0);
        assert_eq!(snap.total_additions, 3);
        assert_eq!(snap.total_deletions, 1);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn falls_back_to_unpushed_commit_diff_when_working_tree_is_clean() {
        let tmp = make_temp_dir("omega-gui-diff-ahead");
        let bare = tmp.join("remote.git");
        let repo = tmp.join("repo");
        fs::create_dir_all(&bare).unwrap();
        fs::create_dir_all(&repo).unwrap();

        git_ok(&bare, &["init", "--bare", "-q"]);
        git_ok(&repo, &["init", "-q"]);
        git_ok(&repo, &["config", "user.email", "diff@example.com"]);
        git_ok(&repo, &["config", "user.name", "Omega Diff Test"]);
        git_ok(
            &repo,
            &["remote", "add", "origin", bare.to_str().expect("utf8")],
        );

        fs::write(repo.join("lib.rs"), "pub fn v() -> i32 { 1 }\n").unwrap();
        git_ok(&repo, &["add", "."]);
        git_ok(&repo, &["commit", "-q", "-m", "initial"]);
        let branch = run_git_stdout(&repo, &["rev-parse", "--abbrev-ref", "HEAD"])
            .unwrap()
            .trim()
            .to_string();
        git_ok(&repo, &["push", "-q", "-u", "origin", &branch]);

        // Commit a fix locally without pushing yet.
        fs::write(repo.join("lib.rs"), "pub fn v() -> i32 { 2 }\n").unwrap();
        git_ok(&repo, &["add", "lib.rs"]);
        git_ok(&repo, &["commit", "-q", "-m", "fix v()"]);

        let snap = collect_repo_diff(&repo);
        assert!(snap.error.is_none());
        assert_eq!(snap.unpushed_commits.len(), 1);
        assert!(snap.diff_scope_label.contains("Unpushed"));
        assert_eq!(snap.files.len(), 1);
        assert_eq!(snap.files[0].path, "lib.rs");
        assert_eq!(snap.files[0].additions, 1);
        assert_eq!(snap.files[0].deletions, 1);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn falls_back_to_branch_commits_when_isolated_branch_has_no_upstream() {
        let tmp = make_temp_dir("omega-gui-diff-isolated-branch");
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();

        git_ok(&repo, &["init", "-q"]);
        git_ok(&repo, &["config", "user.email", "diff@example.com"]);
        git_ok(&repo, &["config", "user.name", "Omega Diff Test"]);
        git_ok(&repo, &["checkout", "-q", "-b", "main"]);
        fs::write(repo.join("billing.py"), "return price + qty\n").unwrap();
        git_ok(&repo, &["add", "."]);
        git_ok(&repo, &["commit", "-q", "-m", "initial"]);

        // Switch to a brand-new isolated branch with no remote/upstream and auto-commit fix.
        git_ok(&repo, &["checkout", "-q", "-b", "omega/fix-local-branch"]);
        fs::write(repo.join("billing.py"), "return price * qty\n").unwrap();
        git_ok(&repo, &["add", "billing.py"]);
        git_ok(&repo, &["commit", "-q", "-m", "fix: multiply price * qty"]);

        let snap = collect_repo_diff(&repo);
        assert!(snap.error.is_none());
        assert_eq!(snap.diff_scope_label, "Branch commits (main..HEAD)");
        assert_eq!(snap.unpushed_commits.len(), 1);
        assert_eq!(snap.files.len(), 1);
        assert_eq!(snap.files[0].path, "billing.py");
        assert_eq!(snap.files[0].additions, 1);
        assert_eq!(snap.files[0].deletions, 1);

        let _ = fs::remove_dir_all(&tmp);
    }
}
