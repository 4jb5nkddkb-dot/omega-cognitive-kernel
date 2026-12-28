//! Canonical path-containment validation, safe file listing, and literal repository search.

use super::RepoSearchMatch;
use omega_core::{OmegaError, Result};
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Hard ceiling for [`super::RepoFixAction::ListFiles`] entries per call.
pub(super) const MAX_LIST_ENTRIES_HARD_CAP: usize = 512;
/// Hard ceiling for [`super::RepoFixAction::SearchRepo`] matches per call.
pub(super) const MAX_SEARCH_MATCHES_HARD_CAP: usize = 100;
/// Maximum file size scanned by [`super::RepoFixAction::SearchRepo`] (skips oversized/binary assets).
const MAX_SEARCH_FILE_BYTES: u64 = 256 * 1024;
/// Maximum line snippet length emitted per [`RepoSearchMatch`].
const MAX_SEARCH_SNIPPET_CHARS: usize = 240;

/// Directory names skipped during safe repository listing and text search.
const IGNORED_REPO_WALK_DIRS: &[&str] = &[
    ".git",
    ".omega-runtime",
    ".omega-panel",
    "target",
    "node_modules",
    "__pycache__",
    ".venv",
    "venv",
    "dist",
    "build",
];

pub(super) fn verify_canonical_inside_repo(
    repo_root: &Path,
    canonical: &Path,
    label: &str,
) -> Result<()> {
    let rel_canonical = canonical.strip_prefix(repo_root).map_err(|_| {
        OmegaError::ExecutionBlocked(format!("symlink/path escape detected for '{label}'"))
    })?;
    if rel_canonical
        .components()
        .any(|c| matches!(c, Component::Normal(seg) if seg == ".git"))
    {
        return Err(OmegaError::ExecutionBlocked(format!(
            "canonical path resolving into .git internals rejected for '{label}'"
        )));
    }
    Ok(())
}

pub(super) fn resolve_safe_path(repo_root: &Path, relative_path: &str) -> Result<PathBuf> {
    let rel = Path::new(relative_path);
    if relative_path.trim().is_empty() || rel.is_absolute() {
        return Err(OmegaError::ExecutionBlocked(format!(
            "path '{relative_path}' must be non-empty and relative to repo_root"
        )));
    }
    for comp in rel.components() {
        match comp {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(OmegaError::ExecutionBlocked(format!(
                    "path traversal rejected for '{relative_path}'"
                )));
            }
            Component::Normal(seg) if seg == ".git" => {
                return Err(OmegaError::ExecutionBlocked(format!(
                    "direct .git mutation/access rejected for '{relative_path}'"
                )));
            }
            _ => {}
        }
    }

    let joined = repo_root.join(rel);
    // Reject symlinks directly at target path to close symlink-to-.git and TOCTOU escapes.
    if let Ok(meta) = fs::symlink_metadata(&joined) {
        if meta.file_type().is_symlink() {
            return Err(OmegaError::ExecutionBlocked(format!(
                "symlink target rejected for '{relative_path}'"
            )));
        }
    }

    let canonical = fs::canonicalize(&joined).map_err(|err| {
        OmegaError::ExecutionBlocked(format!(
            "cannot resolve repository path '{}': {err}",
            relative_path
        ))
    })?;
    verify_canonical_inside_repo(repo_root, &canonical, relative_path)?;
    Ok(canonical)
}

pub(super) fn resolve_safe_new_path(repo_root: &Path, relative_path: &str) -> Result<PathBuf> {
    let rel = Path::new(relative_path);
    if relative_path.trim().is_empty() || rel.is_absolute() {
        return Err(OmegaError::ExecutionBlocked(format!(
            "path '{relative_path}' must be non-empty and relative to repo_root"
        )));
    }
    let mut normal_segments = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(OmegaError::ExecutionBlocked(format!(
                    "path traversal rejected for '{relative_path}'"
                )));
            }
            Component::Normal(seg) if seg == ".git" => {
                return Err(OmegaError::ExecutionBlocked(format!(
                    "direct .git mutation/access rejected for '{relative_path}'"
                )));
            }
            Component::Normal(seg) => normal_segments.push(seg.to_os_string()),
            Component::CurDir => {}
        }
    }
    if normal_segments.is_empty() {
        return Err(OmegaError::ExecutionBlocked(format!(
            "path '{relative_path}' resolves to repository root instead of a file"
        )));
    }

    // Walk existing prefixes from repo_root downward, rejecting any symlink or pre-existing target.
    let mut cursor = repo_root.to_path_buf();
    let mut deepest_existing = repo_root.to_path_buf();
    let mut remaining_start = 0usize;
    for (idx, seg) in normal_segments.iter().enumerate() {
        cursor.push(seg);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "symlink ancestor/target rejected for '{relative_path}'"
                    )));
                }
                if idx + 1 == normal_segments.len() {
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "target file '{relative_path}' already exists"
                    )));
                }
                if !meta.is_dir() {
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "non-directory ancestor encountered for '{relative_path}'"
                    )));
                }
                deepest_existing = cursor.clone();
                remaining_start = idx + 1;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(err) => {
                return Err(OmegaError::ExecutionBlocked(format!(
                    "cannot inspect ancestor for '{relative_path}': {err}"
                )));
            }
        }
    }

    let canonical_ancestor = fs::canonicalize(&deepest_existing).map_err(|err| {
        OmegaError::ExecutionBlocked(format!(
            "cannot canonicalize ancestor for '{relative_path}': {err}"
        ))
    })?;
    verify_canonical_inside_repo(repo_root, &canonical_ancestor, relative_path)?;

    let mut target = canonical_ancestor;
    for seg in &normal_segments[remaining_start..] {
        target.push(seg);
    }
    verify_canonical_inside_repo(repo_root, &target, relative_path)?;
    Ok(target)
}

pub(super) fn list_files(
    repo_root: &Path,
    relative_dir: Option<&str>,
    max_entries: usize,
) -> Result<Vec<String>> {
    let cap = max_entries.clamp(1, MAX_LIST_ENTRIES_HARD_CAP);
    let (start_dir, rel_prefix) = match relative_dir {
        Some(dir) if !dir.trim().is_empty() && dir.trim() != "." => {
            let canonical = resolve_safe_path(repo_root, dir)?;
            if !canonical.is_dir() {
                return Err(OmegaError::ExecutionBlocked(format!(
                    "list_files target '{dir}' is not a directory"
                )));
            }
            let rel = canonical
                .strip_prefix(repo_root)
                .map(Path::to_path_buf)
                .map_err(|_| {
                    OmegaError::ExecutionBlocked(format!("path escape detected for '{dir}'"))
                })?;
            (canonical, rel)
        }
        _ => (repo_root.to_path_buf(), PathBuf::new()),
    };

    let mut files = Vec::new();
    walk_safe_repo_files(&start_dir, &rel_prefix, cap, &mut files);
    files.sort();
    files.truncate(cap);
    Ok(files)
}

pub(super) fn search_repo(
    repo_root: &Path,
    query: &str,
    relative_dir: Option<&str>,
    max_matches: usize,
    case_sensitive: bool,
) -> Result<Vec<RepoSearchMatch>> {
    if query.trim().is_empty() {
        return Err(OmegaError::Config(
            "search_repo query must not be empty".into(),
        ));
    }
    let match_cap = max_matches.clamp(1, MAX_SEARCH_MATCHES_HARD_CAP);
    let needle_lower = if case_sensitive {
        String::new()
    } else {
        query.to_lowercase()
    };

    let files = list_files(repo_root, relative_dir, MAX_LIST_ENTRIES_HARD_CAP)?;
    let mut matches = Vec::new();

    for rel in files {
        if matches.len() >= match_cap {
            break;
        }
        let Ok(path) = resolve_safe_path(repo_root, &rel) else {
            continue;
        };
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_SEARCH_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if bytes.contains(&0) {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        for (idx, line) in text.lines().enumerate() {
            let hit = if case_sensitive {
                line.contains(query)
            } else {
                line.to_lowercase().contains(&needle_lower)
            };
            if hit {
                let snippet = truncate_chars(line.trim(), MAX_SEARCH_SNIPPET_CHARS);
                matches.push(RepoSearchMatch {
                    relative_path: rel.clone(),
                    line_number: idx + 1,
                    line: snippet,
                });
                if matches.len() >= match_cap {
                    break;
                }
            }
        }
    }
    Ok(matches)
}

fn walk_safe_repo_files(dir: &Path, rel_prefix: &Path, cap: usize, out: &mut Vec<String>) {
    if out.len() >= cap {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();
    paths.sort();

    for path in paths {
        if out.len() >= cap {
            break;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || IGNORED_REPO_WALK_DIRS.contains(&name) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let child_rel = if rel_prefix.as_os_str().is_empty() {
            PathBuf::from(name)
        } else {
            rel_prefix.join(name)
        };
        if meta.is_dir() {
            walk_safe_repo_files(&path, &child_rel, cap, out);
        } else if meta.is_file() {
            if let Some(rel_str) = child_rel.to_str() {
                out.push(rel_str.replace('\\', "/"));
            }
        }
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("...");
    out
}
