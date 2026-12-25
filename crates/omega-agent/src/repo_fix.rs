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
use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

static CHECKPOINT_SEQ: AtomicU64 = AtomicU64::new(1);

/// Maximum file bytes returned by [`RepoFixAction::InspectFile`].
pub const DEFAULT_MAX_INSPECT_BYTES: usize = 64 * 1024;
/// Maximum wall-clock timeout for a single test/git subprocess in [`GitRepoHandler`].
const MAX_REPO_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum bytes buffered per stdout/stderr stream from a subprocess.
const MAX_SUBPROCESS_STREAM_BYTES: u64 = 64 * 1024;
/// Maximum in-memory rollback checkpoints retained per [`GitRepoHandler`] (FIFO eviction).
const MAX_REPO_CHECKPOINTS: usize = 64;

/// Explicit allowlist of bare test/build/git executables permitted by [`GitRepoHandler`].
const ALLOWED_REPO_BINARIES: &[&str] = &[
    "cargo", "python3", "python", "pytest", "npm", "node", "go", "git",
];

/// Safe environment variables forwarded to repository test/git subprocesses.
const ALLOWED_SUBPROCESS_ENV_VARS: &[&str] = &[
    "PATH",
    "HOME",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "VIRTUAL_ENV",
];

/// Read-only `git` subcommands allowed when invoked via `ReproduceBug`/`RunTests`.
const ALLOWED_READONLY_GIT_SUBCOMMANDS: &[&str] =
    &["status", "diff", "log", "rev-parse", "show", "branch"];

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
/// and exact byte-level + git `HEAD` rollback checkpoints.
#[derive(Debug)]
pub struct GitRepoHandler {
    repo_root: PathBuf,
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
            checkpoints: Mutex::new(CheckpointStore::default()),
        })
    }

    /// Returns the canonical repository root path.
    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }

    /// Resolves a repository-relative path while failing closed on traversal (`..`),
    /// absolute paths, symlinks, `.git/` tampering (including via symlinks), or escapes outside `repo_root`.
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
        self.verify_canonical_inside_repo(&canonical, relative_path)?;
        Ok(canonical)
    }

    fn verify_canonical_inside_repo(&self, canonical: &Path, label: &str) -> Result<()> {
        let rel_canonical = canonical.strip_prefix(&self.repo_root).map_err(|_| {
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

    fn spawn_bounded_command(&self, program: &str, args: &[String]) -> Result<(bool, String)> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(&self.repo_root)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for var in ALLOWED_SUBPROCESS_ENV_VARS {
            if let Ok(val) = std::env::var(var) {
                cmd.env(var, val);
            }
        }

        let mut child = cmd.spawn().map_err(|err| {
            OmegaError::ExecutionBlocked(format!(
                "failed to spawn command '{program} {}': {err}",
                args.join(" ")
            ))
        })?;

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stdout_handle = thread::spawn(move || read_capped_stream(stdout_pipe));
        let stderr_handle = thread::spawn(move || read_capped_stream(stderr_pipe));

        let deadline = Instant::now() + MAX_REPO_COMMAND_TIMEOUT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = stdout_handle.join();
                        let _ = stderr_handle.join();
                        return Err(OmegaError::ExecutionBlocked(format!(
                            "command '{program}' timed out after {}s",
                            MAX_REPO_COMMAND_TIMEOUT.as_secs()
                        )));
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "failed waiting for command '{program}': {err}"
                    )));
                }
            }
        };

        let stdout = stdout_handle.join().unwrap_or_default();
        let stderr = stderr_handle.join().unwrap_or_default();
        let raw_combined = format!("{stdout}\n{stderr}");
        let combined = truncate_tail(raw_combined.trim(), 4096);
        Ok((status.success(), combined))
    }

    fn run_internal_git(&self, args: &[String]) -> Result<(bool, String)> {
        self.spawn_bounded_command("git", args)
    }

    pub(crate) fn run_allowed_command(&self, argv: &[String]) -> Result<(bool, String)> {
        let Some((program, args)) = argv.split_first() else {
            return Err(OmegaError::ExecutionBlocked(
                "command argv must not be empty".into(),
            ));
        };
        if program.contains('/')
            || program.contains('\\')
            || !ALLOWED_REPO_BINARIES.contains(&program.as_str())
        {
            return Err(OmegaError::ExecutionBlocked(format!(
                "binary '{program}' must be a bare executable name in ALLOWED_REPO_BINARIES"
            )));
        }

        validate_test_command_args(program, args)?;
        self.spawn_bounded_command(program, args)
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
}

fn read_capped_stream<R: Read>(pipe: Option<R>) -> String {
    let Some(reader) = pipe else {
        return String::new();
    };
    let mut buf = Vec::new();
    let _ = reader
        .take(MAX_SUBPROCESS_STREAM_BYTES)
        .read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

fn validate_test_command_args(program: &str, args: &[String]) -> Result<()> {
    match program {
        "python" | "python3" => {
            for arg in args {
                if matches!(arg.as_str(), "-c" | "-" | "--command") || arg.starts_with("-c") {
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "inline code execution flag '{arg}' is blocked for '{program}' test commands"
                    )));
                }
            }
        }
        "node" => {
            for arg in args {
                if matches!(
                    arg.as_str(),
                    "-e" | "--eval" | "-p" | "--print" | "-r" | "--require"
                ) || arg.starts_with("--eval=")
                    || arg.starts_with("--print=")
                    || arg.starts_with("--require=")
                {
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "inline/preload execution flag '{arg}' is blocked for 'node' test commands"
                    )));
                }
            }
        }
        "git" => {
            let Some(subcmd) = args.first() else {
                return Err(OmegaError::ExecutionBlocked(
                    "git test command must specify an allowed read-only subcommand".into(),
                ));
            };
            if !ALLOWED_READONLY_GIT_SUBCOMMANDS.contains(&subcmd.as_str()) {
                return Err(OmegaError::ExecutionBlocked(format!(
                    "git subcommand '{subcmd}' is not allowed in ClickSafe test commands"
                )));
            }
            for arg in args {
                if matches!(
                    arg.as_str(),
                    "-c" | "--config-env" | "--exec-path" | "--git-dir" | "--work-tree"
                ) || arg.starts_with("--upload-pack")
                    || arg.starts_with("--receive-pack")
                    || arg.starts_with("--exec-path=")
                    || arg.starts_with("--git-dir=")
                    || arg.starts_with("--work-tree=")
                {
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "git configuration/override flag '{arg}' is blocked in test commands"
                    )));
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_safe_git_ref(label: &str, value: &str) -> Result<()> {
    if value.trim().is_empty()
        || value.starts_with('-')
        || value.contains("..")
        || value.contains(':')
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(OmegaError::ExecutionBlocked(format!(
            "unsafe git {label} '{value}' rejected fail-closed"
        )));
    }
    Ok(())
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
        // Defense-in-depth (C-1): fail closed if declared node risk_tier understates action risk.
        let _ = self.effective_risk_tier(node)?;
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
                let (added, add_out) = self.run_internal_git(&["add".into(), "-A".into()])?;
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
            self.verify_canonical_inside_repo(&check_path, &target_file.display().to_string())?;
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
            validate_safe_git_ref("head commit", &head)?;
            let _ =
                self.run_internal_git(&["reset".into(), "--mixed".into(), "--".into(), head])?;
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
