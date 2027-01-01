//! Durable crash-safe multi-repository job queue (`v8.0` Phase 1).
//!
//! Stores [`FleetJobRecord`] entries atomically (`tmp` + `rename`, `0o600` on Unix)
//! with strict DoS bounds (`MAX_FLEET_JOBS = 512`) and fail-closed path/ID validation.

use omega_core::{AutonomyLevel, OmegaError, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Hard cap on total persisted jobs retained in a single [`FleetJobStore`].
pub const MAX_FLEET_JOBS: usize = 512;
/// Hard cap on persisted fleet store file size loaded from disk (`4 MiB`).
pub const MAX_FLEET_STORE_BYTES: u64 = 4 * 1024 * 1024;
/// Hard cap on retries allowed for crash-recovered jobs.
pub const MAX_FLEET_JOB_RETRIES: u32 = 3;

/// Priority tier governing scheduling order across queued fleet jobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetJobPriority {
    /// Background maintenance or low-urgency tasks.
    Low,
    /// Standard developer or CI tasks (default).
    #[default]
    Normal,
    /// Priority bug fixes or release blockers.
    High,
    /// Emergency hotfixes scheduled ahead of all lower tiers.
    Critical,
}

impl FleetJobPriority {
    /// Parses `"low"`, `"normal"`, `"high"`, or `"critical"` fail-closed.
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "low" => Ok(Self::Low),
            "normal" | "medium" => Ok(Self::Normal),
            "high" => Ok(Self::High),
            "critical" | "urgent" => Ok(Self::Critical),
            other => Err(OmegaError::Config(format!(
                "unsupported fleet priority '{other}' (expected low|normal|high|critical)"
            ))),
        }
    }
}

/// Execution engine selected for a [`FleetJobSpec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetJobEngine {
    /// Controlled multi-turn ReAct tool loop.
    React,
    /// Deterministic 3-stage Multi-Role orchestration (`Coder` -> `L0 Auditor` -> `Verifier`).
    #[default]
    MultiRole,
    /// Deterministic `--goal` PlanGraph DAG synthesis.
    PlanGraph,
}

impl FleetJobEngine {
    /// Parses `"react"`, `"multi_role"`, or `"plan_graph"` fail-closed.
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "react" => Ok(Self::React),
            "multi_role" | "multirole" | "multi-role" => Ok(Self::MultiRole),
            "plan_graph" | "plangraph" | "goal" => Ok(Self::PlanGraph),
            other => Err(OmegaError::Config(format!(
                "unsupported fleet engine '{other}' (expected react|multi_role|plan_graph)"
            ))),
        }
    }

    /// Canonical string identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::React => "react",
            Self::MultiRole => "multi_role",
            Self::PlanGraph => "plan_graph",
        }
    }
}

/// Lifecycle state of a [`FleetJobRecord`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetJobStatus {
    /// Waiting to be claimed by a worker.
    Queued,
    /// Actively executing under a per-repo exclusive lock.
    Running,
    /// Completed and verified cleanly.
    Completed,
    /// Failed or rejected fail-closed (with repo rolled back cleanly).
    Failed,
    /// Canceled by operator before execution completed.
    Canceled,
    /// Halted fail-closed because the global Fleet KillSwitch or fleet budget triggered.
    BlockedByKillSwitch,
}

impl FleetJobStatus {
    /// Returns `true` for terminal states.
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Canceled | Self::BlockedByKillSwitch
        )
    }
}

/// Declarative specification submitted to [`FleetJobStore::enqueue`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FleetJobSpec {
    /// Unique ASCII job identifier (`1..=64` `[A-Za-z0-9._-]`).
    pub job_id: String,
    /// Target Git repository root path.
    pub repo_root: PathBuf,
    /// Natural-language bug-fix or maintenance objective.
    pub objective: String,
    /// Allowlisted verification command argv.
    pub test_command: Vec<String>,
    /// Execution engine (`MultiRole` default).
    #[serde(default)]
    pub engine: FleetJobEngine,
    /// Autonomy level governing execution (default `L2BoundedReversible`).
    #[serde(default = "default_fleet_autonomy")]
    pub autonomy_level: AutonomyLevel,
    /// Scheduling priority tier.
    #[serde(default)]
    pub priority: FleetJobPriority,
    /// Max turns (`1..=24`, default `8`).
    #[serde(default = "default_fleet_max_turns")]
    pub max_turns: usize,
    /// Optional per-job token budget cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    /// Optional per-job cost cap in micro-USD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cost_micros: Option<u64>,
    /// Sandbox mode string (`strict`, `host`, `auto`, `bwrap`, `seatbelt`, `docker`).
    #[serde(default = "default_fleet_sandbox")]
    pub sandbox_mode: String,
    /// Max automatic crash-recovery retries (`0..=3`, default `1`).
    #[serde(default = "default_fleet_max_retries")]
    pub max_retries: u32,
}

fn default_fleet_autonomy() -> AutonomyLevel {
    AutonomyLevel::L2BoundedReversible
}

fn default_fleet_max_turns() -> usize {
    8
}

fn default_fleet_sandbox() -> String {
    "strict".into()
}

fn default_fleet_max_retries() -> u32 {
    1
}

impl FleetJobSpec {
    /// Validates job ID, repository root, objective, test command, and numeric caps fail-closed.
    pub fn validate(&self) -> Result<()> {
        let id = self.job_id.trim();
        if id.is_empty()
            || id.len() > 64
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(OmegaError::Config(format!(
                "invalid fleet job_id '{id}' (expected 1..=64 [A-Za-z0-9._-])"
            )));
        }
        if self.objective.trim().is_empty() || self.objective.len() > 8192 {
            return Err(OmegaError::Config(
                "fleet job objective must be 1..=8192 bytes".into(),
            ));
        }
        if self.test_command.is_empty() {
            return Err(OmegaError::Config(
                "fleet job test_command must not be empty".into(),
            ));
        }
        if !self.repo_root.is_dir() {
            return Err(OmegaError::Config(format!(
                "fleet job repo_root '{}' does not exist or is not a directory",
                self.repo_root.display()
            )));
        }
        if !(1..=24).contains(&self.max_turns) {
            return Err(OmegaError::Config(format!(
                "fleet job max_turns {} out of bounds (1..=24)",
                self.max_turns
            )));
        }
        if self.max_retries > MAX_FLEET_JOB_RETRIES {
            return Err(OmegaError::Config(format!(
                "fleet job max_retries {} exceeds cap ({MAX_FLEET_JOB_RETRIES})",
                self.max_retries
            )));
        }
        let _ = crate::sandbox::SandboxMode::parse(&self.sandbox_mode)?;
        Ok(())
    }

    /// Returns the canonicalized repository path used for strict per-repo serialization locking.
    pub fn canonical_repo_root(&self) -> Result<PathBuf> {
        fs::canonicalize(&self.repo_root).map_err(|e| {
            OmegaError::Persist(format!(
                "failed to canonicalize fleet repo_root '{}': {e}",
                self.repo_root.display()
            ))
        })
    }
}

/// Durable persisted record tracking one job's complete lifecycle and audit proof.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FleetJobRecord {
    /// Job specification.
    pub spec: FleetJobSpec,
    /// Current lifecycle state.
    pub status: FleetJobStatus,
    /// Number of crash-recovery retries performed.
    pub retry_count: u32,
    /// Unix epoch seconds when enqueued.
    pub created_at_secs: u64,
    /// Unix epoch seconds when execution last began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_secs: Option<u64>,
    /// Unix epoch seconds when execution finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_secs: Option<u64>,
    /// Cumulative tokens consumed by this job.
    pub tokens_used: u64,
    /// Cumulative cost in micro-USD consumed by this job.
    pub cost_micros: u64,
    /// Optional SHA-256 audit chain head from Multi-Role orchestration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_chain_hash: Option<String>,
    /// Concise completion summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Failure or cancellation diagnostic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Aggregate queue counts across all persisted jobs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetQueueSummary {
    /// Total persisted jobs.
    pub total: usize,
    /// Queued jobs awaiting execution.
    pub queued: usize,
    /// Currently running jobs.
    pub running: usize,
    /// Completed jobs.
    pub completed: usize,
    /// Failed jobs.
    pub failed: usize,
    /// Canceled jobs.
    pub canceled: usize,
    /// Jobs blocked by KillSwitch or fleet budget.
    pub blocked: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedFleetState {
    version: u32,
    jobs: BTreeMap<String, FleetJobRecord>,
}

/// Crash-safe, atomically persisted multi-repo job queue.
pub struct FleetJobStore {
    path: PathBuf,
    state: Mutex<PersistedFleetState>,
}

impl FleetJobStore {
    /// Opens (or initializes) a durable [`FleetJobStore`] at `path`, failing closed on corrupt JSON.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let state = if path.exists() {
            let meta = fs::metadata(&path).map_err(|e| {
                OmegaError::Persist(format!("stat fleet store '{}': {e}", path.display()))
            })?;
            if meta.len() > MAX_FLEET_STORE_BYTES {
                return Err(OmegaError::Config(format!(
                    "fleet store '{}' exceeds {MAX_FLEET_STORE_BYTES} bytes cap",
                    path.display()
                )));
            }
            let raw = fs::read_to_string(&path).map_err(|e| {
                OmegaError::Persist(format!("read fleet store '{}': {e}", path.display()))
            })?;
            serde_json::from_str::<PersistedFleetState>(&raw).map_err(|e| {
                OmegaError::Persist(format!(
                    "corrupt fleet store JSON '{}': {e}",
                    path.display()
                ))
            })?
        } else {
            PersistedFleetState {
                version: 1,
                jobs: BTreeMap::new(),
            }
        };
        Ok(Self {
            path,
            state: Mutex::new(state),
        })
    }

    /// Path of the backing JSON file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Validates and enqueues a new [`FleetJobSpec`], persisting atomically to disk.
    pub fn enqueue(&self, spec: FleetJobSpec) -> Result<FleetJobRecord> {
        spec.validate()?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.jobs.contains_key(&spec.job_id) {
            return Err(OmegaError::Config(format!(
                "duplicate fleet job_id '{}'",
                spec.job_id
            )));
        }
        if guard.jobs.len() >= MAX_FLEET_JOBS {
            return Err(OmegaError::ConstraintViolation(format!(
                "fleet job store reached capacity ({MAX_FLEET_JOBS} jobs)"
            )));
        }
        let rec = FleetJobRecord {
            spec: spec.clone(),
            status: FleetJobStatus::Queued,
            retry_count: 0,
            created_at_secs: now_epoch_secs(),
            started_at_secs: None,
            finished_at_secs: None,
            tokens_used: 0,
            cost_micros: 0,
            audit_chain_hash: None,
            summary: None,
            error: None,
        };
        guard.jobs.insert(spec.job_id, rec.clone());
        persist_atomic(&self.path, &guard)?;
        Ok(rec)
    }

    /// Returns a snapshot of a single job by ID.
    pub fn get(&self, job_id: &str) -> Option<FleetJobRecord> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .jobs
            .get(job_id)
            .cloned()
    }

    /// Lists all jobs ordered by priority descending, then creation timestamp ascending.
    pub fn list(&self) -> Vec<FleetJobRecord> {
        let mut items: Vec<FleetJobRecord> = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .jobs
            .values()
            .cloned()
            .collect();
        items.sort_by(|a, b| {
            b.spec
                .priority
                .cmp(&a.spec.priority)
                .then_with(|| a.created_at_secs.cmp(&b.created_at_secs))
                .then_with(|| a.spec.job_id.cmp(&b.spec.job_id))
        });
        items
    }

    /// Returns aggregate counts by status.
    pub fn summary(&self) -> FleetQueueSummary {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = FleetQueueSummary {
            total: guard.jobs.len(),
            ..FleetQueueSummary::default()
        };
        for job in guard.jobs.values() {
            match job.status {
                FleetJobStatus::Queued => s.queued += 1,
                FleetJobStatus::Running => s.running += 1,
                FleetJobStatus::Completed => s.completed += 1,
                FleetJobStatus::Failed => s.failed += 1,
                FleetJobStatus::Canceled => s.canceled += 1,
                FleetJobStatus::BlockedByKillSwitch => s.blocked += 1,
            }
        }
        s
    }

    /// Cancels a non-terminal job fail-closed.
    pub fn cancel(&self, job_id: &str, reason: &str) -> Result<FleetJobRecord> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(job) = guard.jobs.get_mut(job_id) else {
            return Err(OmegaError::Config(format!(
                "fleet job '{job_id}' not found"
            )));
        };
        if job.status.is_terminal() {
            return Err(OmegaError::ExecutionBlocked(format!(
                "fleet job '{job_id}' is already terminal ({:?})",
                job.status
            )));
        }
        job.status = FleetJobStatus::Canceled;
        job.finished_at_secs = Some(now_epoch_secs());
        job.error = Some(reason.to_string());
        let updated = job.clone();
        persist_atomic(&self.path, &guard)?;
        Ok(updated)
    }

    /// Recovers jobs left in `Running` state after an unexpected crash: requeues up to
    /// `max_retries` or transitions to `Failed` when retries are exhausted.
    pub fn recover_interrupted_jobs(&self) -> Result<usize> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut recovered = 0usize;
        for job in guard.jobs.values_mut() {
            if job.status == FleetJobStatus::Running {
                recovered += 1;
                if job.retry_count < job.spec.max_retries {
                    job.retry_count += 1;
                    job.status = FleetJobStatus::Queued;
                    job.error = Some(format!(
                        "recovered interrupted run (retry {}/{})",
                        job.retry_count, job.spec.max_retries
                    ));
                } else {
                    job.status = FleetJobStatus::Failed;
                    job.finished_at_secs = Some(now_epoch_secs());
                    job.error = Some(format!(
                        "interrupted run exhausted max_retries ({})",
                        job.spec.max_retries
                    ));
                }
            }
        }
        if recovered > 0 {
            persist_atomic(&self.path, &guard)?;
        }
        Ok(recovered)
    }

    pub(super) fn update_record<F>(&self, job_id: &str, f: F) -> Result<FleetJobRecord>
    where
        F: FnOnce(&mut FleetJobRecord),
    {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(job) = guard.jobs.get_mut(job_id) else {
            return Err(OmegaError::Config(format!(
                "fleet job '{job_id}' not found"
            )));
        };
        f(job);
        let cloned = job.clone();
        persist_atomic(&self.path, &guard)?;
        Ok(cloned)
    }
}

pub(super) fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn persist_atomic(path: &Path, state: &PersistedFleetState) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                OmegaError::Persist(format!("create fleet dir '{}': {e}", parent.display()))
            })?;
        }
    }
    let payload = serde_json::to_vec_pretty(state)
        .map_err(|e| OmegaError::Persist(format!("serialize fleet store: {e}")))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, &payload)
        .map_err(|e| OmegaError::Persist(format!("write fleet tmp '{}': {e}", tmp.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)).map_err(|e| {
            OmegaError::Persist(format!(
                "set permissions on fleet tmp '{}': {e}",
                tmp.display()
            ))
        })?;
    }
    fs::rename(&tmp, path).map_err(|e| {
        OmegaError::Persist(format!(
            "atomic rename '{}' -> '{}': {e}",
            tmp.display(),
            path.display()
        ))
    })?;
    Ok(())
}
