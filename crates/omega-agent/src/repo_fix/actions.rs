//! Serializable [`RepoFixAction`] schema, search hit records, and deterministic bug-fix plan builder.

use super::{DEFAULT_MAX_INSPECT_BYTES, DEFAULT_MAX_LIST_ENTRIES, DEFAULT_MAX_SEARCH_MATCHES};
use crate::autonomy::ActionRiskTier;
use crate::planner::{GoalSpec, PlanGraph, PlanNode, PlanNodeStatus};
use omega_core::{AutonomyLevel, OmegaError, Result};
use serde::{Deserialize, Serialize};

/// Single bounded text match returned by [`super::GitRepoHandler::search_repo`] and [`RepoFixAction::SearchRepo`].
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
        /// Initial file contents (bounded by [`super::MAX_CREATE_FILE_BYTES`]).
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
        /// Standard single-file unified diff payload (bounded by [`super::MAX_UNIFIED_DIFF_BYTES`]).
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
