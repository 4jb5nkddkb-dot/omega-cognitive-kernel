//! Bounded multi-repository autonomous fleet scheduler (`v8.0` Phase 1).
//!
//! Executes queued [`FleetJobRecord`] items across multiple Git repositories concurrently
//! (`max_concurrency` `1..=8`) while strictly enforcing:
//! - **Per-repo exclusive serialization:** two jobs targeting the same canonical repository
//!   root never run concurrently (zero Git index races or overlapping file mutations).
//! - **Global Fleet KillSwitch:** tripping the switch immediately cancels active workers
//!   via `RepoFixRunHooks::cancel_flag` and marks remaining queued jobs `BlockedByKillSwitch`.
//! - **Global Fleet Budget Guard:** cumulative token and micro-USD cost caps fail closed
//!   across the entire fleet once exceeded.
//! - **Crash Recovery:** interrupted `Running` jobs are cleanly recovered on startup.

pub mod audit;
pub mod dispatch;
pub mod federated_audit;
pub mod node_auth;
pub mod store;
#[cfg(test)]
mod tests;

pub use audit::{
    compute_fleet_audit_entry_hash, verify_fleet_audit_chain, FleetAuditEntry, FleetAuditEventKind,
    FleetAuditLedger, FLEET_AUDIT_GENESIS_HASH, MAX_FLEET_AUDIT_BYTES, MAX_FLEET_AUDIT_ENTRIES,
};
pub use dispatch::{
    NodeKeyResolver, RemoteDispatchRequest, RemoteDispatchResponse, RemoteWorkerClient,
    RemoteWorkerHandler, RemoteWorkerServer, RemoteWorkerServerConfig, RemoteWorkerServerHandle,
    DEFAULT_REMOTE_DISPATCH_TIMEOUT_SECS, MAX_REMOTE_DISPATCH_BYTES,
};
pub use federated_audit::{
    compute_federated_audit_root, FederatedAuditAggregator, FederatedAuditSummary,
    FederatedNodeStatus, NodeAuditBundle, MAX_FEDERATED_AUDIT_BYTES, MAX_FEDERATED_AUDIT_NODES,
};
pub use node_auth::{
    current_unix_secs, sign_node_envelope, validate_node_token, validate_sha256_hex,
    verify_signed_node_envelope, FleetNodeIdentity, FleetNodeRegistry, FleetNodeRole,
    FleetNodeTrustPolicy, FleetTransportSecurityMode, NodeAuthVerificationReceipt,
    NonceReplayWindow, SignedNodeEnvelope, FLEET_PROTOCOL_VERSION, MAX_FLEET_NODES,
    MAX_NODE_CLOCK_SKEW_SECS, MAX_REPLAY_NONCES,
};
pub use store::{
    FleetJobEngine, FleetJobPriority, FleetJobRecord, FleetJobSpec, FleetJobStatus, FleetJobStore,
    FleetQueueSummary, MAX_FLEET_JOBS, MAX_FLEET_JOB_RETRIES, MAX_FLEET_STORE_BYTES,
};

use crate::executor::PlanRunOutcome;
use crate::multi_role::{run_multi_role_fix_with_hooks, MultiRoleFixOptions, MultiRoleOutcome};
use crate::runner::{
    run_repo_fix_goal_with_hooks, run_repo_fix_react_with_hooks, GoalFixOptions, ReactFixOptions,
    ReactRunOutcome, RepoFixLlmOptions, RepoFixOptions, RepoFixRunHooks,
};
use crate::sandbox::{SandboxConfig, SandboxMode};
use omega_core::{OmegaError, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Maximum concurrent repository workers allowed in a single [`FleetScheduler`].
pub const MAX_FLEET_CONCURRENCY: usize = 8;

/// Configuration for [`FleetScheduler`].
#[derive(Debug, Clone)]
pub struct FleetSchedulerConfig {
    /// Maximum number of distinct repositories processed concurrently (`1..=8`, default `2`).
    pub max_concurrency: usize,
    /// Optional fleet-wide cumulative token budget cap (fails closed when reached).
    pub max_fleet_tokens: Option<u64>,
    /// Optional fleet-wide cumulative cost cap in micro-USD (fails closed when reached).
    pub max_fleet_cost_micros: Option<u64>,
    /// Optional HTTP LLM options used by the default built-in executor.
    pub llm: Option<RepoFixLlmOptions>,
}

impl Default for FleetSchedulerConfig {
    fn default() -> Self {
        Self {
            max_concurrency: 2,
            max_fleet_tokens: None,
            max_fleet_cost_micros: None,
            llm: None,
        }
    }
}

/// Result produced by executing one [`FleetJobRecord`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FleetExecutionOutput {
    /// Whether the job passed verification & governance audit.
    pub succeeded: bool,
    /// Tokens consumed by this job.
    pub tokens_used: u64,
    /// Cost in micro-USD consumed by this job.
    pub cost_micros: u64,
    /// Optional SHA-256 audit chain head (Multi-Role runs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_chain_hash: Option<String>,
    /// Human-readable outcome summary.
    pub summary: String,
    /// Failure diagnostic when `succeeded == false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Pluggable job execution callback (custom tests, offline runners, or live LLM runners).
pub type FleetJobExecutor =
    Arc<dyn Fn(&FleetJobRecord, &RepoFixRunHooks) -> Result<FleetExecutionOutput> + Send + Sync>;

/// Summary report returned after [`FleetScheduler::run_pending_batch`] drains eligible work.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FleetBatchReport {
    /// Number of crash-interrupted jobs recovered prior to scheduling.
    pub recovered_jobs: usize,
    /// Number of jobs executed in this batch.
    pub executed_jobs: usize,
    /// Number of jobs that completed & verified cleanly.
    pub completed_jobs: usize,
    /// Number of jobs that failed or were rejected by audit.
    pub failed_jobs: usize,
    /// Number of queued jobs blocked fail-closed by KillSwitch or fleet budget cap.
    pub blocked_jobs: usize,
    /// Cumulative tokens consumed across the fleet.
    pub total_tokens_used: u64,
    /// Cumulative micro-USD cost consumed across the fleet.
    pub total_cost_micros: u64,
    /// Whether the global Fleet KillSwitch was active.
    pub kill_switch_tripped: bool,
    /// Wall-clock batch duration in milliseconds.
    pub elapsed_ms: u64,
    /// Final queue counts.
    pub queue_summary: FleetQueueSummary,
}

/// Multi-repository bounded scheduler coordinating concurrent workers with per-repo locks.
pub struct FleetScheduler {
    store: Arc<FleetJobStore>,
    config: FleetSchedulerConfig,
    kill_switch: Arc<AtomicBool>,
    active_repos: Mutex<BTreeSet<PathBuf>>,
    total_tokens: AtomicU64,
    total_cost_micros: AtomicU64,
}

impl FleetScheduler {
    /// Creates a new [`FleetScheduler`] bound to a durable [`FleetJobStore`].
    pub fn new(store: Arc<FleetJobStore>, mut config: FleetSchedulerConfig) -> Self {
        config.max_concurrency = config.max_concurrency.clamp(1, MAX_FLEET_CONCURRENCY);
        Self {
            store,
            config,
            kill_switch: Arc::new(AtomicBool::new(false)),
            active_repos: Mutex::new(BTreeSet::new()),
            total_tokens: AtomicU64::new(0),
            total_cost_micros: AtomicU64::new(0),
        }
    }

    /// Attaches an externally owned global Fleet KillSwitch flag (e.g., from Control Tower or Python SDK).
    pub fn with_kill_switch(mut self, kill_switch: Arc<AtomicBool>) -> Self {
        self.kill_switch = kill_switch;
        self
    }

    /// Returns the shared [`FleetJobStore`].
    pub fn store(&self) -> &Arc<FleetJobStore> {
        &self.store
    }

    /// Returns a clone of the shared global Fleet KillSwitch flag.
    pub fn kill_switch_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.kill_switch)
    }

    /// Trips the global Fleet KillSwitch, halting all running and queued jobs fail-closed.
    pub fn trip_kill_switch(&self) {
        self.kill_switch.store(true, Ordering::SeqCst);
    }

    /// Returns `true` if the global Fleet KillSwitch has been tripped.
    pub fn is_kill_switch_tripped(&self) -> bool {
        self.kill_switch.load(Ordering::SeqCst)
    }

    fn budget_exceeded_reason(&self) -> Option<String> {
        if let Some(cap) = self.config.max_fleet_tokens {
            let used = self.total_tokens.load(Ordering::Acquire);
            if used >= cap {
                return Some(format!("fleet token budget exhausted ({used}/{cap})"));
            }
        }
        if let Some(cap) = self.config.max_fleet_cost_micros {
            let used = self.total_cost_micros.load(Ordering::Acquire);
            if used >= cap {
                return Some(format!(
                    "fleet cost budget exhausted ({used}/{cap} micro-USD)"
                ));
            }
        }
        None
    }

    /// Drains all currently queued jobs using up to `max_concurrency` worker threads while
    /// strictly serializing jobs targeting the same canonical repository root.
    pub fn run_pending_batch(
        &self,
        custom_executor: Option<FleetJobExecutor>,
    ) -> Result<FleetBatchReport> {
        let start = Instant::now();
        let recovered_jobs = self.store.recover_interrupted_jobs()?;
        let executor: FleetJobExecutor = match custom_executor {
            Some(exec) => exec,
            None => {
                let llm = self.config.llm.clone();
                Arc::new(move |job, hooks| run_default_fleet_job(job, llm.as_ref(), hooks))
            }
        };

        let executed_jobs = AtomicU64::new(0);
        let completed_jobs = AtomicU64::new(0);
        let failed_jobs = AtomicU64::new(0);
        let blocked_jobs = AtomicU64::new(0);

        let workers = self.config.max_concurrency;
        std::thread::scope(|scope| {
            for _ in 0..workers {
                let exec = Arc::clone(&executor);
                let exec_cnt = &executed_jobs;
                let ok_cnt = &completed_jobs;
                let fail_cnt = &failed_jobs;
                let block_cnt = &blocked_jobs;
                scope.spawn(move || loop {
                    if self.is_kill_switch_tripped() {
                        let newly_blocked =
                            self.block_all_queued("blocked by global Fleet KillSwitch");
                        block_cnt.fetch_add(newly_blocked as u64, Ordering::Relaxed);
                        break;
                    }
                    if let Some(reason) = self.budget_exceeded_reason() {
                        let newly_blocked = self.block_all_queued(&reason);
                        block_cnt.fetch_add(newly_blocked as u64, Ordering::Relaxed);
                        break;
                    }

                    match self.claim_next_runnable_job() {
                        ClaimOutcome::Claimed(job, canonical_repo) => {
                            exec_cnt.fetch_add(1, Ordering::Relaxed);
                            let hooks = RepoFixRunHooks {
                                cancel_flag: Some(Arc::clone(&self.kill_switch)),
                                ..RepoFixRunHooks::default()
                            };
                            let outcome = exec(&job, &hooks);
                            let finished = store::now_epoch_secs();
                            match outcome {
                                Ok(out) => {
                                    self.total_tokens
                                        .fetch_add(out.tokens_used, Ordering::SeqCst);
                                    self.total_cost_micros
                                        .fetch_add(out.cost_micros, Ordering::SeqCst);
                                    if out.succeeded {
                                        ok_cnt.fetch_add(1, Ordering::Relaxed);
                                    } else {
                                        fail_cnt.fetch_add(1, Ordering::Relaxed);
                                    }
                                    let _ = self.store.update_record(&job.spec.job_id, |rec| {
                                        rec.status = if out.succeeded {
                                            FleetJobStatus::Completed
                                        } else {
                                            FleetJobStatus::Failed
                                        };
                                        rec.finished_at_secs = Some(finished);
                                        rec.tokens_used = out.tokens_used;
                                        rec.cost_micros = out.cost_micros;
                                        rec.audit_chain_hash = out.audit_chain_hash;
                                        rec.summary = Some(out.summary);
                                        rec.error = out.error;
                                    });
                                }
                                Err(err) => {
                                    fail_cnt.fetch_add(1, Ordering::Relaxed);
                                    let _ = self.store.update_record(&job.spec.job_id, |rec| {
                                        rec.status = if self.is_kill_switch_tripped() {
                                            FleetJobStatus::BlockedByKillSwitch
                                        } else {
                                            FleetJobStatus::Failed
                                        };
                                        rec.finished_at_secs = Some(finished);
                                        rec.error = Some(err.to_string());
                                    });
                                }
                            }
                            self.release_repo_lock(&canonical_repo);
                        }
                        ClaimOutcome::WaitForRepoLock => {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        ClaimOutcome::Empty => break,
                    }
                });
            }
        });

        Ok(FleetBatchReport {
            recovered_jobs,
            executed_jobs: executed_jobs.load(Ordering::Relaxed) as usize,
            completed_jobs: completed_jobs.load(Ordering::Relaxed) as usize,
            failed_jobs: failed_jobs.load(Ordering::Relaxed) as usize,
            blocked_jobs: blocked_jobs.load(Ordering::Relaxed) as usize,
            total_tokens_used: self.total_tokens.load(Ordering::Acquire),
            total_cost_micros: self.total_cost_micros.load(Ordering::Acquire),
            kill_switch_tripped: self.is_kill_switch_tripped(),
            elapsed_ms: start.elapsed().as_millis() as u64,
            queue_summary: self.store.summary(),
        })
    }

    fn claim_next_runnable_job(&self) -> ClaimOutcome {
        let mut active = self.active_repos.lock().unwrap_or_else(|e| e.into_inner());
        let candidates = self.store.list();
        let mut any_queued = false;
        for job in candidates {
            if job.status != FleetJobStatus::Queued {
                continue;
            }
            any_queued = true;
            let Ok(canonical) = job.spec.canonical_repo_root() else {
                let _ = self.store.update_record(&job.spec.job_id, |rec| {
                    rec.status = FleetJobStatus::Failed;
                    rec.finished_at_secs = Some(store::now_epoch_secs());
                    rec.error = Some("repo_root no longer exists".into());
                });
                continue;
            };
            if active.contains(&canonical) {
                continue;
            }
            // Atomically claim the job under the active_repos mutex.
            if let Ok(claimed) = self.store.update_record(&job.spec.job_id, |rec| {
                rec.status = FleetJobStatus::Running;
                rec.started_at_secs = Some(store::now_epoch_secs());
            }) {
                active.insert(canonical.clone());
                return ClaimOutcome::Claimed(Box::new(claimed), canonical);
            }
        }
        if any_queued {
            ClaimOutcome::WaitForRepoLock
        } else {
            ClaimOutcome::Empty
        }
    }

    fn release_repo_lock(&self, canonical_repo: &PathBuf) {
        self.active_repos
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(canonical_repo);
    }

    fn block_all_queued(&self, reason: &str) -> usize {
        let _lock = self.active_repos.lock().unwrap_or_else(|e| e.into_inner());
        let mut count = 0usize;
        for job in self.store.list() {
            if job.status == FleetJobStatus::Queued
                && self
                    .store
                    .update_record(&job.spec.job_id, |rec| {
                        rec.status = FleetJobStatus::BlockedByKillSwitch;
                        rec.finished_at_secs = Some(store::now_epoch_secs());
                        rec.error = Some(reason.to_string());
                    })
                    .is_ok()
            {
                count += 1;
            }
        }
        count
    }
}

enum ClaimOutcome {
    Claimed(Box<FleetJobRecord>, PathBuf),
    WaitForRepoLock,
    Empty,
}

fn run_default_fleet_job(
    job: &FleetJobRecord,
    llm: Option<&RepoFixLlmOptions>,
    hooks: &RepoFixRunHooks,
) -> Result<FleetExecutionOutput> {
    let Some(llm_opts) = llm else {
        return Err(OmegaError::Config(
            "fleet scheduler requires configured LLM options or a custom FleetJobExecutor".into(),
        ));
    };
    let sandbox_mode = SandboxMode::parse(&job.spec.sandbox_mode)?;
    let base = RepoFixOptions {
        level: job.spec.autonomy_level,
        memory_path: None,
        llm: Some(llm_opts.clone()),
        skip_verifier: false,
        sandbox: SandboxConfig {
            mode: sandbox_mode,
            ..SandboxConfig::default()
        },
    };
    match job.spec.engine {
        FleetJobEngine::MultiRole => {
            let opts = MultiRoleFixOptions {
                objective: job.spec.objective.clone(),
                test_command: job.spec.test_command.clone(),
                coder_max_turns: job.spec.max_turns,
                max_tokens: job.spec.max_tokens,
                max_cost_micros: job.spec.max_cost_micros,
                base,
                ..MultiRoleFixOptions::default()
            };
            let mr = run_multi_role_fix_with_hooks(&job.spec.repo_root, &opts, hooks)?;
            let (succeeded, summary, error) = match mr.outcome {
                MultiRoleOutcome::ApprovedAndVerified { summary } => (true, summary, None),
                MultiRoleOutcome::RejectedByAuditor { reason } => {
                    (false, "rejected_by_auditor".into(), Some(reason))
                }
                MultiRoleOutcome::FailedVerification { reason } => {
                    (false, "failed_verification".into(), Some(reason))
                }
                MultiRoleOutcome::CoderFailed { reason } => {
                    (false, "coder_failed".into(), Some(reason))
                }
            };
            Ok(FleetExecutionOutput {
                succeeded,
                tokens_used: mr.reasoning_ledger.total_tokens,
                cost_micros: mr.reasoning_ledger.total_cost_micros,
                audit_chain_hash: Some(mr.audit_chain_hash),
                summary,
                error,
            })
        }
        FleetJobEngine::React => {
            let opts = ReactFixOptions {
                objective: job.spec.objective.clone(),
                test_command: job.spec.test_command.clone(),
                max_turns: job.spec.max_turns,
                max_tokens: job.spec.max_tokens,
                max_cost_micros: job.spec.max_cost_micros,
                base,
                ..ReactFixOptions::default()
            };
            let rep = run_repo_fix_react_with_hooks(&job.spec.repo_root, &opts, hooks)?;
            let (succeeded, summary, error) = match rep.outcome {
                ReactRunOutcome::Completed { summary } => (true, summary, None),
                ReactRunOutcome::Halted { reason } | ReactRunOutcome::Failed { reason } => {
                    (false, "react_failed".into(), Some(reason))
                }
            };
            Ok(FleetExecutionOutput {
                succeeded,
                tokens_used: rep.reasoning_ledger.total_tokens,
                cost_micros: rep.reasoning_ledger.total_cost_micros,
                audit_chain_hash: None,
                summary,
                error,
            })
        }
        FleetJobEngine::PlanGraph => {
            let state_path = job
                .spec
                .repo_root
                .with_extension(format!("{}.plan_state.json", job.spec.job_id));
            let opts = GoalFixOptions {
                objective: job.spec.objective.clone(),
                test_command: job.spec.test_command.clone(),
                max_replans: 2,
                max_tokens: job.spec.max_tokens,
                max_cost_micros: job.spec.max_cost_micros,
                base,
                ..GoalFixOptions::default()
            };
            let rep = run_repo_fix_goal_with_hooks(&job.spec.repo_root, &state_path, &opts, hooks)?;
            let _ = std::fs::remove_file(&state_path);
            let succeeded = matches!(rep.outcome, PlanRunOutcome::Completed);
            Ok(FleetExecutionOutput {
                succeeded,
                tokens_used: rep.reasoning_ledger.total_tokens,
                cost_micros: rep.reasoning_ledger.total_cost_micros,
                audit_chain_hash: None,
                summary: format!("{:?}", rep.outcome),
                error: if succeeded {
                    None
                } else {
                    Some(format!("{:?}", rep.outcome))
                },
            })
        }
    }
}
