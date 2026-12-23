//! Real Git repository bug-fixing adapter (`v6.0` North Star Benchmark).
//!
//! Executes [`RepoFixAction`] steps inside a real Git repository on disk with:
//! - Canonical path-containment validation (blocks `..`, symlink escapes, and `.git/` writes)
//! - Direct `std::process::Command` invocation against an explicit executable allowlist
//!   (never spawns `sh -c`)
//! - Real pre-write rollback checkpoints restoring exact file bytes and git `HEAD` on failure
//! - Fail-closed HITL gating on [`RepoFixAction::GitPush`] (`ActionRiskTier::Destructive`)

use crate::autonomy::ActionRiskTier;
use crate::executor::{NodeActionHandler, NodeExecutionResult};
use crate::planner::{GoalSpec, PlanGraph, PlanNode, PlanNodeStatus};
use omega_core::{AutonomyLevel, OmegaError, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

static CHECKPOINT_SEQ: AtomicU64 = AtomicU64::new(1);

/// Maximum file bytes returned by [`RepoFixAction::InspectFile`].
pub const DEFAULT_MAX_INSPECT_BYTES: usize = 64 * 1024;

/// Explicit allowlist of test/build/git executables permitted by [`GitRepoHandler`].
const ALLOWED_REPO_BINARIES: &[&str] = &[
    "cargo", "python3", "python", "pytest", "npm", "node", "go", "git",
];

/// Typed repository bug-fixing action serialized as JSON in [`PlanNode::intent`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum RepoFixAction {
    /// Run a test command to confirm the bug reproduces (expects non-zero exit or notes passing).
    ReproduceBug {
        /// Direct argv vector (`program`, `arg1`, ...); never passed through a shell.
        test_command: Vec<String>,
    },
    /// Read a bounded slice of a repository source file inside `repo_root`.
    InspectFile {
        /// Repository-relative path (no `..`, no `.git/`).
        relative_path: String,
        /// Maximum bytes to read.
        #[serde(default = "default_max_inspect_bytes")]
        max_bytes: usize,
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
    /// Run the repository's verification test command (postcondition requires exit status 0).
    RunTests {
        /// Direct argv vector (`program`, `arg1`, ...).
        test_command: Vec<String>,
    },
    /// Commit staged local changes on the current working branch (reversible locally).
    GitCommitLocal {
        /// Commit message.
        message: String,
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
            Self::InspectFile { .. } => ActionRiskTier::Read,
            Self::ReproduceBug { .. } | Self::RunTests { .. } => ActionRiskTier::ClickSafe,
            Self::ApplySearchReplace { .. } | Self::GitCommitLocal { .. } => {
                ActionRiskTier::ReversibleWrite
            }
            Self::GitPush { .. } => ActionRiskTier::Destructive,
        }
    }
}

#[derive(Debug, Clone)]
struct RepoCheckpoint {
    target_file: Option<PathBuf>,
    original_bytes: Option<Vec<u8>>,
    head_commit: Option<String>,
}

/// Real Git repository [`NodeActionHandler`] enforcing path containment, binary allowlists,
/// and exact byte-level + git `HEAD` rollback checkpoints.
#[derive(Debug)]
pub struct GitRepoHandler {
    repo_root: PathBuf,
    checkpoints: Mutex<BTreeMap<Uuid, RepoCheckpoint>>,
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
            checkpoints: Mutex::new(BTreeMap::new()),
        })
    }

    /// Returns the canonical repository root path.
    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }

    /// Resolves a repository-relative path while failing closed on traversal (`..`),
    /// absolute paths, `.git/` tampering, or symlinks escaping `repo_root`.
    pub fn resolve_safe_path(&self, relative_path: &str) -> Result<PathBuf> {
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

        let joined = self.repo_root.join(rel);
        let canonical = fs::canonicalize(&joined).map_err(|err| {
            OmegaError::ExecutionBlocked(format!(
                "cannot resolve repository path '{}': {err}",
                relative_path
            ))
        })?;
        if !canonical.starts_with(&self.repo_root) {
            return Err(OmegaError::ExecutionBlocked(format!(
                "symlink/path escape detected for '{relative_path}'"
            )));
        }
        Ok(canonical)
    }

    fn run_allowed_command(&self, argv: &[String]) -> Result<(bool, String)> {
        let Some((program, args)) = argv.split_first() else {
            return Err(OmegaError::ExecutionBlocked(
                "command argv must not be empty".into(),
            ));
        };
        let bin_name = Path::new(program)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if !ALLOWED_REPO_BINARIES.contains(&bin_name) {
            return Err(OmegaError::ExecutionBlocked(format!(
                "binary '{program}' is not in ALLOWED_REPO_BINARIES"
            )));
        }

        let output = Command::new(program)
            .args(args)
            .current_dir(&self.repo_root)
            .output()
            .map_err(|err| {
                OmegaError::ExecutionBlocked(format!(
                    "failed to spawn command '{}': {err}",
                    argv.join(" ")
                ))
            })?;

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let raw_combined = format!("{stdout}\n{stderr}");
        let combined = truncate_tail(raw_combined.trim(), 4096);
        Ok((output.status.success(), combined))
    }

    fn current_head_commit(&self) -> Option<String> {
        let out = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&self.repo_root)
            .output()
            .ok()?;
        if out.status.success() {
            Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
        } else {
            None
        }
    }
}

impl NodeActionHandler for GitRepoHandler {
    fn scope_for_node(&self, node: &PlanNode) -> String {
        match RepoFixAction::from_intent_json(&node.intent) {
            Ok(RepoFixAction::InspectFile { relative_path, .. })
            | Ok(RepoFixAction::ApplySearchReplace { relative_path, .. }) => {
                format!("repo/{relative_path}")
            }
            Ok(RepoFixAction::GitPush { remote, branch }) => {
                format!("git-push:{remote}/{branch}")
            }
            _ => "repo".into(),
        }
    }

    fn capture_checkpoint(&self, node: &PlanNode) -> Result<Uuid> {
        let action = RepoFixAction::from_intent_json(&node.intent)?;
        let cp = match action {
            RepoFixAction::ApplySearchReplace { relative_path, .. } => {
                let path = self.resolve_safe_path(&relative_path)?;
                let original_bytes = fs::read(&path).ok();
                RepoCheckpoint {
                    target_file: Some(path),
                    original_bytes,
                    head_commit: self.current_head_commit(),
                }
            }
            RepoFixAction::GitCommitLocal { .. } => RepoCheckpoint {
                target_file: None,
                original_bytes: None,
                head_commit: self.current_head_commit(),
            },
            _ => RepoCheckpoint {
                target_file: None,
                original_bytes: None,
                head_commit: self.current_head_commit(),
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
        let action = RepoFixAction::from_intent_json(&node.intent)?;
        match action {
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
            RepoFixAction::InspectFile {
                relative_path,
                max_bytes,
            } => {
                let path = self.resolve_safe_path(&relative_path)?;
                let bytes = fs::read(&path).map_err(|err| {
                    OmegaError::ExecutionBlocked(format!(
                        "failed to read '{}': {err}",
                        relative_path
                    ))
                })?;
                let limit = max_bytes.min(DEFAULT_MAX_INSPECT_BYTES);
                let slice = &bytes[..bytes.len().min(limit)];
                let preview = String::from_utf8_lossy(slice).to_string();
                Ok(NodeExecutionResult::verified(format!(
                    "read {} bytes from {relative_path}:\n{preview}",
                    slice.len()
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
            RepoFixAction::GitCommitLocal { message } => {
                if message.trim().is_empty() {
                    return Ok(NodeExecutionResult::failed(
                        "empty commit message",
                        "GitCommitLocal message must not be empty",
                    ));
                }
                let (added, add_out) =
                    self.run_allowed_command(&["git".into(), "add".into(), "-A".into()])?;
                if !added {
                    return Ok(NodeExecutionResult::failed("git add failed", add_out));
                }
                let (committed, commit_out) = self.run_allowed_command(&[
                    "git".into(),
                    "commit".into(),
                    "-m".into(),
                    message,
                ])?;
                if committed {
                    Ok(NodeExecutionResult::verified(format!(
                        "local git commit created: {commit_out}"
                    )))
                } else {
                    Ok(NodeExecutionResult::failed("git commit failed", commit_out))
                }
            }
            RepoFixAction::GitPush { remote, branch } => {
                let (pushed, out) = self.run_allowed_command(&[
                    "git".into(),
                    "push".into(),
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
            let guard = match self.checkpoints.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.get(&checkpoint_id).cloned()
        };
        let Some(cp) = cp else {
            return Err(OmegaError::Persist(format!(
                "unknown rollback checkpoint {checkpoint_id}"
            )));
        };

        if let Some(target_file) = cp.target_file {
            match cp.original_bytes {
                Some(bytes) => fs::write(&target_file, bytes).map_err(|err| {
                    OmegaError::Persist(format!(
                        "failed to restore checkpoint file '{}': {err}",
                        target_file.display()
                    ))
                })?,
                None => {
                    let _ = fs::remove_file(&target_file);
                }
            }
        } else if let Some(head) = cp.head_commit {
            let _ =
                self.run_allowed_command(&["git".into(), "reset".into(), "--mixed".into(), head])?;
        }
        Ok(())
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

fn truncate_tail(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut start = text.len().saturating_sub(max_bytes);
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_string()
}
