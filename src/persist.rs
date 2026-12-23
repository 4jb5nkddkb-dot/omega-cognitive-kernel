//! Disk persistence for kernel state (S2 product surface).

#[allow(unused_imports)]
use crate::prelude::*;

use crate::error::{OmegaError, Result};
use crate::memory::case::Case;
use crate::memory::strategy::Strategy;
use crate::types::{CognitivePatch, MetaMetrics, RuleEffect};
use alloc::collections::BTreeMap;
use serde::{Deserialize, Serialize};
use std::fs;
#[cfg(feature = "async")]
use std::future::Future;
use std::io::Read;
use std::path::{Path, PathBuf};

#[cfg(feature = "std")]
use crate::safety::StorageLock;
#[cfg(feature = "async")]
use std::pin::Pin;

/// Constant defining default state path.
pub const DEFAULT_STATE_PATH: &str = ".omega/state.json";
/// Maximum serialized snapshot accepted by file and string loaders.
pub const MAX_SNAPSHOT_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum number of entries in each persisted collection.
pub const MAX_SNAPSHOT_COLLECTION_ITEMS: usize = 1_000_000;

/// Current on-disk schema. Bump only with a migration path.
pub const CURRENT_SCHEMA_VERSION: u32 = 7;

fn default_schema_version() -> u32 {
    0
}

/// Pre-v2 default for the L1 self-modify master switch was `false` (safe).
fn default_self_modify_enabled() -> bool {
    false
}

/// Pre-v2 the cooldown counter started "warm" so the first patch could fire
/// immediately once self-modify was enabled.
fn default_steps_since_last_patch() -> u64 {
    100
}

fn default_l2_enabled() -> bool {
    // Missing legacy flags must not acquire permission to alter L0 on upgrade.
    false
}

fn default_l2_commit_threshold() -> f64 {
    0.82
}

fn default_l2_commit_cooldown() -> u64 {
    5
}

fn default_l2_negative_reward_required() -> u32 {
    3
}

fn default_l2_detector_window() -> usize {
    4
}

fn default_l2_detector_pred_threshold() -> f64 {
    0.58
}

fn default_l2_detector_self_ref_threshold() -> f64 {
    0.50
}

fn default_l2_detector_cooldown() -> usize {
    5
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// Data structure representing external loop state.
pub struct ExternalLoopState {
    #[serde(default)]
    /// Identifier for the last external step.
    pub last_external_step_id: Option<u64>,
    /// Cooldown for this value.
    pub cooldown: crate::orchestrator::CooldownTracker,
    #[serde(default)]
    /// Identifier for the last checkpoint.
    pub last_checkpoint_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Most recent checkpoint UUID.
    pub last_checkpoint_uuid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Optional current params.
    pub current_params: Option<std::collections::BTreeMap<String, f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Most recent checkpoint params.
    pub last_checkpoint_params: Option<std::collections::BTreeMap<String, f64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
/// Serializable snapshot of the kernel state.
pub struct KernelSnapshot {
    /// On-disk schema version. Missing / 0 treated as pre-0.5 and migrated up to
    /// [`CURRENT_SCHEMA_VERSION`] (currently 7) on load.
    #[serde(default = "default_schema_version")]
    pub version: u32,
    /// Total number of kernel steps completed.
    pub total_steps: u64,
    /// Mapping of biases.
    pub biases: BTreeMap<String, f64>,
    /// Mapping of constraints.
    pub constraints: BTreeMap<String, f64>,
    /// Number of CAS total.
    pub cas_total_steps: u64,
    /// Cas average prediction error for this value.
    pub cas_avg_prediction_error: f64,
    /// Cas adaptation score for this value.
    pub cas_adaptation_score: f64,
    /// Cognitive effect for this value.
    pub cognitive_effect: RuleEffect,
    /// Collection of cases.
    pub cases: Vec<Case>,
    /// Case capacity for this value.
    pub case_capacity: usize,
    /// Mapping of strategies.
    pub strategies: BTreeMap<String, Strategy>,
    /// Number of active cognitive modules.
    pub active_modules: BTreeMap<String, String>,
    /// Collection of patch history.
    pub patch_history: Vec<(CognitivePatch, String)>,
    #[serde(default = "default_l2_enabled")]
    /// Whether the L2 meta-controller is enabled.
    pub l2_enabled: bool,
    #[serde(default)]
    /// Whether L2 in fixed point is enabled or active.
    pub l2_in_fixed_point: bool,
    #[serde(default)]
    /// Number of L2 dwell.
    pub l2_dwell_steps: u64,
    #[serde(default)]
    /// L2 last alignment score for this value.
    pub l2_last_alignment_score: f64,
    #[serde(default = "default_l2_commit_threshold")]
    /// L2 commit threshold for this value.
    pub l2_commit_threshold: f64,
    #[serde(default = "default_l2_commit_cooldown")]
    /// Number of L2 commit cooldown.
    pub l2_commit_cooldown_steps: u64,
    #[serde(default)]
    /// L2 commit cooldown remaining for this value.
    pub l2_commit_cooldown_remaining: u64,
    #[serde(default)]
    /// L2 last consequence score for this value.
    pub l2_last_consequence_score: f64,
    #[serde(default)]
    /// Whether L2 is operating in defensive mode.
    pub l2_defensive_mode: bool,
    #[serde(default)]
    /// Number of consecutive negative consequences observed by L2.
    pub l2_negative_consequence_streak: u32,
    #[serde(default)]
    /// Number of L2 stable consequence.
    pub l2_stable_consequence_steps: u32,
    #[serde(default)]
    /// L2 reward change score for this value.
    pub l2_reward_change_score: f64,
    #[serde(default)]
    /// L2 error change score for this value.
    pub l2_error_change_score: f64,
    #[serde(default)]
    /// Whether L2 awaiting consequence is enabled or active.
    pub l2_awaiting_consequence: bool,
    #[serde(default)]
    /// L2 negative reward streak for this value.
    pub l2_negative_reward_streak: u32,
    #[serde(default = "default_l2_negative_reward_required")]
    /// L2 negative reward required for this value.
    pub l2_negative_reward_required: u32,
    #[serde(default)]
    /// Collection of L2 detector history.
    pub l2_detector_history: Vec<MetaMetrics>,
    #[serde(default = "default_l2_detector_window")]
    /// L2 detector window for this value.
    pub l2_detector_window: usize,
    #[serde(default = "default_l2_detector_pred_threshold")]
    /// L2 detector pred threshold for this value.
    pub l2_detector_pred_threshold: f64,
    #[serde(default = "default_l2_detector_self_ref_threshold")]
    /// L2 detector self ref threshold for this value.
    pub l2_detector_self_ref_threshold: f64,
    #[serde(default = "default_l2_detector_cooldown")]
    /// Number of L2 detector cooldown.
    pub l2_detector_cooldown_steps: usize,
    #[serde(default)]
    /// L2 detector cooldown remaining for this value.
    pub l2_detector_cooldown_remaining: usize,
    /// L1 self-modify master switch (v2+). Restored so that enabling L1 then
    /// restarting does not silently fall back to the safe default-off.
    #[serde(default = "default_self_modify_enabled")]
    pub self_modify_enabled: bool,
    /// L1 patch cooldown counter (v2+). Restored so a restart cannot reset the
    /// min-steps-between-patches cooldown.
    #[serde(default = "default_steps_since_last_patch")]
    pub steps_since_last_patch: u64,
    /// L2 rollback policy snapshot (v2+). Restored so that after an L2 commit a
    /// restart retains the pre-commit policy needed for negative-feedback rollback.
    #[serde(default)]
    pub l2_rollback_effect: Option<RuleEffect>,
    /// Last UCB-backed L2 decision, available to status and trajectory replay.
    #[serde(default)]
    pub last_l2_decision: Option<crate::types::L2DecisionRecord>,
    /// Complete local bandit state when the kernel uses BanditUcbDecisionMaker.
    #[serde(default)]
    pub bandit_ucb: Option<crate::l0::bandit_decision::BanditUcbSnapshot>,
    #[serde(default)]
    /// Bandit config for this value.
    pub bandit_config: crate::types::BanditConfig,
    #[serde(default)]
    /// Optional L1 previous effect.
    pub l1_previous_effect: Option<RuleEffect>,
    #[serde(default)]
    /// Whether L1 pending rollback is enabled or active.
    pub l1_pending_rollback: bool,
    /// Resident L2 controller and one-step pending policy (v4+). Missing legacy
    /// state is dormant with zero trust, so migration cannot inject a bias.
    #[serde(default)]
    pub l2_controller: crate::l2::control::ResidentController,
    #[serde(default)]
    /// L2 policy proposed but not yet applied.
    pub l2_pending_policy: crate::types::L2Policy,
    #[serde(default)]
    /// L2 policy currently applied at the control boundary.
    pub l2_applied_policy: crate::types::L2Policy,
    #[serde(default)]
    /// Whether L2 pending L1 rollback is enabled or active.
    pub l2_pending_l1_rollback: bool,
    #[serde(default)]
    /// L2 last reward for this value.
    pub l2_last_reward: f64,
    /// Per-instance prioritized-replay cursor (v6+), independent of other kernels.
    #[serde(default)]
    pub case_sample_counter: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Optional external loop.
    pub external_loop: Option<ExternalLoopState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Optional Adaptive Kernel Protocol v1 durable state (introduced in schema v7).
    pub adaptive_state: Option<crate::adaptive::AdaptivePersistedState>,
}

impl Default for KernelSnapshot {
    fn default() -> Self {
        Self {
            version: CURRENT_SCHEMA_VERSION,
            total_steps: 0,
            biases: BTreeMap::new(),
            constraints: BTreeMap::new(),
            cas_total_steps: 0,
            cas_avg_prediction_error: 0.0,
            cas_adaptation_score: 0.0,
            cognitive_effect: RuleEffect::default(),
            cases: Vec::new(),
            case_capacity: 256,
            strategies: BTreeMap::new(),
            active_modules: BTreeMap::new(),
            patch_history: Vec::new(),
            l2_enabled: true,
            l2_in_fixed_point: false,
            l2_dwell_steps: 0,
            l2_last_alignment_score: 0.0,
            l2_commit_threshold: default_l2_commit_threshold(),
            l2_commit_cooldown_steps: default_l2_commit_cooldown(),
            l2_commit_cooldown_remaining: 0,
            l2_last_consequence_score: 0.0,
            l2_defensive_mode: false,
            l2_negative_consequence_streak: 0,
            l2_stable_consequence_steps: 0,
            l2_reward_change_score: 0.0,
            l2_error_change_score: 0.0,
            l2_awaiting_consequence: false,
            l2_negative_reward_streak: 0,
            l2_negative_reward_required: default_l2_negative_reward_required(),
            l2_detector_history: Vec::new(),
            l2_detector_window: 4,
            l2_detector_pred_threshold: 0.58,
            l2_detector_self_ref_threshold: 0.50,
            l2_detector_cooldown_steps: 5,
            l2_detector_cooldown_remaining: 0,
            self_modify_enabled: false,
            steps_since_last_patch: default_steps_since_last_patch(),
            l2_rollback_effect: None,
            last_l2_decision: None,
            bandit_ucb: None,
            bandit_config: crate::types::BanditConfig::default(),
            l1_previous_effect: None,
            l1_pending_rollback: false,
            l2_controller: crate::l2::control::ResidentController::default(),
            l2_pending_policy: crate::types::L2Policy::default(),
            l2_applied_policy: crate::types::L2Policy::default(),
            l2_pending_l1_rollback: false,
            l2_last_reward: 0.5,
            case_sample_counter: 0,
            external_loop: None,
            adaptive_state: None,
        }
    }
}

impl KernelSnapshot {
    /// Migrate older snapshots into `CURRENT_SCHEMA_VERSION`.
    pub fn migrate(mut self) -> Result<Self> {
        if self.version > CURRENT_SCHEMA_VERSION {
            return Err(OmegaError::Persist(format!(
                "state schema version {} is newer than supported {}",
                self.version, CURRENT_SCHEMA_VERSION
            )));
        }
        if self.version < 1 {
            // v0 → v1: case.priority backfill happens in CaseMemory::restore;
            // ensure capacity is sane and stamp version.
            if self.case_capacity == 0 {
                self.case_capacity = 256;
            }
            self.version = 1;
        }
        if self.version < 2 {
            // v1 → v2: the new safety fields (`self_modify_enabled`,
            // `steps_since_last_patch`, `l2_rollback_effect`) are absent from v1
            // snapshots and therefore already carry their serde defaults. The
            // defaults are intentionally the *safe* pre-v2 behavior: L1 disabled
            // and a warm cooldown. Nothing to backfill beyond stamping the version.
            self.version = 2;
        }
        if self.version < 3 {
            // v3 adds optional UCB statistics and decision explanations. Their
            // defaults preserve the old policy and never enable self-modification.
            self.version = 3;
        }
        if self.version < 4 {
            // v4 adds the resident controller, bounded meta-cache and pending
            // policy. Serde defaults fail closed to DORMANT and KEEP_L0.
            self.l2_pending_policy = crate::types::L2Policy::default();
            self.l2_applied_policy = crate::types::L2Policy::default();
            self.version = 4;
        }
        if self.version < 5 {
            // v5 makes the online Dayan state, duplicate-feedback guard and
            // normalized propensity snapshots explicit. Missing v4 fields are
            // safe serde defaults; permission remains opt-in, never inferred
            // from the presence of a resident controller or a cache entry.
            self.l2_pending_policy = self.l2_pending_policy.effective();
            self.l2_applied_policy = self.l2_applied_policy.effective();
            if !self.l2_enabled {
                self.l2_pending_policy = crate::types::L2Policy::default();
                self.l2_applied_policy = crate::types::L2Policy::default();
                self.l2_controller.gate_state = crate::l2::control::L2GateState::Dormant;
                self.l2_controller.trust.alpha = 0.0;
            }
            self.version = 5;
        }
        if self.version < 6 {
            // v6 makes replay sampling local to the case-memory instance. Legacy
            // snapshots have no meaningful global cursor, so start at zero.
            self.case_sample_counter = 0;
            self.version = 6;
        }
        if self.version < 7 {
            // v7 introduces optional durable Adaptive Kernel Protocol v1 state.
            // Legacy v6 snapshots never grant active adaptation permission.
            if let Some(adaptive) = self.adaptive_state.as_mut() {
                adaptive.active_permission_granted = false;
                adaptive.mode = crate::adaptive::AdaptiveMode::Keep;
            }
            self.version = 7;
        }
        Ok(self)
    }

    /// Redact known user-provided goal text before writing a snapshot.
    /// Numeric learning state and schema remain unchanged.
    pub fn redact_user_content(&mut self) {
        for case in &mut self.cases {
            case.goal = "[REDACTED]".into();
        }
    }

    /// Saves to.
    pub fn save_to(&self, path: &Path) -> Result<()> {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        crate::private_fs::create_dir_all(parent)
            .map_err(|e| OmegaError::Persist(e.to_string()))?;
        let mut snap = self.clone();
        snap.version = CURRENT_SCHEMA_VERSION;
        let json =
            serde_json::to_string_pretty(&snap).map_err(|e| OmegaError::Persist(e.to_string()))?;
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                OmegaError::Persist(format!("invalid state path: {}", path.display()))
            })?;
        let temp_path = parent.join(format!(".{file_name}.{}.tmp", crate::new_uuid()));
        let result = (|| -> Result<()> {
            use std::io::Write;
            let mut file = crate::private_fs::open_options()
                .write(true)
                .create_new(true)
                .open(&temp_path)
                .map_err(|e| OmegaError::Persist(format!("state temp create: {e}")))?;
            file.write_all(json.as_bytes())
                .and_then(|()| file.sync_all())
                .map_err(|e| OmegaError::Persist(format!("state temp write: {e}")))?;
            fs::rename(&temp_path, path)
                .map_err(|e| OmegaError::Persist(format!("state atomic replace: {e}")))?;
            #[cfg(unix)]
            {
                let dir = fs::File::open(parent)
                    .map_err(|e| OmegaError::Persist(format!("state directory open: {e}")))?;
                dir.sync_all()
                    .map_err(|e| OmegaError::Persist(format!("state directory sync: {e}")))?;
            }
            Ok(())
        })();
        Self::finish_temp_write(result, &temp_path, |path| fs::remove_file(path))
    }

    fn finish_temp_write(
        result: Result<()>,
        temp_path: &Path,
        remove_file: impl FnOnce(&Path) -> std::io::Result<()>,
    ) -> Result<()> {
        match result {
            Ok(()) => Ok(()),
            Err(write_error) => match remove_file(temp_path) {
                Ok(()) => Err(write_error),
                Err(cleanup_error) if cleanup_error.kind() == std::io::ErrorKind::NotFound => {
                    Err(write_error)
                }
                Err(cleanup_error) => Err(OmegaError::Persist(format!(
                    "{write_error}; temporary state cleanup failed for {}: {cleanup_error}",
                    temp_path.display()
                ))),
            },
        }
    }

    /// Loads from.
    pub fn load_from(path: &Path) -> Result<Self> {
        let mut file = fs::File::open(path).map_err(|e| OmegaError::Persist(e.to_string()))?;
        let mut data = String::new();
        file.by_ref()
            .take(MAX_SNAPSHOT_BYTES + 1)
            .read_to_string(&mut data)
            .map_err(|e| OmegaError::Persist(e.to_string()))?;
        if data.len() as u64 > MAX_SNAPSHOT_BYTES {
            return Err(OmegaError::Persist(format!(
                "snapshot byte limit exceeded: maximum {MAX_SNAPSHOT_BYTES} bytes"
            )));
        }
        Self::from_json(&data)
    }

    /// Converts this value to JSON.
    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string(self).map_err(|e| OmegaError::Persist(e.to_string()))
    }

    /// Creates a value from JSON.
    pub fn from_json(json: &str) -> Result<Self> {
        if json.len() as u64 > MAX_SNAPSHOT_BYTES {
            return Err(OmegaError::Persist(format!(
                "snapshot byte limit exceeded: maximum {MAX_SNAPSHOT_BYTES} bytes"
            )));
        }
        let snap: Self =
            serde_json::from_str(json).map_err(|e| OmegaError::Persist(e.to_string()))?;
        let collection_sizes = [
            snap.cases.len(),
            snap.strategies.len(),
            snap.biases.len(),
            snap.constraints.len(),
            snap.active_modules.len(),
            snap.patch_history.len(),
            snap.l2_detector_history.len(),
        ];
        if collection_sizes
            .into_iter()
            .any(|size| size > MAX_SNAPSHOT_COLLECTION_ITEMS)
        {
            return Err(OmegaError::Persist(format!(
                "snapshot collection item limit exceeded: maximum {MAX_SNAPSHOT_COLLECTION_ITEMS}"
            )));
        }
        snap.migrate()
    }
}

/// Resolves the effective value from the supplied inputs.
pub fn resolve_state_path(explicit: Option<&str>) -> PathBuf {
    explicit
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_STATE_PATH))
}
/// Pluggable persistence backend for [`KernelSnapshot`].
///
/// Default local file persistence is provided by [`FileStateStore`], and an
/// in-memory backend for tests or ephemeral runtimes is provided by
/// [`MemoryStateStore`]. Future server backends (SQLite, Redis, Postgres)
/// can implement this trait without altering core orchestration.
pub trait StateStore: Send + Sync {
    /// Load the latest persisted snapshot, or `Ok(None)` if no state exists yet.
    fn load_snapshot(&self) -> Result<Option<KernelSnapshot>>;

    /// Persist a snapshot atomically to the backing store.
    fn save_snapshot(&self, snapshot: &KernelSnapshot) -> Result<()>;

    /// Returns whether this store implements HA-safe fenced persistence.
    ///
    /// Custom stores must opt in only when [`Self::save_snapshot_fenced`]
    /// enforces both the expected revision and fencing epoch. The default is
    /// `false`, so ordinary snapshot stores cannot be attached to HA sessions.
    fn supports_fenced_persistence(&self) -> bool {
        false
    }

    /// Persist a snapshot only if the previously observed revision and fencing
    /// epoch are still valid. Backends must override this method to opt into
    /// HA-protected writes; the default fails closed rather than silently
    /// bypassing fencing.
    fn save_snapshot_fenced(
        &self,
        snapshot: &KernelSnapshot,
        expected_revision: u64,
        fencing_epoch: u64,
    ) -> Result<()> {
        let _ = (snapshot, expected_revision, fencing_epoch);
        Err(OmegaError::Persist(
            "state store does not support fenced persistence".to_string(),
        ))
    }
}

impl<T: StateStore + ?Sized> StateStore for std::sync::Arc<T> {
    fn load_snapshot(&self) -> Result<Option<KernelSnapshot>> {
        (**self).load_snapshot()
    }

    fn save_snapshot(&self, snapshot: &KernelSnapshot) -> Result<()> {
        (**self).save_snapshot(snapshot)
    }

    fn supports_fenced_persistence(&self) -> bool {
        (**self).supports_fenced_persistence()
    }

    fn save_snapshot_fenced(
        &self,
        snapshot: &KernelSnapshot,
        expected_revision: u64,
        fencing_epoch: u64,
    ) -> Result<()> {
        (**self).save_snapshot_fenced(snapshot, expected_revision, fencing_epoch)
    }
}

/// Boxed future returned by [`AsyncStateStore`] operations.
#[cfg(feature = "async")]
pub type AsyncStateStoreFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

/// Asynchronous access to persisted kernel snapshots.
///
/// The boxed-future contract remains compatible with the Rust 1.89 MSRV proposed for the next release.
/// Implementations should replace a snapshot atomically and return an error
/// when a snapshot cannot be loaded or durably stored.
#[cfg(feature = "async")]
pub trait AsyncStateStore: Send + Sync {
    /// Load the latest persisted snapshot, or `Ok(None)` when no state exists.
    fn load_snapshot(&self) -> AsyncStateStoreFuture<'_, Option<KernelSnapshot>>;

    /// Persist a snapshot atomically to the backing store.
    fn save_snapshot<'a>(&'a self, snapshot: &'a KernelSnapshot) -> AsyncStateStoreFuture<'a, ()>;

    /// Returns whether this store implements HA-safe fenced persistence.
    ///
    /// The default is `false`. Implementations may opt in only when
    /// [`Self::save_snapshot_fenced`] enforces the expected revision and epoch.
    fn supports_fenced_persistence(&self) -> bool {
        false
    }

    /// Persist a snapshot with revision and fencing-epoch compare-and-swap.
    fn save_snapshot_fenced<'a>(
        &'a self,
        snapshot: &'a KernelSnapshot,
        expected_revision: u64,
        fencing_epoch: u64,
    ) -> AsyncStateStoreFuture<'a, ()> {
        let _ = (snapshot, expected_revision, fencing_epoch);
        Box::pin(async {
            Err(OmegaError::Persist(
                "state store does not support fenced persistence".to_string(),
            ))
        })
    }
}

/// Runs a synchronous [`StateStore`] on Tokio's blocking thread pool.
///
/// This adapter is useful for existing file and SQLite stores when called from
/// an async application. Cancelling the returned future does not cancel a
/// blocking operation that has already started; snapshot writes remain atomic
/// and may complete after the caller stops awaiting them.
#[cfg(feature = "async")]
#[derive(Clone)]
pub struct AsyncStateStoreAdapter {
    store: std::sync::Arc<dyn StateStore>,
}

#[cfg(feature = "async")]
impl AsyncStateStoreAdapter {
    /// Wrap a synchronous store for asynchronous use.
    pub fn new(store: impl StateStore + 'static) -> Self {
        Self {
            store: std::sync::Arc::new(store),
        }
    }

    /// Wrap a shared synchronous store without allocating another store value.
    pub fn from_shared(store: std::sync::Arc<dyn StateStore>) -> Self {
        Self { store }
    }
}

#[cfg(feature = "async")]
impl core::fmt::Debug for AsyncStateStoreAdapter {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("AsyncStateStoreAdapter")
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "async")]
impl AsyncStateStore for AsyncStateStoreAdapter {
    fn load_snapshot(&self) -> AsyncStateStoreFuture<'_, Option<KernelSnapshot>> {
        let store = std::sync::Arc::clone(&self.store);
        Box::pin(async move {
            let runtime = tokio::runtime::Handle::try_current().map_err(|error| {
                OmegaError::Persist(format!(
                    "async state-store operation requires an active Tokio runtime: {error}"
                ))
            })?;
            runtime
                .spawn_blocking(move || store.load_snapshot())
                .await
                .map_err(|error| {
                    OmegaError::Persist(format!("async state-store worker failed: {error}"))
                })?
        })
    }

    fn save_snapshot<'a>(&'a self, snapshot: &'a KernelSnapshot) -> AsyncStateStoreFuture<'a, ()> {
        let store = std::sync::Arc::clone(&self.store);
        Box::pin(async move {
            let runtime = tokio::runtime::Handle::try_current().map_err(|error| {
                OmegaError::Persist(format!(
                    "async state-store operation requires an active Tokio runtime: {error}"
                ))
            })?;
            let snapshot = snapshot.clone();
            runtime
                .spawn_blocking(move || store.save_snapshot(&snapshot))
                .await
                .map_err(|error| {
                    OmegaError::Persist(format!("async state-store worker failed: {error}"))
                })?
        })
    }

    fn supports_fenced_persistence(&self) -> bool {
        self.store.supports_fenced_persistence()
    }

    fn save_snapshot_fenced<'a>(
        &'a self,
        snapshot: &'a KernelSnapshot,
        expected_revision: u64,
        fencing_epoch: u64,
    ) -> AsyncStateStoreFuture<'a, ()> {
        let store = std::sync::Arc::clone(&self.store);
        let snapshot = snapshot.clone();
        Box::pin(async move {
            let runtime = tokio::runtime::Handle::try_current().map_err(|error| {
                OmegaError::Persist(format!(
                    "async state-store operation requires an active Tokio runtime: {error}"
                ))
            })?;
            runtime
                .spawn_blocking(move || {
                    store.save_snapshot_fenced(&snapshot, expected_revision, fencing_epoch)
                })
                .await
                .map_err(|error| {
                    OmegaError::Persist(format!("async state-store worker failed: {error}"))
                })?
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct FencedFileSnapshot {
    fencing_epoch: u64,
    snapshot: KernelSnapshot,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FencedSaveFailpoint {
    PartialWrite,
    StorageFull,
    Flush,
    Sync,
    Rename,
    ParentSync,
    KillAfterPartialWrite,
}

#[cfg(test)]
#[derive(Debug, Clone)]
struct FencedSaveTestControl {
    failpoint: FencedSaveFailpoint,
    ready_marker: Option<PathBuf>,
}

/// Local filesystem implementation of [`StateStore`] backed by [`KernelSnapshot::save_to`].
#[derive(Debug, Clone)]
pub struct FileStateStore {
    path: PathBuf,
    #[cfg(test)]
    test_control: Option<FencedSaveTestControl>,
}

impl FileStateStore {
    /// Creates a file-backed store that reads and writes snapshots at `path`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            #[cfg(test)]
            test_control: None,
        }
    }

    /// Returns the path used for the persisted snapshot.
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(test)]
    fn with_test_failure(
        path: impl Into<PathBuf>,
        failpoint: FencedSaveFailpoint,
        ready_marker: Option<PathBuf>,
    ) -> Self {
        Self {
            path: path.into(),
            test_control: Some(FencedSaveTestControl {
                failpoint,
                ready_marker,
            }),
        }
    }

    #[cfg(test)]
    fn test_failure_is(&self, failpoint: FencedSaveFailpoint) -> bool {
        self.test_control.as_ref().map(|control| control.failpoint) == Some(failpoint)
    }
}

impl StateStore for FileStateStore {
    fn load_snapshot(&self) -> Result<Option<KernelSnapshot>> {
        let fenced_path = PathBuf::from(format!("{}.fenced", self.path.display()));
        if fenced_path.exists() {
            let bytes =
                fs::read(&fenced_path).map_err(|error| OmegaError::Persist(error.to_string()))?;
            let envelope: FencedFileSnapshot = serde_json::from_slice(&bytes)
                .map_err(|error| OmegaError::Persist(format!("invalid fenced state: {error}")))?;
            return Ok(Some(envelope.snapshot));
        }
        if !self.path.exists() {
            return Ok(None);
        }
        KernelSnapshot::load_from(&self.path).map(Some)
    }

    fn save_snapshot(&self, snapshot: &KernelSnapshot) -> Result<()> {
        let fenced_path = PathBuf::from(format!("{}.fenced", self.path.display()));
        if fenced_path.exists() {
            return Err(OmegaError::Persist(
                "unconditional save is disabled for a fenced file store".to_string(),
            ));
        }
        snapshot.save_to(&self.path)
    }

    fn supports_fenced_persistence(&self) -> bool {
        true
    }

    fn save_snapshot_fenced(
        &self,
        snapshot: &KernelSnapshot,
        expected_revision: u64,
        fencing_epoch: u64,
    ) -> Result<()> {
        let lock_path = PathBuf::from(format!("{}.lock", self.path.display()));
        let _lock = StorageLock::acquire(lock_path)?;
        let current = self.load_snapshot()?;
        let current_revision = current
            .as_ref()
            .and_then(|snap| snap.adaptive_state.as_ref())
            .map(|state| state.revision)
            .unwrap_or(0);
        if current_revision != expected_revision {
            return Err(OmegaError::Persist(format!(
                "state revision conflict: expected {expected_revision}, found {current_revision}"
            )));
        }
        let fenced_path = PathBuf::from(format!("{}.fenced", self.path.display()));
        let current_epoch = if fenced_path.exists() {
            let bytes =
                fs::read(&fenced_path).map_err(|error| OmegaError::Persist(error.to_string()))?;
            let envelope: FencedFileSnapshot = serde_json::from_slice(&bytes)
                .map_err(|error| OmegaError::Persist(format!("invalid fenced state: {error}")))?;
            envelope.fencing_epoch
        } else {
            0
        };
        if current_epoch > fencing_epoch {
            return Err(OmegaError::Persist(format!(
                "state fencing conflict: requested epoch {fencing_epoch}, current epoch {current_epoch}"
            )));
        }
        let envelope = FencedFileSnapshot {
            fencing_epoch,
            snapshot: snapshot.clone(),
        };
        let temp = PathBuf::from(format!(
            "{}.{}.tmp",
            fenced_path.display(),
            crate::new_uuid()
        ));
        let result = (|| -> Result<()> {
            let mut file = crate::private_fs::open_options()
                .write(true)
                .create_new(true)
                .open(&temp)
                .map_err(|error| {
                    OmegaError::Persist(format!("fenced state temp create: {error}"))
                })?;
            use std::io::Write;
            #[cfg(test)]
            match self.test_control.as_ref().map(|control| control.failpoint) {
                Some(FencedSaveFailpoint::PartialWrite) => {
                    file.write_all(b"{").map_err(|error| {
                        OmegaError::Persist(format!("injected partial write setup: {error}"))
                    })?;
                    return Err(OmegaError::Persist(String::from(
                        "injected fenced state partial write failure",
                    )));
                }
                Some(FencedSaveFailpoint::StorageFull) => {
                    file.write_all(b"{").map_err(|error| {
                        OmegaError::Persist(format!("injected disk-full setup: {error}"))
                    })?;
                    let error =
                        std::io::Error::new(std::io::ErrorKind::StorageFull, "injected ENOSPC");
                    return Err(OmegaError::Persist(format!("fenced state write: {error}")));
                }
                Some(FencedSaveFailpoint::KillAfterPartialWrite) => {
                    file.write_all(b"{").map_err(|error| {
                        OmegaError::Persist(format!("injected kill setup write: {error}"))
                    })?;
                    file.flush().map_err(|error| {
                        OmegaError::Persist(format!("injected kill setup flush: {error}"))
                    })?;
                    let marker = self
                        .test_control
                        .as_ref()
                        .and_then(|control| control.ready_marker.as_ref())
                        .ok_or_else(|| {
                            OmegaError::Persist(String::from(
                                "kill failpoint requires a child-ready marker",
                            ))
                        })?;
                    fs::write(marker, b"ready").map_err(|error| {
                        OmegaError::Persist(format!("write kill-ready marker: {error}"))
                    })?;
                    loop {
                        std::thread::sleep(std::time::Duration::from_secs(1));
                    }
                }
                _ => {}
            }
            serde_json::to_writer(&mut file, &envelope)
                .map_err(|error| OmegaError::Persist(format!("fenced state serialize: {error}")))?;
            #[cfg(test)]
            if self.test_failure_is(FencedSaveFailpoint::Flush) {
                return Err(OmegaError::Persist(String::from(
                    "injected fenced state flush failure",
                )));
            }
            file.flush()
                .map_err(|error| OmegaError::Persist(format!("fenced state flush: {error}")))?;
            #[cfg(test)]
            if self.test_failure_is(FencedSaveFailpoint::Sync) {
                return Err(OmegaError::Persist(String::from(
                    "injected fenced state file sync failure",
                )));
            }
            file.sync_all()
                .map_err(|error| OmegaError::Persist(format!("fenced state sync: {error}")))?;
            #[cfg(test)]
            if self.test_failure_is(FencedSaveFailpoint::Rename) {
                return Err(OmegaError::Persist(String::from(
                    "injected fenced state rename failure",
                )));
            }
            fs::rename(&temp, &fenced_path).map_err(|error| {
                OmegaError::Persist(format!("fenced state atomic replace: {error}"))
            })?;
            if let Some(parent) = fenced_path.parent() {
                let dir = fs::File::open(parent).map_err(|error| {
                    OmegaError::Persist(format!("fenced state directory open: {error}"))
                })?;
                #[cfg(test)]
                if self.test_failure_is(FencedSaveFailpoint::ParentSync) {
                    return Err(OmegaError::Persist(String::from(
                        "injected fenced state parent-sync failure",
                    )));
                }
                dir.sync_all().map_err(|error| {
                    OmegaError::Persist(format!("fenced state directory sync: {error}"))
                })?;
            }
            Ok(())
        })();
        KernelSnapshot::finish_temp_write(result, &temp, |path| fs::remove_file(path))
    }
}

/// Thread-safe in-memory [`StateStore`] for tests and ephemeral runtimes.
#[derive(Debug, Default)]
pub struct MemoryStateStore {
    slot: std::sync::RwLock<Option<(KernelSnapshot, Option<u64>)>>,
}

impl MemoryStateStore {
    /// Creates an empty in-memory snapshot store.
    pub fn new() -> Self {
        Self::default()
    }
}

impl StateStore for MemoryStateStore {
    fn load_snapshot(&self) -> Result<Option<KernelSnapshot>> {
        let guard = self
            .slot
            .read()
            .map_err(|_| OmegaError::Persist(String::from("memory state store lock poisoned")))?;
        Ok(guard.as_ref().map(|(snapshot, _)| snapshot.clone()))
    }

    fn save_snapshot(&self, snapshot: &KernelSnapshot) -> Result<()> {
        let mut guard = self
            .slot
            .write()
            .map_err(|_| OmegaError::Persist(String::from("memory state store lock poisoned")))?;
        if guard.as_ref().is_some_and(|(_, epoch)| epoch.is_some()) {
            return Err(OmegaError::Persist(
                "unconditional save is disabled for a fenced memory store".to_string(),
            ));
        }
        *guard = Some((snapshot.clone(), None));
        Ok(())
    }

    fn supports_fenced_persistence(&self) -> bool {
        true
    }

    fn save_snapshot_fenced(
        &self,
        snapshot: &KernelSnapshot,
        expected_revision: u64,
        fencing_epoch: u64,
    ) -> Result<()> {
        let mut guard = self
            .slot
            .write()
            .map_err(|_| OmegaError::Persist(String::from("memory state store lock poisoned")))?;
        let current_revision = guard
            .as_ref()
            .and_then(|(snapshot, _)| snapshot.adaptive_state.as_ref())
            .map(|state| state.revision)
            .unwrap_or(0);
        if current_revision != expected_revision {
            return Err(OmegaError::Persist(format!(
                "state revision conflict: expected {expected_revision}, found {current_revision}"
            )));
        }
        if let Some((_, Some(current_epoch))) = guard.as_ref() {
            if *current_epoch > fencing_epoch {
                return Err(OmegaError::Persist(format!(
                    "state fencing conflict: requested epoch {fencing_epoch}, current epoch {current_epoch}"
                )));
            }
        }
        *guard = Some((snapshot.clone(), Some(fencing_epoch)));
        Ok(())
    }
}

/// SQLite-backed [`StateStore`] for applications that enable the `sqlite` feature.
///
/// The feature links to system SQLite (not a bundled copy) and requires SQLite
/// 3.54.0 or newer. Both constructors reject older linked versions before opening
/// or creating a database. File-backed stores use WAL mode, a configurable busy
/// timeout (five seconds by default), and transactional snapshot replacement.
#[cfg(feature = "sqlite")]
#[derive(Debug)]
pub struct SqliteStateStore {
    connection: std::sync::Mutex<rusqlite::Connection>,
}

#[cfg(feature = "sqlite")]
const MIN_SQLITE_VERSION_NUMBER: i32 = 3_054_000;

/// Default SQLite lock wait before a busy operation returns an error.
#[cfg(feature = "sqlite")]
pub const DEFAULT_SQLITE_BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

#[cfg(feature = "sqlite")]
fn validate_sqlite_version_number(version_number: i32, version: &str) -> Result<()> {
    if version_number < MIN_SQLITE_VERSION_NUMBER {
        return Err(OmegaError::Persist(format!(
            "SqliteStateStore requires system SQLite 3.54.0 or newer; linked SQLite is {version} ({version_number})"
        )));
    }
    Ok(())
}

#[cfg(feature = "sqlite")]
fn ensure_supported_sqlite_version() -> Result<()> {
    validate_sqlite_version_number(rusqlite::version_number(), rusqlite::version())
}

#[cfg(all(test, feature = "sqlite"))]
mod sqlite_version_tests {
    use super::validate_sqlite_version_number;

    #[test]
    fn rejects_vulnerable_sqlite_versions() {
        let error = validate_sqlite_version_number(3_053_999, "3.53.999")
            .expect_err("SQLite before 3.54.0 must be rejected");
        assert!(error.to_string().contains("SQLite 3.54.0 or newer"));
        assert!(error.to_string().contains("3.53.999"));
    }

    #[test]
    fn accepts_the_minimum_patched_sqlite_version() {
        validate_sqlite_version_number(3_054_000, "3.54.0")
            .expect("SQLite 3.54.0 is the minimum supported version");
    }
}

#[cfg(feature = "sqlite")]
impl SqliteStateStore {
    /// Open or create a file-backed SQLite state database.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_busy_timeout(path, DEFAULT_SQLITE_BUSY_TIMEOUT)
    }

    /// Open a file-backed database with an explicit SQLite lock wait duration.
    ///
    /// Pass [`std::time::Duration::ZERO`] to fail immediately on lock
    /// contention. WAL mode remains enabled for file-backed databases.
    pub fn open_with_busy_timeout(
        path: impl AsRef<Path>,
        busy_timeout: std::time::Duration,
    ) -> Result<Self> {
        ensure_supported_sqlite_version()?;
        let path = path.as_ref();
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            crate::private_fs::create_dir_all(parent)
                .map_err(|error| sqlite_persist_error("create SQLite state directory", error))?;
        }
        if !path.exists() {
            match crate::private_fs::open_options()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(file) => drop(file),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => {
                    return Err(sqlite_persist_error("create SQLite state database", error));
                }
            }
        }
        let connection = rusqlite::Connection::open(path)
            .map_err(|error| sqlite_persist_error("open SQLite state database", error))?;
        Self::from_connection(connection, true, busy_timeout)
    }

    /// Create an ephemeral, in-memory SQLite state database.
    pub fn open_in_memory() -> Result<Self> {
        Self::open_in_memory_with_busy_timeout(DEFAULT_SQLITE_BUSY_TIMEOUT)
    }

    /// Create an in-memory database with an explicit SQLite lock wait duration.
    pub fn open_in_memory_with_busy_timeout(busy_timeout: std::time::Duration) -> Result<Self> {
        ensure_supported_sqlite_version()?;
        let connection = rusqlite::Connection::open_in_memory()
            .map_err(|error| sqlite_persist_error("open in-memory SQLite state database", error))?;
        Self::from_connection(connection, false, busy_timeout)
    }

    fn from_connection(
        connection: rusqlite::Connection,
        use_wal: bool,
        busy_timeout: std::time::Duration,
    ) -> Result<Self> {
        connection
            .busy_timeout(busy_timeout)
            .map_err(|error| sqlite_persist_error("configure SQLite busy timeout", error))?;

        if use_wal {
            let journal_mode: String = connection
                .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
                .map_err(|error| sqlite_persist_error("enable SQLite WAL mode", error))?;
            if !journal_mode.eq_ignore_ascii_case("wal") {
                return Err(OmegaError::Persist(format!(
                    "SQLite refused WAL mode (reported {journal_mode})"
                )));
            }
        }

        connection
            .execute_batch(
                "PRAGMA synchronous = FULL;
                 CREATE TABLE IF NOT EXISTS omega_state (
                     singleton_id INTEGER PRIMARY KEY CHECK (singleton_id = 1),
                     schema_version INTEGER NOT NULL,
                     updated_at TEXT NOT NULL,
                     payload TEXT NOT NULL,
                     fencing_epoch INTEGER NOT NULL DEFAULT 0,
                     fenced INTEGER NOT NULL DEFAULT 0
                 );",
            )
            .map_err(|error| sqlite_persist_error("initialize SQLite state schema", error))?;
        let has_fencing_epoch: bool = connection
            .prepare("PRAGMA table_info(omega_state)")
            .and_then(|mut statement| {
                let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
                Ok(rows.flatten().any(|name| name == "fencing_epoch"))
            })
            .map_err(|error| sqlite_persist_error("inspect SQLite state schema", error))?;
        if !has_fencing_epoch {
            connection
                .execute(
                    "ALTER TABLE omega_state ADD COLUMN fencing_epoch INTEGER NOT NULL DEFAULT 0",
                    [],
                )
                .map_err(|error| sqlite_persist_error("migrate SQLite fencing schema", error))?;
        }
        let has_fenced_marker: bool = connection
            .prepare("PRAGMA table_info(omega_state)")
            .and_then(|mut statement| {
                let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
                Ok(rows.flatten().any(|name| name == "fenced"))
            })
            .map_err(|error| sqlite_persist_error("inspect SQLite fenced-state schema", error))?;
        if !has_fenced_marker {
            connection
                .execute(
                    "ALTER TABLE omega_state ADD COLUMN fenced INTEGER NOT NULL DEFAULT 0",
                    [],
                )
                .map_err(|error| {
                    sqlite_persist_error("migrate SQLite fenced-state schema", error)
                })?;
            connection
                .execute(
                    "UPDATE omega_state SET fenced = 1 WHERE fencing_epoch > 0",
                    [],
                )
                .map_err(|error| {
                    sqlite_persist_error("restore SQLite fenced-state markers", error)
                })?;
        }

        Ok(Self {
            connection: std::sync::Mutex::new(connection),
        })
    }
}

#[cfg(feature = "sqlite")]
impl StateStore for SqliteStateStore {
    fn load_snapshot(&self) -> Result<Option<KernelSnapshot>> {
        use rusqlite::OptionalExtension;

        let connection = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist(String::from("SQLite state store lock poisoned")))?;
        let record = connection
            .query_row(
                "SELECT schema_version, updated_at, payload
                 FROM omega_state WHERE singleton_id = 1",
                [],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(|error| sqlite_persist_error("read SQLite state snapshot", error))?;

        let Some((schema_version, updated_at, payload)) = record else {
            return Ok(None);
        };
        if schema_version < 0 {
            return Err(OmegaError::Persist(format!(
                "invalid negative SQLite state schema version {schema_version}"
            )));
        }
        if schema_version > i64::from(CURRENT_SCHEMA_VERSION) {
            return Err(OmegaError::Persist(format!(
                "SQLite state schema version {schema_version} is newer than supported {CURRENT_SCHEMA_VERSION}"
            )));
        }
        crate::types::UtcTimestamp::from_rfc3339(&updated_at).map_err(|error| {
            OmegaError::Persist(format!(
                "invalid SQLite state updated_at timestamp: {error}"
            ))
        })?;

        if payload.len() as u64 > MAX_SNAPSHOT_BYTES {
            return Err(OmegaError::Persist(format!(
                "SQLite snapshot byte limit exceeded: maximum {MAX_SNAPSHOT_BYTES} bytes"
            )));
        }

        let payload_value: serde_json::Value = serde_json::from_str(&payload)
            .map_err(|error| sqlite_persist_error("decode SQLite snapshot schema", error))?;
        let payload_version = match payload_value.get("version") {
            None => 0,
            Some(version) => {
                let version = version.as_u64().ok_or_else(|| {
                    OmegaError::Persist(String::from(
                        "SQLite snapshot schema version is not a non-negative integer",
                    ))
                })?;
                u32::try_from(version).map_err(|_| {
                    OmegaError::Persist(String::from(
                        "SQLite snapshot schema version exceeds the supported integer range",
                    ))
                })?
            }
        };
        if i64::from(payload_version) != schema_version {
            return Err(OmegaError::Persist(format!(
                "SQLite state schema metadata ({schema_version}) does not match snapshot payload ({payload_version})"
            )));
        }

        KernelSnapshot::from_json(&payload).map(Some)
    }

    fn save_snapshot(&self, snapshot: &KernelSnapshot) -> Result<()> {
        use rusqlite::OptionalExtension;

        let mut persisted_snapshot = snapshot.clone();
        persisted_snapshot.version = CURRENT_SCHEMA_VERSION;
        let payload = serde_json::to_string(&persisted_snapshot)
            .map_err(|error| sqlite_persist_error("serialize SQLite state snapshot", error))?;
        if payload.len() as u64 > MAX_SNAPSHOT_BYTES {
            return Err(OmegaError::Persist(format!(
                "SQLite snapshot byte limit exceeded: maximum {MAX_SNAPSHOT_BYTES} bytes"
            )));
        }
        let updated_at = crate::types::UtcTimestamp::now().to_rfc3339();

        let mut connection = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist(String::from("SQLite state store lock poisoned")))?;
        let transaction = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| sqlite_persist_error("begin SQLite snapshot transaction", error))?;
        let current_fenced: i64 = transaction
            .query_row(
                "SELECT fenced FROM omega_state WHERE singleton_id = 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| sqlite_persist_error("read SQLite fenced-state marker", error))?
            .unwrap_or(0);
        if current_fenced != 0 {
            return Err(OmegaError::Persist(
                "unconditional save is disabled for a fenced SQLite store".to_string(),
            ));
        }
        transaction
            .execute(
                "INSERT INTO omega_state (singleton_id, schema_version, updated_at, payload)
                 VALUES (1, ?1, ?2, ?3)
                 ON CONFLICT(singleton_id) DO UPDATE SET
                     schema_version = excluded.schema_version,
                     updated_at = excluded.updated_at,
                     payload = excluded.payload",
                rusqlite::params![i64::from(CURRENT_SCHEMA_VERSION), updated_at, payload],
            )
            .map_err(|error| sqlite_persist_error("write SQLite state snapshot", error))?;
        transaction
            .commit()
            .map_err(|error| sqlite_persist_error("commit SQLite snapshot transaction", error))
    }

    fn supports_fenced_persistence(&self) -> bool {
        true
    }

    fn save_snapshot_fenced(
        &self,
        snapshot: &KernelSnapshot,
        expected_revision: u64,
        fencing_epoch: u64,
    ) -> Result<()> {
        use rusqlite::OptionalExtension;

        let mut persisted_snapshot = snapshot.clone();
        persisted_snapshot.version = CURRENT_SCHEMA_VERSION;
        let payload = serde_json::to_string(&persisted_snapshot)
            .map_err(|error| sqlite_persist_error("serialize SQLite fenced snapshot", error))?;
        if payload.len() as u64 > MAX_SNAPSHOT_BYTES {
            return Err(OmegaError::Persist(format!(
                "SQLite snapshot byte limit exceeded: maximum {MAX_SNAPSHOT_BYTES} bytes"
            )));
        }
        let updated_at = crate::types::UtcTimestamp::now().to_rfc3339();
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist(String::from("SQLite state store lock poisoned")))?;
        let transaction = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| sqlite_persist_error("begin SQLite fenced transaction", error))?;
        let existing: Option<(String, i64)> = transaction
            .query_row(
                "SELECT payload, fencing_epoch FROM omega_state WHERE singleton_id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|error| sqlite_persist_error("read SQLite fencing state", error))?;
        if let Some((current_payload, current_epoch)) = existing {
            let current = KernelSnapshot::from_json(&current_payload)?;
            let current_revision = current
                .adaptive_state
                .as_ref()
                .map(|state| state.revision)
                .unwrap_or(0);
            if current_revision != expected_revision {
                return Err(OmegaError::Persist(format!(
                    "state revision conflict: expected {expected_revision}, found {current_revision}"
                )));
            }
            if current_epoch < 0 || current_epoch as u64 > fencing_epoch {
                return Err(OmegaError::Persist(format!(
                    "state fencing conflict: requested epoch {fencing_epoch}, current epoch {current_epoch}"
                )));
            }
            transaction
                .execute(
                    "UPDATE omega_state SET schema_version = ?1, updated_at = ?2, payload = ?3, fencing_epoch = ?4, fenced = 1 WHERE singleton_id = 1 AND fencing_epoch <= ?4",
                    rusqlite::params![i64::from(CURRENT_SCHEMA_VERSION), updated_at, payload, fencing_epoch as i64],
                )
                .map_err(|error| sqlite_persist_error("write SQLite fenced snapshot", error))?;
        } else {
            if expected_revision != 0 {
                return Err(OmegaError::Persist(format!(
                    "state revision conflict: expected {expected_revision}, found 0"
                )));
            }
            transaction
                .execute(
                    "INSERT INTO omega_state (singleton_id, schema_version, updated_at, payload, fencing_epoch, fenced) VALUES (1, ?1, ?2, ?3, ?4, 1)",
                    rusqlite::params![i64::from(CURRENT_SCHEMA_VERSION), updated_at, payload, fencing_epoch as i64],
                )
                .map_err(|error| sqlite_persist_error("insert SQLite fenced snapshot", error))?;
        }
        transaction
            .commit()
            .map_err(|error| sqlite_persist_error("commit SQLite fenced transaction", error))
    }
}

#[cfg(feature = "sqlite")]
fn sqlite_persist_error(context: &str, error: impl core::fmt::Display) -> OmegaError {
    OmegaError::Persist(format!("{context}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::RuleEffect;
    use std::env::temp_dir;

    #[derive(Default)]
    struct SnapshotOnlyStore(MemoryStateStore);

    impl StateStore for SnapshotOnlyStore {
        fn load_snapshot(&self) -> Result<Option<KernelSnapshot>> {
            self.0.load_snapshot()
        }

        fn save_snapshot(&self, snapshot: &KernelSnapshot) -> Result<()> {
            self.0.save_snapshot(snapshot)
        }
    }

    #[test]
    fn fenced_persistence_capability_is_explicit_for_all_builtin_adapters() {
        assert!(!SnapshotOnlyStore::default().supports_fenced_persistence());
        assert!(
            FileStateStore::new(temp_dir().join("capability.json")).supports_fenced_persistence()
        );
        assert!(MemoryStateStore::new().supports_fenced_persistence());

        #[cfg(feature = "sqlite")]
        assert!(SqliteStateStore::open_in_memory()
            .expect("open in-memory SQLite store")
            .supports_fenced_persistence());

        #[cfg(feature = "async")]
        {
            let fenced = AsyncStateStoreAdapter::new(MemoryStateStore::new());
            let unfenced = AsyncStateStoreAdapter::new(SnapshotOnlyStore::default());
            assert!(fenced.supports_fenced_persistence());
            assert!(!unfenced.supports_fenced_persistence());
        }
    }

    #[test]
    fn new_snapshots_enable_l2_but_not_l1_self_modification() {
        let snapshot = KernelSnapshot::default();
        assert!(snapshot.l2_enabled);
        assert!(!snapshot.self_modify_enabled);
    }

    #[test]
    fn snapshot_json_rejects_input_over_byte_limit() {
        let oversized = " ".repeat(MAX_SNAPSHOT_BYTES as usize + 1);
        let err = KernelSnapshot::from_json(&oversized)
            .unwrap_err()
            .to_string();
        assert!(err.contains("snapshot byte limit exceeded"), "{err}");
    }
    #[test]
    fn roundtrip_snapshot_file() {
        let path = temp_dir().join(format!("omega-s2-{}.json", crate::new_uuid()));
        let snap = KernelSnapshot {
            version: 1,
            total_steps: 7,
            biases: BTreeMap::from([("stabilize".into(), 0.2)]),
            constraints: BTreeMap::from([("max_risk".into(), 0.65)]),
            cas_total_steps: 7,
            cas_avg_prediction_error: 0.33,
            cas_adaptation_score: 0.67,
            cognitive_effect: RuleEffect {
                error_damping: 0.7,
                action_preference: BTreeMap::from([("stabilize".into(), 1.5)]),
                min_uncertainty: 0.08,
                explore_bonus: -0.2,
                risk_tolerance: 0.4,
            },
            cases: vec![],
            case_capacity: 256,
            strategies: BTreeMap::new(),
            active_modules: BTreeMap::from([("cognitive_rules".into(), "fn x() {}".into())]),
            patch_history: vec![],
            ..KernelSnapshot::default()
        };
        snap.save_to(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let loaded = KernelSnapshot::load_from(&path).unwrap();
        assert_eq!(loaded.version, CURRENT_SCHEMA_VERSION);
        assert_eq!(loaded.total_steps, 7);
        assert!((loaded.cognitive_effect.error_damping - 0.7).abs() < 1e-9);
        assert!((loaded.cognitive_effect.explore_bonus + 0.2).abs() < 1e-9);
        assert!((loaded.cognitive_effect.risk_tolerance - 0.4).abs() < 1e-9);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn temp_file_cleanup_failure_is_reported_with_primary_write_error() {
        let error = KernelSnapshot::finish_temp_write(
            Err(OmegaError::Persist(String::from("injected write failure"))),
            Path::new("state.tmp"),
            |_| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "injected cleanup failure",
                ))
            },
        )
        .expect_err("cleanup failure must be surfaced");
        let message = error.to_string();
        assert!(message.contains("injected write failure"), "{message}");
        assert!(message.contains("injected cleanup failure"), "{message}");
    }

    #[test]
    #[cfg(feature = "sqlite")]
    fn sqlite_full_page_limit_preserves_last_committed_fenced_row() {
        let directory = temp_dir().join(format!("omega-sqlite-full-{}", crate::new_uuid()));
        fs::create_dir_all(&directory).expect("create temporary SQLite directory");
        let path = directory.join("state.sqlite");
        let store =
            SqliteStateStore::open_with_busy_timeout(&path, std::time::Duration::from_secs(1))
                .expect("open SQLite state store");
        let initial = KernelSnapshot {
            total_steps: 41,
            ..KernelSnapshot::default()
        };
        store
            .save_snapshot_fenced(&initial, 0, 7)
            .expect("write initial fenced SQLite snapshot");

        let connection = store
            .connection
            .lock()
            .expect("lock SQLite connection for page limit");
        let page_count: i64 = connection
            .query_row("PRAGMA page_count", [], |row| row.get(0))
            .expect("read current SQLite page count");
        connection
            .execute_batch(&format!("PRAGMA max_page_count = {page_count};"))
            .expect("set isolated database page limit");
        let max_page_count: i64 = connection
            .query_row("PRAGMA max_page_count", [], |row| row.get(0))
            .expect("read configured SQLite page limit");
        assert_eq!(max_page_count, page_count);
        drop(connection);

        let mut replacement = KernelSnapshot {
            total_steps: 99,
            ..KernelSnapshot::default()
        };
        replacement
            .active_modules
            .insert(String::from("large"), "x".repeat(16 * 1024));
        let error = store
            .save_snapshot_fenced(&replacement, 0, 8)
            .expect_err("page limit must reject the larger fenced update");
        assert!(
            error.to_string().to_ascii_lowercase().contains("full"),
            "{error}"
        );

        let loaded = store
            .load_snapshot()
            .expect("load should retain the previous committed row")
            .expect("previous snapshot remains present");
        assert_eq!(loaded.total_steps, 41);
        let persisted_epoch: i64 = store
            .connection
            .lock()
            .expect("lock SQLite connection to read fencing epoch")
            .query_row(
                "SELECT fencing_epoch FROM omega_state WHERE singleton_id = 1",
                [],
                |row| row.get(0),
            )
            .expect("read fencing epoch after SQLITE_FULL");
        assert_eq!(persisted_epoch, 7);

        drop(store);
        fs::remove_dir_all(&directory).expect("remove temporary SQLite directory");
    }

    #[test]
    #[cfg(unix)]
    fn failed_atomic_replace_preserves_previous_state() {
        let dir = temp_dir().join(format!("omega-atomic-{}", crate::new_uuid()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("marker"), b"previous-state").unwrap();

        let error = KernelSnapshot::default().save_to(&path).unwrap_err();
        assert!(error.to_string().contains("atomic replace"), "{error}");
        assert_eq!(
            fs::read_to_string(path.join("marker")).unwrap(),
            "previous-state"
        );
        assert!(fs::read_dir(&dir)
            .unwrap()
            .filter_map(std::result::Result::ok)
            .all(|entry| entry.path().extension().and_then(|x| x.to_str()) != Some("tmp")));

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn migrates_version_one_to_current() {
        // A v1 snapshot lacks the v2 safety fields entirely; they must default.
        let path = temp_dir().join(format!("omega-v1-{}.json", crate::new_uuid()));
        let raw = r#"{
            "version": 1,
            "total_steps": 12,
            "biases": {},
            "constraints": {},
            "cas_total_steps": 12,
            "cas_avg_prediction_error": 0.1,
            "cas_adaptation_score": 0.9,
            "cognitive_effect": {
                "error_damping": 1.0,
                "action_preference": {},
                "min_uncertainty": 0.05,
                "explore_bonus": 0.0,
                "risk_tolerance": 0.5
            },
            "cases": [],
            "case_capacity": 256,
            "strategies": {},
            "active_modules": {},
            "patch_history": []
        }"#;
        fs::write(&path, raw).unwrap();
        let loaded = KernelSnapshot::load_from(&path).unwrap();
        assert_eq!(loaded.version, CURRENT_SCHEMA_VERSION);
        assert_eq!(loaded.total_steps, 12);
        assert!(!loaded.self_modify_enabled);
        assert_eq!(loaded.steps_since_last_patch, 100);
        assert!(loaded.l2_rollback_effect.is_none());
        assert!(loaded.last_l2_decision.is_none());
        assert_eq!(loaded.bandit_config.min_dwell_steps, 3);
        assert_eq!(
            loaded.l2_controller.gate_state,
            crate::l2::control::L2GateState::Dormant
        );
        assert_eq!(loaded.l2_controller.trust.alpha, 0.0);
        assert!(!loaded.l2_pending_policy.committed);
        assert!(!loaded.l2_applied_policy.committed);
        assert!(loaded.l2_controller.cache.entries.is_empty());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn roundtrips_v2_safety_fields() {
        let path = temp_dir().join(format!("omega-v2rt-{}.json", crate::new_uuid()));
        let mut snap = KernelSnapshot {
            total_steps: 42,
            ..KernelSnapshot::default()
        };
        snap.self_modify_enabled = true;
        snap.steps_since_last_patch = 3;
        snap.l2_rollback_effect = Some(RuleEffect {
            error_damping: 0.42,
            explore_bonus: 0.11,
            ..RuleEffect::default()
        });
        snap.save_to(&path).unwrap();
        let loaded = KernelSnapshot::load_from(&path).unwrap();
        assert_eq!(loaded.version, CURRENT_SCHEMA_VERSION);
        assert!(loaded.self_modify_enabled);
        assert_eq!(loaded.steps_since_last_patch, 3);
        let rb = loaded
            .l2_rollback_effect
            .expect("rollback effect persisted");
        assert!((rb.error_damping - 0.42).abs() < 1e-9);
        assert!((rb.explore_bonus - 0.11).abs() < 1e-9);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn migrates_version_zero() {
        let path = temp_dir().join(format!("omega-mig-{}.json", crate::new_uuid()));
        // Pre-0.5 style: omit version field entirely.
        let raw = r#"{
            "total_steps": 3,
            "biases": {},
            "constraints": {"max_risk": 0.65},
            "cas_total_steps": 3,
            "cas_avg_prediction_error": 0.2,
            "cas_adaptation_score": 0.5,
            "cognitive_effect": {
                "error_damping": 1.0,
                "action_preference": {},
                "min_uncertainty": 0.05,
                "explore_bonus": 0.0,
                "risk_tolerance": 0.5
            },
            "cases": [],
            "case_capacity": 0,
            "strategies": {},
            "active_modules": {},
            "patch_history": []
        }"#;
        fs::write(&path, raw).unwrap();
        let loaded = KernelSnapshot::load_from(&path).unwrap();
        assert_eq!(loaded.version, CURRENT_SCHEMA_VERSION);
        assert_eq!(loaded.case_capacity, 256);
        assert_eq!(loaded.total_steps, 3);
        // v2 safety fields fall back to their safe defaults when migrating v0.
        assert!(!loaded.self_modify_enabled);
        assert!(loaded.l2_rollback_effect.is_none());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn migrates_v3_and_v4_without_inventing_l2_permission() {
        for version in [3, 4] {
            let mut value = serde_json::to_value(KernelSnapshot::default()).unwrap();
            value["version"] = serde_json::json!(version);
            value["l2_enabled"] = serde_json::json!(false);
            value["l2_controller"]["gate_state"] = serde_json::json!("ACTIVE");
            value["l2_controller"]["trust"]["alpha"] = serde_json::json!(0.9);
            value["l2_pending_policy"]["committed"] = serde_json::json!(true);
            value["l2_applied_policy"]["committed"] = serde_json::json!(true);

            let migrated = KernelSnapshot::from_json(&value.to_string()).unwrap();
            assert_eq!(migrated.version, CURRENT_SCHEMA_VERSION);
            assert!(!migrated.l2_enabled);
            assert_eq!(
                migrated.l2_controller.gate_state,
                crate::l2::control::L2GateState::Dormant
            );
            assert_eq!(migrated.l2_controller.trust.alpha, 0.0);
            assert!(!migrated.l2_pending_policy.committed);
            assert!(!migrated.l2_applied_policy.committed);
        }
    }

    #[test]
    fn legacy_decision_cannot_claim_an_l2_intervention() {
        let mut value = serde_json::to_value(crate::types::L2DecisionRecord {
            selected_arm: 0,
            selected_bias: "stabilize".into(),
            candidate_arm: 1,
            mean_reward: 0.5,
            exploration_bonus: 0.1,
            ucb_score: Some(0.5),
            candidate_ucb_score: Some(0.6),
            current_ucb_score: Some(0.5),
            reason: crate::types::L2DecisionReason::DwellHold,
            dwell_steps: 2,
            dwell_suppressed: true,
            margin_suppressed: false,
            l2_policy_applied: true,
            switched: false,
            safety_override: false,
            adjusted_reward: None,
            rollback_count: 0,
            switch_cost_applied: 0.0,
        })
        .unwrap();
        value.as_object_mut().unwrap().remove("l2_policy_applied");
        let record: crate::types::L2DecisionRecord = serde_json::from_value(value).unwrap();
        assert!(!record.l2_policy_applied);
    }

    #[test]
    fn legacy_policy_does_not_enable_spectral_weighting() {
        let mut value = serde_json::to_value(crate::types::L2Policy::default()).unwrap();
        value.as_object_mut().unwrap().remove("spectral_weighting");
        let policy: crate::types::L2Policy = serde_json::from_value(value).unwrap();
        assert!(!policy.spectral_weighting);
        let snapshot = KernelSnapshot::default();
        assert!(!snapshot.l2_pending_policy.spectral_weighting);
        assert!(!snapshot.l2_applied_policy.spectral_weighting);
        assert!(!crate::l2::L2MetaLayer::new().spectral_control_enabled);
    }

    #[test]
    fn rejects_future_schema() {
        let path = temp_dir().join(format!("omega-future-{}.json", crate::new_uuid()));
        let snap = KernelSnapshot {
            version: 99,
            total_steps: 0,
            biases: BTreeMap::new(),
            constraints: BTreeMap::new(),
            cas_total_steps: 0,
            cas_avg_prediction_error: 0.0,
            cas_adaptation_score: 0.0,
            cognitive_effect: RuleEffect::default(),
            cases: vec![],
            case_capacity: 256,
            strategies: BTreeMap::new(),
            active_modules: BTreeMap::new(),
            patch_history: vec![],
            ..KernelSnapshot::default()
        };
        // Bypass save_to stamping by writing raw.
        fs::write(&path, serde_json::to_string(&snap).unwrap()).unwrap();
        let err = KernelSnapshot::load_from(&path).unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("newer") || msg.contains("99"), "{msg}");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn memory_state_store_round_trip() {
        let store = MemoryStateStore::new();
        assert!(store.load_snapshot().expect("empty load").is_none());

        let mut params = std::collections::BTreeMap::new();
        params.insert(String::from("temperature"), 0.55);
        let snap = KernelSnapshot {
            total_steps: 7,
            external_loop: Some(ExternalLoopState {
                last_external_step_id: Some(7),
                cooldown: crate::orchestrator::CooldownTracker::new(3),
                last_checkpoint_id: Some(String::from("ckpt-7")),
                last_checkpoint_uuid: None,
                current_params: Some(params),
                last_checkpoint_params: None,
            }),
            ..KernelSnapshot::default()
        };
        store.save_snapshot(&snap).expect("save memory snapshot");

        let loaded = store
            .load_snapshot()
            .expect("reload memory snapshot")
            .expect("snapshot present");
        assert_eq!(loaded.total_steps, 7);
        let ext = loaded.external_loop.expect("external loop state");
        assert_eq!(ext.last_external_step_id, Some(7));
        assert_eq!(ext.current_params.expect("params")["temperature"], 0.55);
    }

    #[test]
    fn corrupted_fenced_file_envelope_fails_closed_without_legacy_fallback() {
        let dir = temp_dir().join(format!("omega-corrupt-fenced-{}", crate::new_uuid()));
        fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("state.json");
        let fenced_path = PathBuf::from(format!("{}.fenced", path.display()));
        let legacy_snapshot = KernelSnapshot {
            total_steps: 11,
            ..KernelSnapshot::default()
        };
        legacy_snapshot
            .save_to(&path)
            .expect("write legacy snapshot");
        let corrupt_envelope = b"{not valid json";
        fs::write(&fenced_path, corrupt_envelope).expect("write corrupt fenced envelope");

        let store = FileStateStore::new(path.clone());
        let load_error = store
            .load_snapshot()
            .expect_err("corrupt fenced envelope must not fall back to legacy state");
        assert!(
            load_error.to_string().contains("invalid fenced state"),
            "{load_error}"
        );

        let ordinary_save_error = store
            .save_snapshot(&KernelSnapshot::default())
            .expect_err("ordinary save must not bypass damaged fenced state");
        assert!(
            ordinary_save_error
                .to_string()
                .contains("unconditional save is disabled"),
            "{ordinary_save_error}"
        );

        let save_error = store
            .save_snapshot_fenced(&KernelSnapshot::default(), 0, 1)
            .expect_err("fenced writes must reject corrupt persisted envelopes");
        assert!(
            save_error.to_string().contains("invalid fenced state"),
            "{save_error}"
        );
        assert_eq!(
            fs::read(&fenced_path).expect("read envelope"),
            corrupt_envelope
        );
        assert_eq!(
            KernelSnapshot::load_from(&path)
                .expect("legacy snapshot remains intact")
                .total_steps,
            11
        );

        fs::remove_dir_all(&dir).expect("remove temp dir");
    }

    #[test]
    fn fenced_file_commit_fault_matrix_preserves_a_valid_snapshot() {
        let cases = [
            (
                FencedSaveFailpoint::PartialWrite,
                "partial write failure",
                7,
                41,
            ),
            (FencedSaveFailpoint::StorageFull, "injected ENOSPC", 7, 41),
            (FencedSaveFailpoint::Flush, "flush failure", 7, 41),
            (FencedSaveFailpoint::Sync, "file sync failure", 7, 41),
            (FencedSaveFailpoint::Rename, "rename failure", 7, 41),
            (
                FencedSaveFailpoint::ParentSync,
                "parent-sync failure",
                8,
                99,
            ),
        ];

        for (failpoint, error_marker, expected_epoch, expected_steps) in cases {
            let dir = temp_dir().join(format!("omega-fenced-fault-{}", crate::new_uuid()));
            fs::create_dir_all(&dir).expect("create temp dir");
            let path = dir.join("state.json");
            let fenced_path = PathBuf::from(format!("{}.fenced", path.display()));
            let initial = KernelSnapshot {
                total_steps: 41,
                ..KernelSnapshot::default()
            };
            FileStateStore::new(path.clone())
                .save_snapshot_fenced(&initial, 0, 7)
                .expect("write initial fenced snapshot");

            let replacement = KernelSnapshot {
                total_steps: 99,
                ..KernelSnapshot::default()
            };
            let store = FileStateStore::with_test_failure(path, failpoint, None);
            let error = store
                .save_snapshot_fenced(&replacement, 0, 8)
                .expect_err("injected fenced commit failure must be returned");
            assert!(
                error.to_string().contains(error_marker),
                "failpoint {failpoint:?}: {error}"
            );

            let persisted: FencedFileSnapshot = serde_json::from_slice(
                &fs::read(&fenced_path).expect("read last committed fenced snapshot"),
            )
            .expect("last committed envelope remains valid");
            assert_eq!(persisted.fencing_epoch, expected_epoch, "{failpoint:?}");
            assert_eq!(
                persisted.snapshot.total_steps, expected_steps,
                "{failpoint:?}"
            );
            assert!(
                fs::read_dir(&dir)
                    .expect("list state directory")
                    .filter_map(std::result::Result::ok)
                    .all(|entry| !entry.file_name().to_string_lossy().ends_with(".tmp")),
                "temporary file should be removed after {failpoint:?}"
            );
            fs::remove_dir_all(&dir).expect("remove temp dir");
        }
    }

    #[cfg(unix)]
    #[test]
    fn fenced_file_kill_during_partial_temp_write_preserves_last_commit() {
        use std::os::unix::process::ExitStatusExt;
        use std::process::Command;
        use std::time::{Duration, Instant};

        let dir = temp_dir().join(format!("omega-fenced-kill-{}", crate::new_uuid()));
        fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("state.json");
        let fenced_path = PathBuf::from(format!("{}.fenced", path.display()));
        let marker = dir.join("child-ready");
        let initial = KernelSnapshot {
            total_steps: 41,
            ..KernelSnapshot::default()
        };
        FileStateStore::new(path.clone())
            .save_snapshot_fenced(&initial, 0, 7)
            .expect("write initial fenced snapshot");

        let executable = std::env::current_exe().expect("locate unit-test executable");
        let mut child = Command::new(executable)
            .arg("--exact")
            .arg("persist::tests::fenced_file_kill_child")
            .arg("--nocapture")
            .env("OMEGA_PH021_KILL_CHILD_PATH", &path)
            .env("OMEGA_PH021_KILL_CHILD_MARKER", &marker)
            .spawn()
            .expect("spawn isolated persistence test child");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if marker.exists() {
                break;
            }
            if let Some(status) = child.try_wait().expect("poll child test") {
                panic!("child exited before reaching partial write: {status}");
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("child did not reach partial-write kill point before timeout");
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        child.kill().expect("SIGKILL isolated test child");
        let status = child.wait().expect("wait for killed child");
        assert_eq!(status.signal(), Some(9), "child must terminate by SIGKILL");

        let persisted: FencedFileSnapshot = serde_json::from_slice(
            &fs::read(&fenced_path).expect("read last committed fenced snapshot"),
        )
        .expect("last committed envelope remains valid after child kill");
        assert_eq!(persisted.fencing_epoch, 7);
        assert_eq!(persisted.snapshot.total_steps, 41);
        fs::remove_dir_all(&dir).expect("remove child test directory");
    }

    #[cfg(unix)]
    #[test]
    fn fenced_file_kill_child() {
        let (Some(path), Some(marker)) = (
            std::env::var_os("OMEGA_PH021_KILL_CHILD_PATH"),
            std::env::var_os("OMEGA_PH021_KILL_CHILD_MARKER"),
        ) else {
            return;
        };
        let store = FileStateStore::with_test_failure(
            PathBuf::from(path),
            FencedSaveFailpoint::KillAfterPartialWrite,
            Some(PathBuf::from(marker)),
        );
        let _ = store.save_snapshot_fenced(&KernelSnapshot::default(), 0, 8);
        panic!("kill child failpoint unexpectedly returned");
    }

    #[test]
    fn memory_state_store_rejects_unconditional_save_after_fenced_epoch_zero() {
        let store = MemoryStateStore::new();
        let fenced = KernelSnapshot {
            total_steps: 41,
            ..KernelSnapshot::default()
        };
        store
            .save_snapshot_fenced(&fenced, 0, 0)
            .expect("fenced epoch zero snapshot should be stored");

        let ordinary = KernelSnapshot {
            total_steps: 99,
            ..KernelSnapshot::default()
        };
        assert!(store.save_snapshot(&ordinary).is_err());
        assert_eq!(
            store
                .load_snapshot()
                .expect("load fenced state")
                .expect("fenced state remains")
                .total_steps,
            41
        );
    }

    #[test]
    fn file_state_store_round_trip() {
        let dir = std::env::temp_dir().join(format!(
            "omega-file-store-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system time")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("state.json");
        let store = FileStateStore::new(path.clone());
        assert_eq!(store.path(), path.as_path());
        assert!(store.load_snapshot().expect("missing file load").is_none());

        let snap = KernelSnapshot {
            total_steps: 11,
            ..KernelSnapshot::default()
        };
        store.save_snapshot(&snap).expect("save file snapshot");
        let loaded = store
            .load_snapshot()
            .expect("load file snapshot")
            .expect("file snapshot present");
        assert_eq!(loaded.total_steps, 11);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(feature = "sqlite")]
    #[test]
    fn ph021_sqlite_commit_failure_rolls_back_and_preserves_last_fenced_snapshot() {
        let dir = std::env::temp_dir().join(format!(
            "omega-sqlite-commit-fail-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system time")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let db_path = dir.join("state.sqlite3");
        let store = SqliteStateStore::open(&db_path).expect("open sqlite store");

        let committed = KernelSnapshot {
            total_steps: 42,
            ..KernelSnapshot::default()
        };
        store
            .save_snapshot_fenced(&committed, 0, 7)
            .expect("seed committed fenced snapshot");

        // Install a DEFERRABLE INITIALLY DEFERRED foreign key violation triggered on UPDATE
        // so BEGIN IMMEDIATE and UPDATE both succeed and SQLite fails specifically at COMMIT.
        {
            let conn = store.connection.lock().expect("lock sqlite connection");
            conn.execute_batch(
                "PRAGMA foreign_keys = ON;
                 CREATE TABLE commit_fail_parent (id INTEGER PRIMARY KEY);
                 CREATE TABLE commit_fail_child (
                     parent_id INTEGER NOT NULL REFERENCES commit_fail_parent(id) DEFERRABLE INITIALLY DEFERRED
                 );
                 CREATE TRIGGER fail_fenced_commit AFTER UPDATE ON omega_state
                 BEGIN
                     INSERT INTO commit_fail_child(parent_id) VALUES (999999);
                 END;",
            )
            .expect("install deferred FK commit failure trigger");
        }

        let failed_update = KernelSnapshot {
            total_steps: 99,
            ..KernelSnapshot::default()
        };
        let err = store
            .save_snapshot_fenced(&failed_update, 0, 8)
            .expect_err("deferred FK violation must fail specifically at COMMIT");
        let msg = err.to_string();
        assert!(
            msg.contains("commit SQLite fenced transaction"),
            "failure must originate from COMMIT step, got: {msg}"
        );

        // Verify previous committed snapshot and fencing epoch remain completely intact.
        let loaded = store
            .load_snapshot()
            .expect("load after failed commit")
            .expect("previously committed snapshot must survive");
        assert_eq!(loaded.total_steps, 42);
        {
            let conn = store.connection.lock().expect("lock sqlite connection");
            let epoch: i64 = conn
                .query_row(
                    "SELECT fencing_epoch FROM omega_state WHERE singleton_id = 1",
                    [],
                    |row| row.get(0),
                )
                .expect("read fencing_epoch");
            assert_eq!(epoch, 7);
            // Drop trigger and confirm subsequent fenced commit advances cleanly.
            conn.execute_batch("DROP TRIGGER fail_fenced_commit;")
                .expect("drop trigger");
        }

        store
            .save_snapshot_fenced(&failed_update, 0, 8)
            .expect("subsequent fenced commit succeeds after recovery");
        let recovered = store
            .load_snapshot()
            .expect("load recovered")
            .expect("recovered snapshot present");
        assert_eq!(recovered.total_steps, 99);

        let _ = std::fs::remove_dir_all(dir);
    }
}
