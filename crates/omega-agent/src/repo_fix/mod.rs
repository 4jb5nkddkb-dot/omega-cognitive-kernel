//! Real Git repository bug-fixing adapter (`v6.0`–`v6.5`).
//!
//! Executes [`RepoFixAction`] steps inside a real Git repository on disk with:
//! - Canonical path-containment validation (blocks `..`, symlink escapes, and `.git/` writes)
//! - Direct `std::process::Command` invocation against an explicit executable allowlist
//!   (never spawns `sh -c`)
//! - Safe isolated branch creation ([`RepoFixAction::CreateBranch`]) and scoped local commits
//!   ([`RepoFixAction::GitCommitLocal`]) with transactional rollback
//! - Real pre-write rollback checkpoints restoring exact file bytes, directories, branches,
//!   and git `HEAD` on failure
//! - Fail-closed HITL gating on [`RepoFixAction::GitPush`] (`ActionRiskTier::Destructive`)

mod fs_ops;
mod git;
#[cfg(test)]
mod tests;
pub mod unified_diff;

pub use git::{default_isolated_branch_name, validate_safe_git_ref, validate_safe_new_branch_name};
pub use unified_diff::{
    apply_unified_diff, parse_unified_diff, UnifiedDiffResult, MAX_UNIFIED_DIFF_BYTES,
    MAX_UNIFIED_DIFF_HUNKS,
};

use crate::autonomy::ActionRiskTier;
use crate::executor::{NodeActionHandler, NodeExecutionResult};
use crate::planner::{GoalSpec, PlanGraph, PlanNode, PlanNodeStatus};
use git::MAX_COMMIT_MESSAGE_BYTES;
use omega_core::{AutonomyLevel, OmegaError, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

static CHECKPOINT_SEQ: AtomicU64 = AtomicU64::new(1);

/// Maximum file bytes returned by [`RepoFixAction::InspectFile`].
pub const DEFAULT_MAX_INSPECT_BYTES: usize = 64 * 1024;
/// Default maximum file paths returned by [`RepoFixAction::ListFiles`].
pub const DEFAULT_MAX_LIST_ENTRIES: usize = 256;
/// Default maximum line matches returned by [`RepoFixAction::SearchRepo`].
pub const DEFAULT_MAX_SEARCH_MATCHES: usize = 40;
/// Maximum file size created by [`RepoFixAction::CreateFile`].
pub const MAX_CREATE_FILE_BYTES: usize = 256 * 1024;
/// Maximum in-memory rollback checkpoints retained per [`GitRepoHandler`] (FIFO eviction).
const MAX_REPO_CHECKPOINTS: usize = 64;

/// Single bounded text match returned by [`GitRepoHandler::search_repo`] and [`RepoFixAction::SearchRepo`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSearchMatch {
    /// Repository-relative POSIX path containing the match.
    pub relative_path: String,
    /// 1-indexed line number in the file.
    pub line_number: usize,
    /// Bounded matching line snippet.
    pub line: String,
}

/// Typed repository bug-fixing action serialized as JSON in [`PlanNode::intent`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum RepoFixAction {
    /// Create and switch to a brand-new isolated working branch (reversible via checkpoint switch-back + branch deletion).
    CreateBranch {
        /// New Git branch name (e.g., `"omega/fix-goal-123"`; protected names and existing branches are rejected fail-closed).
        branch_name: String,
    },
    /// Run a test command to confirm the bug reproduces (expects non-zero exit or notes passing).
    ReproduceBug {
        /// Direct argv vector (`program`, `arg1`, ...); never passed through a shell.
        test_command: Vec<String>,
    },
    /// List repository source files safely inside `repo_root` (skips `.git`, build artifacts, and symlinks).
    ListFiles {
        /// Optional repository-relative subdirectory to list (defaults to repository root).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        relative_dir: Option<String>,
        /// Maximum entries to return (clamped to hard ceiling).
        #[serde(default = "default_max_list_entries")]
        max_entries: usize,
    },
    /// Search UTF-8 repository files for a literal substring without invoking a shell or regex engine.
    SearchRepo {
        /// Literal query string to search for (must be non-empty).
        query: String,
        /// Optional repository-relative subdirectory scope (defaults to repository root).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        relative_dir: Option<String>,
        /// Maximum line matches to return (clamped to hard ceiling).
        #[serde(default = "default_max_search_matches")]
        max_matches: usize,
        /// When `true`, matches case-sensitively; defaults to case-insensitive matching.
        #[serde(default)]
        case_sensitive: bool,
    },
    /// Read a bounded slice of a repository source file inside `repo_root`.
    InspectFile {
        /// Repository-relative path (no `..`, no `.git/`).
        relative_path: String,
        /// Maximum bytes to read.
        #[serde(default = "default_max_inspect_bytes")]
        max_bytes: usize,
    },
    /// Create a brand-new UTF-8 file inside `repo_root` (reversible via checkpoint deletion).
    CreateFile {
        /// Repository-relative path for the new file (must not already exist; no `..` or `.git/`).
        relative_path: String,
        /// Initial file contents (bounded by [`MAX_CREATE_FILE_BYTES`]).
        content: String,
    },
    /// Apply a reversible exact search-and-replace patch to a file inside `repo_root`.
    ApplySearchReplace {
        /// Repository-relative path to patch.
        relative_path: String,
        /// Exact substring that must occur once in the target file.
        search: String,
        /// Replacement text.
        replace: String,
    },
    /// Apply a reversible strict unified diff (`@@ ... @@`) patch to an existing file inside `repo_root`.
    ApplyUnifiedDiff {
        /// Repository-relative path to patch.
        relative_path: String,
        /// Standard single-file unified diff payload (bounded by [`MAX_UNIFIED_DIFF_BYTES`]).
        unified_diff: String,
    },
    /// Run the repository's verification test command (postcondition requires exit status 0).
    RunTests {
        /// Direct argv vector (`program`, `arg1`, ...).
        test_command: Vec<String>,
    },
    /// Commit verified local changes on the current working branch (reversible locally).
    GitCommitLocal {
        /// Commit message (non-empty, max 4096 bytes).
        message: String,
        /// Explicit repository-relative paths to stage before committing (`git add -- <paths...>`).
        /// When empty, falls back to staging all working-tree changes (`git add -A`) for legacy plans.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        paths: Vec<String>,
    },
    /// Push branch to a remote (`ActionRiskTier::Destructive` — always gated behind HITL).
    GitPush {
        /// Git remote name (e.g., `"origin"`).
        remote: String,
        /// Target branch name.
        branch: String,
    },
}

fn default_max_inspect_bytes() -> usize {
    DEFAULT_MAX_INSPECT_BYTES
}

fn default_max_list_entries() -> usize {
    DEFAULT_MAX_LIST_ENTRIES
}

fn default_max_search_matches() -> usize {
    DEFAULT_MAX_SEARCH_MATCHES
}

impl RepoFixAction {
    /// Serializes this action into a [`PlanNode::intent`] JSON string.
    pub fn to_intent_json(&self) -> Result<String> {
        serde_json::to_string(self)
            .map_err(|err| OmegaError::Config(format!("failed to serialize RepoFixAction: {err}")))
    }

    /// Parses a [`RepoFixAction`] from [`PlanNode::intent`].
    pub fn from_intent_json(intent: &str) -> Result<Self> {
        serde_json::from_str(intent).map_err(|err| {
            OmegaError::Config(format!(
                "invalid RepoFixAction JSON in PlanNode.intent: {err}"
            ))
        })
    }

    /// Default risk tier for this action.
    pub const fn risk_tier(&self) -> ActionRiskTier {
        match self {
            Self::ListFiles { .. } | Self::SearchRepo { .. } | Self::InspectFile { .. } => {
                ActionRiskTier::Read
            }
            Self::ReproduceBug { .. } | Self::RunTests { .. } => ActionRiskTier::ClickSafe,
            Self::CreateBranch { .. }
            | Self::CreateFile { .. }
            | Self::ApplySearchReplace { .. }
            | Self::ApplyUnifiedDiff { .. }
            | Self::GitCommitLocal { .. } => ActionRiskTier::ReversibleWrite,
            Self::GitPush { .. } => ActionRiskTier::Destructive,
        }
    }
}

#[derive(Debug, Clone)]
struct RepoCheckpoint {
    target_file: Option<PathBuf>,
    original_bytes: Option<Vec<u8>>,
    created_dirs: Vec<PathBuf>,
    head_commit: Option<String>,
    previous_branch: Option<String>,
    created_branch: Option<String>,
}

#[derive(Debug, Default)]
struct CheckpointStore {
    entries: BTreeMap<Uuid, RepoCheckpoint>,
    order: VecDeque<Uuid>,
}

impl CheckpointStore {
    fn insert(&mut self, id: Uuid, cp: RepoCheckpoint) {
        while self.entries.len() >= MAX_REPO_CHECKPOINTS {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        self.entries.insert(id, cp);
        self.order.push_back(id);
    }

    fn take(&mut self, id: &Uuid) -> Option<RepoCheckpoint> {
        let cp = self.entries.remove(id)?;
        self.order.retain(|queued| queued != id);
        Some(cp)
    }
}

/// Real Git repository [`NodeActionHandler`] enforcing path containment, binary allowlists,
/// pluggable OS/container command sandboxing, and exact byte-level, branch, and git `HEAD` rollback checkpoints.
#[derive(Debug)]
pub struct GitRepoHandler {
    repo_root: PathBuf,
    sandbox: crate::sandbox::CommandSandbox,
    checkpoints: Mutex<CheckpointStore>,
}

impl GitRepoHandler {
    /// Opens an existing Git repository directory and canonicalizes its root path.
    pub fn new(repo_root: impl AsRef<Path>) -> Result<Self> {
        let canonical = fs::canonicalize(repo_root.as_ref()).map_err(|err| {
            OmegaError::Config(format!(
                "failed to canonicalize repo_root '{}': {err}",
                repo_root.as_ref().display()
            ))
        })?;
        if !canonical.join(".git").exists() {
            return Err(OmegaError::Config(format!(
                "directory '{}' is not a Git repository (missing .git)",
                canonical.display()
            )));
        }
        Ok(Self {
            repo_root: canonical,
            sandbox: crate::sandbox::CommandSandbox::host(),
            checkpoints: Mutex::new(CheckpointStore::default()),
        })
    }

    /// Configures the [`crate::sandbox::CommandSandbox`] used for repository test commands
    /// and reported via [`NodeActionHandler::in_hard_sandbox`].
    pub fn with_sandbox(mut self, sandbox: crate::sandbox::CommandSandbox) -> Self {
        self.sandbox = sandbox;
        self
    }

    /// Returns the active [`crate::sandbox::CommandSandbox`] attached to this handler.
    pub fn sandbox(&self) -> &crate::sandbox::CommandSandbox {
        &self.sandbox
    }

    /// Returns the canonical repository root path.
    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }

    /// Resolves a repository-relative path while failing closed on traversal (`..`),
    /// absolute paths, symlinks, `.git/` tampering (including via symlinks), or escapes outside `repo_root`.
    pub fn resolve_safe_path(&self, relative_path: &str) -> Result<PathBuf> {
        fs_ops::resolve_safe_path(&self.repo_root, relative_path)
    }

    /// Resolves a brand-new repository-relative file path for [`RepoFixAction::CreateFile`].
    pub fn resolve_safe_new_path(&self, relative_path: &str) -> Result<PathBuf> {
        fs_ops::resolve_safe_new_path(&self.repo_root, relative_path)
    }

    /// Safely lists repository-relative POSIX file paths under `repo_root` (or `relative_dir`),
    /// skipping hidden dot-entries, build artifact directories, and symlinks.
    pub fn list_files(
        &self,
        relative_dir: Option<&str>,
        max_entries: usize,
    ) -> Result<Vec<String>> {
        fs_ops::list_files(&self.repo_root, relative_dir, max_entries)
    }

    /// Performs a bounded, zero-shell literal text search across repository UTF-8 files.
    pub fn search_repo(
        &self,
        query: &str,
        relative_dir: Option<&str>,
        max_matches: usize,
        case_sensitive: bool,
    ) -> Result<Vec<RepoSearchMatch>> {
        fs_ops::search_repo(
            &self.repo_root,
            query,
            relative_dir,
            max_matches,
            case_sensitive,
        )
    }

    fn run_internal_git(&self, args: &[String]) -> Result<(bool, String)> {
        git::spawn_bounded_command(&self.repo_root, "git", args)
    }

    pub(crate) fn run_allowed_command(&self, argv: &[String]) -> Result<(bool, String)> {
        git::run_allowed_command_with_sandbox(&self.repo_root, argv, &self.sandbox)
    }

    fn current_head_commit(&self) -> Option<String> {
        let (ok, out) = self
            .run_internal_git(&["rev-parse".into(), "HEAD".into()])
            .ok()?;
        if ok && !out.trim().is_empty() {
            Some(out.trim().to_string())
        } else {
            None
        }
    }

    fn current_branch_name(&self) -> Option<String> {
        let (ok, out) = self
            .run_internal_git(&["symbolic-ref".into(), "--short".into(), "HEAD".into()])
            .ok()?;
        if ok && !out.trim().is_empty() {
            Some(out.trim().to_string())
        } else {
            None
        }
    }

    fn local_branch_exists(&self, branch: &str) -> Result<bool> {
        let ref_name = format!("refs/heads/{branch}");
        let (exists, _) = self.run_internal_git(&[
            "show-ref".into(),
            "--verify".into(),
            "--quiet".into(),
            ref_name,
        ])?;
        Ok(exists)
    }
}

impl NodeActionHandler for GitRepoHandler {
    fn effective_risk_tier(&self, node: &PlanNode) -> Result<ActionRiskTier> {
        let action = RepoFixAction::from_intent_json(&node.intent)?;
        let required = action.risk_tier();
        if node.risk_tier < required {
            return Err(OmegaError::ExecutionBlocked(format!(
                "PlanNode '{}' declares risk_tier '{}' lower than required '{}' for {:?}",
                node.node_id, node.risk_tier, required, action
            )));
        }
        Ok(node.risk_tier.max(required))
    }

    fn scope_for_node(&self, node: &PlanNode) -> String {
        match RepoFixAction::from_intent_json(&node.intent) {
            Ok(RepoFixAction::CreateBranch { branch_name }) => {
                format!("git-branch:{branch_name}")
            }
            Ok(RepoFixAction::InspectFile { relative_path, .. })
            | Ok(RepoFixAction::CreateFile { relative_path, .. })
            | Ok(RepoFixAction::ApplySearchReplace { relative_path, .. })
            | Ok(RepoFixAction::ApplyUnifiedDiff { relative_path, .. }) => {
                format!("repo/{relative_path}")
            }
            Ok(RepoFixAction::ListFiles {
                relative_dir: Some(dir),
                ..
            })
            | Ok(RepoFixAction::SearchRepo {
                relative_dir: Some(dir),
                ..
            }) if !dir.trim().is_empty() && dir.trim() != "." => format!("repo/{dir}"),
            Ok(RepoFixAction::GitPush { remote, branch }) => {
                format!("git-push:{remote}/{branch}")
            }
            _ => "repo".into(),
        }
    }

    fn capture_checkpoint(&self, node: &PlanNode) -> Result<Uuid> {
        let action = RepoFixAction::from_intent_json(&node.intent)?;
        let cp = match action {
            RepoFixAction::CreateBranch { branch_name } => {
                validate_safe_new_branch_name(&branch_name)?;
                if self.local_branch_exists(&branch_name)? {
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "branch '{branch_name}' already exists; CreateBranch refuses to overwrite"
                    )));
                }
                RepoCheckpoint {
                    target_file: None,
                    original_bytes: None,
                    created_dirs: Vec::new(),
                    head_commit: self.current_head_commit(),
                    previous_branch: self.current_branch_name(),
                    created_branch: Some(branch_name),
                }
            }
            RepoFixAction::ApplySearchReplace { relative_path, .. }
            | RepoFixAction::ApplyUnifiedDiff { relative_path, .. } => {
                let path = self.resolve_safe_path(&relative_path)?;
                let original_bytes = match fs::read(&path) {
                    Ok(bytes) => Some(bytes),
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                    Err(err) => {
                        return Err(OmegaError::Persist(format!(
                            "failed to capture rollback checkpoint bytes for '{relative_path}': {err}"
                        )));
                    }
                };
                RepoCheckpoint {
                    target_file: Some(path),
                    original_bytes,
                    created_dirs: Vec::new(),
                    head_commit: self.current_head_commit(),
                    previous_branch: None,
                    created_branch: None,
                }
            }
            RepoFixAction::CreateFile { relative_path, .. } => {
                let path = self.resolve_safe_new_path(&relative_path)?;
                let mut created_dirs = Vec::new();
                let mut cur = path.parent();
                while let Some(dir) = cur {
                    if dir == self.repo_root || !dir.starts_with(&self.repo_root) || dir.exists() {
                        break;
                    }
                    created_dirs.push(dir.to_path_buf());
                    cur = dir.parent();
                }
                RepoCheckpoint {
                    target_file: Some(path),
                    original_bytes: None,
                    created_dirs,
                    head_commit: self.current_head_commit(),
                    previous_branch: None,
                    created_branch: None,
                }
            }
            RepoFixAction::GitCommitLocal { .. } => RepoCheckpoint {
                target_file: None,
                original_bytes: None,
                created_dirs: Vec::new(),
                head_commit: self.current_head_commit(),
                previous_branch: None,
                created_branch: None,
            },
            _ => RepoCheckpoint {
                target_file: None,
                original_bytes: None,
                created_dirs: Vec::new(),
                head_commit: self.current_head_commit(),
                previous_branch: None,
                created_branch: None,
            },
        };

        let id = next_checkpoint_uuid();
        let mut guard = match self.checkpoints.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.insert(id, cp);
        Ok(id)
    }

    fn execute_node(&self, node: &PlanNode) -> Result<NodeExecutionResult> {
        // Defense-in-depth (C-1): fail closed if declared node risk_tier understates action risk.
        let _ = self.effective_risk_tier(node)?;
        let action = RepoFixAction::from_intent_json(&node.intent)?;
        match action {
            RepoFixAction::CreateBranch { branch_name } => {
                validate_safe_new_branch_name(&branch_name)?;
                if self.local_branch_exists(&branch_name)? {
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "branch '{branch_name}' already exists; CreateBranch refuses to overwrite"
                    )));
                }
                let (ok, out) =
                    self.run_internal_git(&["checkout".into(), "-b".into(), branch_name.clone()])?;
                if ok {
                    Ok(NodeExecutionResult::verified(format!(
                        "created and switched to isolated branch '{branch_name}': {out}"
                    )))
                } else {
                    Ok(NodeExecutionResult::failed("git checkout -b failed", out))
                }
            }
            RepoFixAction::ReproduceBug { test_command } => {
                let (passed, output) = self.run_allowed_command(&test_command)?;
                if !passed {
                    Ok(NodeExecutionResult::verified(format!(
                        "bug reproduced (test command failed as expected): {output}"
                    )))
                } else {
                    Ok(NodeExecutionResult::verified(format!(
                        "test command already passing: {output}"
                    )))
                }
            }
            RepoFixAction::ListFiles {
                relative_dir,
                max_entries,
            } => {
                let files = self.list_files(relative_dir.as_deref(), max_entries)?;
                Ok(NodeExecutionResult::verified(format!(
                    "listed {} files:\n{}",
                    files.len(),
                    files.join("\n")
                )))
            }
            RepoFixAction::SearchRepo {
                query,
                relative_dir,
                max_matches,
                case_sensitive,
            } => {
                if query.trim().is_empty() {
                    return Ok(NodeExecutionResult::failed(
                        "empty search query",
                        "SearchRepo query must not be empty",
                    ));
                }
                let matches =
                    self.search_repo(&query, relative_dir.as_deref(), max_matches, case_sensitive)?;
                let formatted = matches
                    .iter()
                    .map(|m| format!("{}:{}: {}", m.relative_path, m.line_number, m.line))
                    .collect::<Vec<_>>()
                    .join("\n");
                Ok(NodeExecutionResult::verified(format!(
                    "found {} matches for '{}':\n{formatted}",
                    matches.len(),
                    query
                )))
            }
            RepoFixAction::InspectFile {
                relative_path,
                max_bytes,
            } => {
                let path = self.resolve_safe_path(&relative_path)?;
                let limit = max_bytes.min(DEFAULT_MAX_INSPECT_BYTES);
                let file = File::open(&path).map_err(|err| {
                    OmegaError::ExecutionBlocked(format!("failed to open '{relative_path}': {err}"))
                })?;
                let mut buf = Vec::with_capacity(limit.min(8192));
                file.take(limit as u64)
                    .read_to_end(&mut buf)
                    .map_err(|err| {
                        OmegaError::ExecutionBlocked(format!(
                            "failed to read '{relative_path}': {err}"
                        ))
                    })?;
                let preview = String::from_utf8_lossy(&buf).to_string();
                Ok(NodeExecutionResult::verified(format!(
                    "read {} bytes from {relative_path}:\n{preview}",
                    buf.len()
                )))
            }
            RepoFixAction::CreateFile {
                relative_path,
                content,
            } => {
                if content.len() > MAX_CREATE_FILE_BYTES {
                    return Ok(NodeExecutionResult::failed(
                        "file content exceeds size cap",
                        format!(
                            "CreateFile content for '{relative_path}' is {} bytes (max {MAX_CREATE_FILE_BYTES})",
                            content.len()
                        ),
                    ));
                }
                let path = self.resolve_safe_new_path(&relative_path)?;
                if let Some(parent) = path.parent() {
                    if !parent.exists() {
                        fs::create_dir_all(parent).map_err(|err| {
                            OmegaError::Persist(format!(
                                "failed to create parent directories for '{relative_path}': {err}"
                            ))
                        })?;
                    }
                    let canonical_parent = fs::canonicalize(parent).map_err(|err| {
                        OmegaError::ExecutionBlocked(format!(
                            "cannot canonicalize parent for '{relative_path}': {err}"
                        ))
                    })?;
                    fs_ops::verify_canonical_inside_repo(
                        &self.repo_root,
                        &canonical_parent,
                        &relative_path,
                    )?;
                }
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                    .map_err(|err| {
                        OmegaError::ExecutionBlocked(format!(
                            "failed to create new file '{relative_path}': {err}"
                        ))
                    })?;
                file.write_all(content.as_bytes()).map_err(|err| {
                    OmegaError::Persist(format!("failed to write '{relative_path}': {err}"))
                })?;
                Ok(NodeExecutionResult::verified(format!(
                    "created '{relative_path}' ({} bytes)",
                    content.len()
                )))
            }
            RepoFixAction::ApplySearchReplace {
                relative_path,
                search,
                replace,
            } => {
                if search.is_empty() {
                    return Ok(NodeExecutionResult::failed(
                        "empty search string",
                        "ApplySearchReplace search pattern must not be empty",
                    ));
                }
                let path = self.resolve_safe_path(&relative_path)?;
                let content = fs::read_to_string(&path).map_err(|err| {
                    OmegaError::ExecutionBlocked(format!(
                        "failed to read '{relative_path}' as UTF-8: {err}"
                    ))
                })?;
                let matches: Vec<_> = content.match_indices(&search).collect();
                if matches.len() != 1 {
                    return Ok(NodeExecutionResult::failed(
                        format!("patch search matched {} times", matches.len()),
                        format!(
                            "ApplySearchReplace expected unique match in '{relative_path}', found {}",
                            matches.len()
                        ),
                    ));
                }
                let updated = content.replacen(&search, &replace, 1);
                fs::write(&path, updated.as_bytes()).map_err(|err| {
                    OmegaError::Persist(format!("failed to write patched '{relative_path}': {err}"))
                })?;
                Ok(NodeExecutionResult::verified(format!(
                    "patched '{relative_path}' ({} -> {} bytes)",
                    content.len(),
                    updated.len()
                )))
            }
            RepoFixAction::ApplyUnifiedDiff {
                relative_path,
                unified_diff,
            } => {
                let path = self.resolve_safe_path(&relative_path)?;
                let content = fs::read_to_string(&path).map_err(|err| {
                    OmegaError::ExecutionBlocked(format!(
                        "failed to read '{relative_path}' as UTF-8: {err}"
                    ))
                })?;
                let applied = match unified_diff::apply_unified_diff(&content, &unified_diff) {
                    Ok(res) => res,
                    Err(err) => {
                        return Ok(NodeExecutionResult::failed(
                            "unified diff rejected",
                            format!("ApplyUnifiedDiff failed on '{relative_path}': {err}"),
                        ));
                    }
                };
                fs::write(&path, applied.content.as_bytes()).map_err(|err| {
                    OmegaError::Persist(format!("failed to write patched '{relative_path}': {err}"))
                })?;
                Ok(NodeExecutionResult::verified(format!(
                    "applied unified diff to '{relative_path}' ({} hunk(s), +{} -{} lines)",
                    applied.hunks_applied, applied.lines_added, applied.lines_removed
                )))
            }
            RepoFixAction::RunTests { test_command } => {
                let (passed, output) = self.run_allowed_command(&test_command)?;
                if passed {
                    Ok(NodeExecutionResult::verified(format!(
                        "tests passed: {output}"
                    )))
                } else {
                    Ok(NodeExecutionResult::failed(
                        "tests failed",
                        format!("test command exited non-zero: {output}"),
                    ))
                }
            }
            RepoFixAction::GitCommitLocal { message, paths } => {
                if message.trim().is_empty()
                    || message.len() > MAX_COMMIT_MESSAGE_BYTES
                    || message.contains('\0')
                {
                    return Ok(NodeExecutionResult::failed(
                        "invalid commit message",
                        format!(
                            "GitCommitLocal message must be non-empty, <= {MAX_COMMIT_MESSAGE_BYTES} bytes, and NUL-free"
                        ),
                    ));
                }
                let (added, add_out) = if paths.is_empty() {
                    self.run_internal_git(&["add".into(), "-A".into()])?
                } else {
                    let mut validated_rel = Vec::with_capacity(paths.len());
                    for rel in &paths {
                        let canonical = self.resolve_safe_path(rel)?;
                        let stripped = canonical
                            .strip_prefix(&self.repo_root)
                            .map_err(|_| {
                                OmegaError::ExecutionBlocked(format!(
                                    "commit path escape detected for '{rel}'"
                                ))
                            })?
                            .to_string_lossy()
                            .replace('\\', "/");
                        validated_rel.push(stripped);
                    }
                    let mut add_args = Vec::with_capacity(validated_rel.len() + 2);
                    add_args.push("add".into());
                    add_args.push("--".into());
                    add_args.extend(validated_rel);
                    self.run_internal_git(&add_args)?
                };
                if !added {
                    return Ok(NodeExecutionResult::failed("git add failed", add_out));
                }
                let (committed, commit_out) =
                    self.run_internal_git(&["commit".into(), "-m".into(), message])?;
                if committed {
                    Ok(NodeExecutionResult::verified(format!(
                        "local git commit created: {commit_out}"
                    )))
                } else {
                    Ok(NodeExecutionResult::failed("git commit failed", commit_out))
                }
            }
            RepoFixAction::GitPush { remote, branch } => {
                validate_safe_git_ref("remote", &remote)?;
                validate_safe_git_ref("branch", &branch)?;
                let (pushed, out) = self.run_internal_git(&[
                    "push".into(),
                    "--".into(),
                    remote.clone(),
                    branch.clone(),
                ])?;
                if pushed {
                    Ok(NodeExecutionResult::verified(format!(
                        "pushed {remote}/{branch}: {out}"
                    )))
                } else {
                    Ok(NodeExecutionResult::failed("git push failed", out))
                }
            }
        }
    }

    fn rollback_checkpoint(&self, checkpoint_id: Uuid) -> Result<()> {
        let cp = {
            let mut guard = match self.checkpoints.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.take(&checkpoint_id)
        };
        let Some(cp) = cp else {
            return Err(OmegaError::Persist(format!(
                "unknown rollback checkpoint {checkpoint_id}"
            )));
        };

        if let Some(created_branch) = cp.created_branch {
            validate_safe_new_branch_name(&created_branch)?;
            if let Some(prev_branch) = cp.previous_branch {
                validate_safe_git_ref("previous branch", &prev_branch)?;
                let (switched, out) =
                    self.run_internal_git(&["checkout".into(), prev_branch.clone()])?;
                if !switched {
                    return Err(OmegaError::Persist(format!(
                        "rollback failed to switch back to '{prev_branch}': {out}"
                    )));
                }
            } else if let Some(head) = cp.head_commit {
                validate_safe_git_ref("head commit", &head)?;
                let (switched, out) =
                    self.run_internal_git(&["checkout".into(), "--detach".into(), head.clone()])?;
                if !switched {
                    return Err(OmegaError::Persist(format!(
                        "rollback failed to detach back to '{head}': {out}"
                    )));
                }
            }
            if self.local_branch_exists(&created_branch)? {
                let _ = self.run_internal_git(&[
                    "branch".into(),
                    "-D".into(),
                    "--".into(),
                    created_branch,
                ])?;
            }
            return Ok(());
        }

        if let Some(target_file) = cp.target_file {
            if let Ok(meta) = fs::symlink_metadata(&target_file) {
                if meta.file_type().is_symlink() {
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "rollback refused: target '{}' became a symlink",
                        target_file.display()
                    )));
                }
            }
            let check_path = fs::canonicalize(&target_file).unwrap_or_else(|_| target_file.clone());
            fs_ops::verify_canonical_inside_repo(
                &self.repo_root,
                &check_path,
                &target_file.display().to_string(),
            )?;
            match cp.original_bytes {
                Some(bytes) => fs::write(&target_file, bytes).map_err(|err| {
                    OmegaError::Persist(format!(
                        "failed to restore checkpoint file '{}': {err}",
                        target_file.display()
                    ))
                })?,
                None => {
                    let _ = fs::remove_file(&target_file);
                    for dir in cp.created_dirs {
                        if dir.starts_with(&self.repo_root)
                            && dir != self.repo_root
                            && fs::symlink_metadata(&dir)
                                .map(|m| !m.file_type().is_symlink() && m.is_dir())
                                .unwrap_or(false)
                        {
                            let _ = fs::remove_dir(&dir);
                        }
                    }
                }
            }
        } else if let Some(head) = cp.head_commit {
            if self.current_head_commit().as_deref() != Some(head.as_str()) {
                validate_safe_git_ref("head commit", &head)?;
                let (reset_ok, out) =
                    self.run_internal_git(&["reset".into(), "--mixed".into(), head.clone()])?;
                if !reset_ok {
                    return Err(OmegaError::Persist(format!(
                        "rollback git reset --mixed '{head}' failed: {out}"
                    )));
                }
            }
        }
        Ok(())
    }

    fn in_hard_sandbox(&self) -> bool {
        self.sandbox.is_hard_sandbox()
    }
}

/// Builds a standard `v6.0` North Star code-repo bug-fix [`PlanGraph`] with default
/// `L2BoundedReversible` autonomy (`repro` -> `inspect` -> `patch` -> `test` -> `push`).
pub fn build_repo_bugfix_plan(
    goal_id: impl Into<String>,
    objective: impl Into<String>,
    target_file: impl Into<String>,
    initial_search: impl Into<String>,
    initial_replace: impl Into<String>,
    test_command: Vec<String>,
    max_replans: u32,
) -> Result<PlanGraph> {
    let target_file = target_file.into();
    let goal = GoalSpec {
        goal_id: goal_id.into(),
        objective: objective.into(),
        success_criteria: vec![format!("{} exits 0", test_command.join(" "))],
        max_steps: 24,
        max_replans,
        autonomy_level: AutonomyLevel::L2BoundedReversible,
    };

    let nodes = vec![
        PlanNode {
            node_id: "repro".into(),
            depends_on: vec![],
            intent: RepoFixAction::ReproduceBug {
                test_command: test_command.clone(),
            }
            .to_intent_json()?,
            expected_postcondition: "bug reproduction observed".into(),
            risk_tier: ActionRiskTier::ClickSafe,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: vec!["tests.*".into()],
            status: PlanNodeStatus::Pending,
            attempts: 0,
        },
        PlanNode {
            node_id: "inspect".into(),
            depends_on: vec!["repro".into()],
            intent: RepoFixAction::InspectFile {
                relative_path: target_file.clone(),
                max_bytes: DEFAULT_MAX_INSPECT_BYTES,
            }
            .to_intent_json()?,
            expected_postcondition: "source file read within repo scope".into(),
            risk_tier: ActionRiskTier::Read,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: Vec::new(),
            status: PlanNodeStatus::Pending,
            attempts: 0,
        },
        PlanNode {
            node_id: "patch".into(),
            depends_on: vec!["inspect".into()],
            intent: RepoFixAction::ApplySearchReplace {
                relative_path: target_file.clone(),
                search: initial_search.into(),
                replace: initial_replace.into(),
            }
            .to_intent_json()?,
            expected_postcondition: "reversible patch applied with checkpoint".into(),
            risk_tier: ActionRiskTier::ReversibleWrite,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: vec![
                format!("file.sha256:{target_file}"),
                "repo.dirty_files".into(),
            ],
            status: PlanNodeStatus::Pending,
            attempts: 0,
        },
        PlanNode {
            node_id: "verify_tests".into(),
            depends_on: vec!["patch".into()],
            intent: RepoFixAction::RunTests { test_command }.to_intent_json()?,
            expected_postcondition: "all repository tests pass".into(),
            risk_tier: ActionRiskTier::ClickSafe,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: vec!["tests.*".into()],
            status: PlanNodeStatus::Pending,
            attempts: 0,
        },
        PlanNode {
            node_id: "git_push".into(),
            depends_on: vec!["verify_tests".into()],
            intent: RepoFixAction::GitPush {
                remote: "origin".into(),
                branch: "HEAD".into(),
            }
            .to_intent_json()?,
            expected_postcondition: "remote branch updated after HITL approval".into(),
            risk_tier: ActionRiskTier::Destructive,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: vec!["repo.*".into()],
            status: PlanNodeStatus::Pending,
            attempts: 0,
        },
    ];

    PlanGraph::new(goal, nodes)
}

fn next_checkpoint_uuid() -> Uuid {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0) as u128;
    let pid = std::process::id() as u128;
    let seq = CHECKPOINT_SEQ.fetch_add(1, Ordering::Relaxed) as u128;
    Uuid::from_u128((nanos << 64) | (pid << 32) | seq)
}
