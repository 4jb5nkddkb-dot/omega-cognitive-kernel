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

#[cfg(feature = "sqlite")]
mod fleet_sqlite;
#[cfg(feature = "sqlite")]
mod sqlite;
mod stores;
#[cfg(test)]
mod tests;

#[cfg(feature = "sqlite")]
pub use fleet_sqlite::SqliteFleetAuditStore;
#[cfg(feature = "sqlite")]
pub use sqlite::{SqliteStateStore, DEFAULT_SQLITE_BUSY_TIMEOUT};
pub use stores::{FileStateStore, MemoryStateStore};
