//! Public product API (S2 + S3 hardening + adapter injection + config).

#[allow(unused_imports)]
use crate::prelude::*;

use crate::audit::{AuditEvent, AuditLog, DEFAULT_MAX_AUDIT_BYTES};
use crate::checkpoint::{CheckpointMeta, CheckpointStore};
use crate::config::{
    KernelConfig, L1RuntimeGate, LayerSwitches, LoopMode, LoopPreset, PatchDirection, PolicySchema,
};
#[cfg(feature = "toml")]
use crate::config_toml;
use crate::error::{OmegaError, Result};
use crate::l0::bandit_decision::BanditUcbDecisionMaker;
use crate::l0::decision::ConstrainedDecisionMaker;
use crate::l0::executor::{Executor, SandboxedExecutor};
use crate::l0::observer::{MultiModalObserver, Observer};
use crate::l0::predictor::ModelBasedPredictor;
use crate::l0::L0WorldLayer;
use crate::l1::learner::Learner;
use crate::l1::L1CognitiveLayer;
use crate::l2::{L2MetaLayer, L2Result};
use crate::memory::MemoryFacade;
use crate::orchestrator::{CooldownTracker, OmegaOrchestrator, StepResult};
use crate::persist::{
    resolve_state_path, ExternalLoopState, FileStateStore, KernelSnapshot, StateStore,
    CURRENT_SCHEMA_VERSION, DEFAULT_STATE_PATH,
};
use crate::safety;
use alloc::collections::BTreeMap;
use serde::{Deserialize, Serialize};
use std::io::Write;

use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Default concrete kernel type (simulation observer + sandboxed executor).
pub type DefaultKernel = Kernel<MultiModalObserver, ConstrainedDecisionMaker, SandboxedExecutor>;

/// Kernel using standard UCB decision maker for bandit tasks.
pub type BanditKernel = Kernel<MultiModalObserver, BanditUcbDecisionMaker, SandboxedExecutor>;

/// In-process event callback (after audit append).
pub type EventHook = Box<dyn FnMut(&AuditEvent) + Send>;

/// Default maximum size for a trajectory JSONL file (64 MiB).
///
/// Existing files larger than this remain readable; only new appends are limited.
pub const DEFAULT_MAX_TRAJECTORY_BYTES: u64 = 64 * 1024 * 1024;

struct TrajectoryAppendLock {
    #[cfg(any(unix, windows))]
    _file: std::fs::File,
}

impl TrajectoryAppendLock {
    fn acquire(path: &Path) -> Result<Self> {
        #[cfg(any(unix, windows))]
        {
            use fs2::FileExt;

            let file = crate::private_fs::open_options()
                .read(true)
                .write(true)
                .create(true)
                .open(path)
                .map_err(|error| {
                    OmegaError::Persist(format!("trajectory lock open {}: {error}", path.display()))
                })?;
            file.lock_exclusive().map_err(|error| {
                OmegaError::Persist(format!(
                    "trajectory lock acquire {}: {error}",
                    path.display()
                ))
            })?;
            Ok(Self { _file: file })
        }
        #[cfg(not(any(unix, windows)))]
        {
            // These targets do not support the crate's advisory file locks;
            // single-writer trajectory usage remains supported there.
            let _ = path;
            Ok(Self {})
        }
    }
}

fn trajectory_lock_path(path: &Path) -> PathBuf {
    let mut lock_path = path.as_os_str().to_os_string();
    lock_path.push(".lock");
    PathBuf::from(lock_path)
}

fn append_trajectory_record(path: &Path, record: &serde_json::Value, max_bytes: u64) -> Result<()> {
    let mut line = serde_json::to_vec(record)
        .map_err(|error| OmegaError::Persist(format!("trajectory serialize: {error}")))?;
    line.push(b'\n');

    if let Some(parent) = path.parent() {
        crate::private_fs::create_dir_all(parent)
            .map_err(|error| OmegaError::Persist(format!("trajectory directory: {error}")))?;
    }
    let _lock = TrajectoryAppendLock::acquire(&trajectory_lock_path(path))?;

    let current_len = match std::fs::metadata(path) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => {
            return Err(OmegaError::Persist(format!(
                "trajectory metadata {}: {error}",
                path.display()
            )))
        }
    };
    let record_len = u64::try_from(line.len())
        .map_err(|error| OmegaError::Persist(format!("trajectory record size: {error}")))?;
    if !matches!(current_len.checked_add(record_len), Some(size) if size <= max_bytes) {
        return Err(OmegaError::Persist(format!(
            "trajectory size limit exceeded for {}: current {current_len} bytes, record {record_len} bytes, maximum {max_bytes} bytes",
            path.display()
        )));
    }

    let mut file = crate::private_fs::open_options()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|error| {
            OmegaError::Persist(format!("trajectory open {}: {error}", path.display()))
        })?;
    file.write_all(&line).map_err(|error| {
        OmegaError::Persist(format!("trajectory write {}: {error}", path.display()))
    })
}

/// Product-facing kernel. Generic over world I/O and decision maker so callers can inject adapters.
///
/// The default `Kernel` is `Send` but not `Sync`: its event hook is `FnMut + Send` and does not
/// require `Sync`. Use external synchronization, such as `Mutex`, before sharing it across
/// threads. The hook signature is kept intentionally compatible with existing adapters.
///
/// # Examples
///
/// Run a few steps using an in-memory state store:
///
/// ```
/// use omega_cognitive_kernel::{persist::MemoryStateStore, Kernel};
///
/// fn main() -> omega_cognitive_kernel::Result<()> {
///     let mut kernel = Kernel::open_with_store(Box::new(MemoryStateStore::new()))?;
///     let report = kernel.run("stabilize prediction error", 2)?;
///     assert_eq!(report.steps, 2);
///     assert!(report.final_avg_err.is_finite());
///     Ok(())
/// }
/// ```
///
/// `Kernel` is not `Sync` even with the default adapters:
///
/// ```compile_fail
/// use omega_cognitive_kernel::Kernel;
///
/// fn require_sync<T: Sync>() {}
/// fn main() {
///     require_sync::<Kernel>();
/// }
/// ```
pub struct Kernel<O = MultiModalObserver, D = ConstrainedDecisionMaker, E = SandboxedExecutor>
where
    O: Observer,
    D: crate::l0::decision::DecisionMaker,
    E: Executor,
{
    inner: OmegaOrchestrator<O, ModelBasedPredictor, D, E>,
    state_path: PathBuf,
    autosave: bool,
    auto_checkpoint_on_patch: bool,
    /// When true, append full step trajectory to trajectory.jsonl beside state.
    dump_trajectory: bool,
    trajectory_max_bytes: u64,
    /// Whether known user-provided text is redacted from persisted output.
    redact_user_content: bool,
    audit_max_bytes: u64,
    /// Optional in-process hook invoked after each audit event is appended.
    event_hook: Option<EventHook>,
    external_loop_state: Option<ExternalLoopState>,
    custom_state_store: Option<Box<dyn StateStore>>,
}

#[derive(Debug, Clone, Serialize)]
#[non_exhaustive]
/// Snapshot of the kernel's current operational status and L0/L2 metrics.
pub struct KernelStatus {
    /// Version of the serialized kernel-state schema.
    pub schema_version: u32,
    /// Total number of kernel steps completed.
    pub total_steps: u64,
    /// Average prediction error recorded by the kernel.
    pub avg_prediction_error: f64,
    /// Current score summarizing the kernel's adaptation.
    pub adaptation_score: f64,
    /// Factor applied to reduce prediction error.
    pub error_damping: f64,
    /// Score adjustment that favors exploration over exploitation.
    pub explore_bonus: f64,
    /// Risk threshold used when choosing actions.
    pub risk_tolerance: f64,
    /// Number of active cognitive modules.
    pub active_modules: usize,
    /// Number of stored strategies.
    pub strategy_count: usize,
    /// Number of remembered cases.
    pub case_count: usize,
    /// Path to the persisted kernel state.
    pub state_path: String,
    /// Number of available checkpoints.
    pub checkpoint_count: usize,
    /// Whether L2 is currently in a fixed-point regime.
    pub in_fixed_point: bool,
    /// Number of steps spent in the current regime or arm.
    pub dwell_steps: u64,
    /// Most recent L2 alignment score.
    pub last_alignment_score: f64,
    /// Maximum risk permitted by the active policy.
    pub max_risk: f64,
    /// Whether L1 self-modification is enabled.
    pub self_modify_enabled: bool,
    /// Whether the L2 meta-controller is enabled.
    pub l2_enabled: bool,
    /// Steps remaining before another L2 policy commit is allowed.
    pub l2_commit_cooldown: u64,
    /// Most recent consequence score observed by L2.
    pub last_l2_consequence_score: f64,
    /// Whether L2 is operating in defensive mode.
    pub l2_defensive_mode: bool,
    /// Number of consecutive negative consequences observed by L2.
    pub l2_negative_consequence_streak: u32,
    /// Most recent L2 decision, if one has been recorded.
    pub last_l2_decision: Option<crate::types::L2DecisionRecord>,
    /// Current L2 gate state.
    pub l2_gate_state: crate::l2::control::L2GateState,
    /// L2 policy learning-rate parameter.
    pub l2_alpha: f64,
    /// Current weights assigned to L2 experts.
    pub l2_expert_weights: BTreeMap<String, f64>,
    /// L2 policy regularization parameter.
    pub l2_beta: f64,
    /// Current Lyapunov stability potential.
    pub l2_lyapunov_potential: f64,
    /// Whether the stability monitor vetoed an L2 change.
    pub l2_lyapunov_veto: bool,
    /// Whether the most recent L2 lookup hit the meta-cache.
    pub l2_meta_cache_hit: bool,
    /// Residual used by the L2 Dayan stability calculation.
    pub l2_dayan_residual: f64,
    /// L2 policy currently applied at the control boundary.
    pub l2_applied_policy: crate::types::L2Policy,
    /// L2 policy proposed but not yet applied.
    pub l2_pending_policy: crate::types::L2Policy,
    /// Number of entries currently held by the L2 meta-cache.
    pub l2_meta_cache_entries: usize,
    /// Reason the most recent L2 policy proposal was rejected, if any.
    pub l2_last_rejection_reason: Option<String>,
}

/// Read-only, in-memory operational metrics for export to monitoring systems.
///
/// The snapshot contains only counts, scalar gauges, and gate state. It does
/// not include user goals, state paths, or other persisted content, and taking
/// it performs no I/O or memory sampling. Counts named `retained_*` describe
/// bounded in-memory history rather than lifetime totals.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[non_exhaustive]
pub struct KernelMetricsSnapshot {
    /// Total number of kernel steps completed in the current persisted state.
    pub steps_total: u64,
    /// Number of cases currently resident in case memory.
    pub cases_in_memory: usize,
    /// Configured capacity of case memory.
    pub case_memory_capacity: usize,
    /// Number of strategies currently resident in strategy memory.
    pub strategies_in_memory: usize,
    /// Number of active cognitive modules.
    pub active_modules: usize,
    /// Number of patches retained in the bounded L1 patch history.
    pub retained_patch_history: usize,
    /// Current average prediction error.
    pub average_prediction_error: f64,
    /// Current adaptation score.
    pub adaptation_score: f64,
    /// Current error-damping factor.
    pub error_damping: f64,
    /// Current exploration bonus.
    pub explore_bonus: f64,
    /// Current risk tolerance.
    pub risk_tolerance: f64,
    /// Maximum risk permitted by the active policy.
    pub max_risk: f64,
    /// Whether L1 self-modification is enabled.
    pub self_modify_enabled: bool,
    /// Whether the L2 meta-controller is enabled.
    pub l2_enabled: bool,
    /// Whether L2 is currently in a fixed-point regime.
    pub l2_in_fixed_point: bool,
    /// Whether L2 is operating in defensive mode.
    pub l2_defensive_mode: bool,
    /// Current L2 gate state.
    pub l2_gate_state: crate::l2::control::L2GateState,
    /// Number of steps spent in the current L2 regime or arm.
    pub l2_dwell_steps: u64,
    /// Most recent L2 alignment score.
    pub l2_alignment_score: f64,
    /// L2 policy learning-rate parameter.
    pub l2_alpha: f64,
    /// L2 policy regularization parameter.
    pub l2_beta: f64,
    /// Current Lyapunov stability potential.
    pub l2_lyapunov_potential: f64,
    /// Residual used by the L2 Dayan stability calculation.
    pub l2_dayan_residual: f64,
    /// Whether the stability monitor vetoed an L2 change.
    pub l2_lyapunov_veto: bool,
    /// Whether the most recent L2 lookup hit the meta-cache.
    pub l2_meta_cache_hit: bool,
    /// Number of entries currently held by the L2 meta-cache.
    pub l2_meta_cache_entries: usize,
    /// Steps remaining before another L2 policy commit is allowed.
    pub l2_commit_cooldown_remaining: u64,
    /// Number of consecutive negative consequences observed by L2.
    pub l2_negative_consequence_streak: u32,
    /// Most recent consequence score observed by L2.
    pub l2_last_consequence_score: f64,
}

#[cfg(feature = "std")]
impl KernelMetricsSnapshot {
    /// Formats every field in this snapshot as Prometheus text exposition.
    ///
    /// The output is a single, unlabeled sample per field. `steps_total` is a
    /// counter; all other values are gauges because they describe current
    /// state, bounded resident counts, or the most recently observed scores.
    /// Boolean fields are encoded as `0` or `1`. The L2 gate state is encoded
    /// as `0` for dormant and `1` for active. Non-finite floating-point values
    /// are exported as `0` so that the exposition never contains `NaN` or an
    /// infinity token. HELP strings are escaped according to the Prometheus
    /// text format. This exporter adds no metrics beyond fields already held
    /// by the snapshot and performs no I/O.
    ///
    /// This method is available only with the crate's `std` feature, like the
    /// product-facing `Kernel` API. It does not change the `no_std` build or
    /// add an allocation requirement to that path.
    ///
    /// # Examples
    ///
    /// ```
    /// use omega_cognitive_kernel::{persist::MemoryStateStore, Kernel};
    ///
    /// fn main() -> omega_cognitive_kernel::Result<()> {
    ///     let kernel = Kernel::open_with_store(Box::new(MemoryStateStore::new()))?;
    ///     let text = kernel.metrics_snapshot().to_prometheus_text();
    ///     assert!(text.contains("# TYPE omega_kernel_steps_total counter\n"));
    ///     assert!(text.contains("omega_kernel_steps_total 0\n"));
    ///     assert!(!text.contains("NaN"));
    ///     assert!(!text.contains("Inf"));
    ///     Ok(())
    /// }
    /// ```
    pub fn to_prometheus_text(&self) -> String {
        use crate::l2::control::L2GateState;

        let mut output = String::new();
        write_prometheus_metric(
            &mut output,
            "omega_kernel_steps_total",
            "counter",
            "Total number of kernel steps completed in the current persisted state.",
            self.steps_total,
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_cases_in_memory",
            "gauge",
            "Number of cases currently resident in case memory.",
            self.cases_in_memory,
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_case_memory_capacity",
            "gauge",
            "Configured capacity of case memory, in cases.",
            self.case_memory_capacity,
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_strategies_in_memory",
            "gauge",
            "Number of strategies currently resident in strategy memory.",
            self.strategies_in_memory,
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_active_modules",
            "gauge",
            "Number of active cognitive modules.",
            self.active_modules,
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_retained_patch_history",
            "gauge",
            "Number of patches retained in the bounded L1 patch history.",
            self.retained_patch_history,
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_average_prediction_error",
            "gauge",
            "Current average prediction error.",
            finite_prometheus_value(self.average_prediction_error),
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_adaptation_score",
            "gauge",
            "Current adaptation score.",
            finite_prometheus_value(self.adaptation_score),
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_error_damping",
            "gauge",
            "Current error-damping factor.",
            finite_prometheus_value(self.error_damping),
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_explore_bonus",
            "gauge",
            "Current exploration bonus.",
            finite_prometheus_value(self.explore_bonus),
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_risk_tolerance",
            "gauge",
            "Current risk tolerance.",
            finite_prometheus_value(self.risk_tolerance),
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_max_risk",
            "gauge",
            "Maximum risk permitted by the active policy.",
            finite_prometheus_value(self.max_risk),
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_self_modify_enabled",
            "gauge",
            "Whether L1 self-modification is enabled, encoded as 0 or 1.",
            u8::from(self.self_modify_enabled),
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_l2_enabled",
            "gauge",
            "Whether the L2 meta-controller is enabled, encoded as 0 or 1.",
            u8::from(self.l2_enabled),
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_l2_in_fixed_point",
            "gauge",
            "Whether L2 is in a fixed-point regime, encoded as 0 or 1.",
            u8::from(self.l2_in_fixed_point),
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_l2_defensive_mode",
            "gauge",
            "Whether L2 is in defensive mode, encoded as 0 or 1.",
            u8::from(self.l2_defensive_mode),
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_l2_gate_state",
            "gauge",
            "L2 gate state: 0 is dormant and 1 is active.",
            match self.l2_gate_state {
                L2GateState::Dormant => 0,
                L2GateState::Active => 1,
            },
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_l2_dwell_steps",
            "gauge",
            "Number of steps spent in the current L2 regime or arm.",
            self.l2_dwell_steps,
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_l2_alignment_score",
            "gauge",
            "Most recent L2 alignment score.",
            finite_prometheus_value(self.l2_alignment_score),
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_l2_alpha",
            "gauge",
            "L2 policy learning-rate parameter.",
            finite_prometheus_value(self.l2_alpha),
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_l2_beta",
            "gauge",
            "L2 policy regularization parameter.",
            finite_prometheus_value(self.l2_beta),
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_l2_lyapunov_potential",
            "gauge",
            "Current Lyapunov stability potential.",
            finite_prometheus_value(self.l2_lyapunov_potential),
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_l2_dayan_residual",
            "gauge",
            "Residual used by the L2 Dayan stability calculation.",
            finite_prometheus_value(self.l2_dayan_residual),
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_l2_lyapunov_veto",
            "gauge",
            "Whether the stability monitor vetoed an L2 change, encoded as 0 or 1.",
            u8::from(self.l2_lyapunov_veto),
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_l2_meta_cache_hit",
            "gauge",
            "Whether the most recent L2 lookup hit the meta-cache, encoded as 0 or 1.",
            u8::from(self.l2_meta_cache_hit),
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_l2_meta_cache_entries",
            "gauge",
            "Number of entries currently held by the L2 meta-cache.",
            self.l2_meta_cache_entries,
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_l2_commit_cooldown_remaining",
            "gauge",
            "Steps remaining before another L2 policy commit is allowed.",
            self.l2_commit_cooldown_remaining,
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_l2_negative_consequence_streak",
            "gauge",
            "Number of consecutive negative consequences observed by L2.",
            self.l2_negative_consequence_streak,
        );
        write_prometheus_metric(
            &mut output,
            "omega_kernel_l2_last_consequence_score",
            "gauge",
            "Most recent consequence score observed by L2.",
            finite_prometheus_value(self.l2_last_consequence_score),
        );
        output
    }
}

#[cfg(feature = "std")]
fn finite_prometheus_value(value: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

#[cfg(feature = "std")]
fn write_prometheus_metric(
    output: &mut String,
    name: &str,
    metric_type: &str,
    help: &str,
    value: impl core::fmt::Display,
) {
    use core::fmt::Write as _;

    let _ = write!(output, "# HELP {name} ");
    for character in help.chars() {
        match character {
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            character => output.push(character),
        }
    }
    output.push('\n');
    let _ = writeln!(output, "# TYPE {name} {metric_type}");
    let _ = writeln!(output, "{name} {value}");
}

#[cfg(test)]
mod prometheus_export_tests {
    use super::{finite_prometheus_value, write_prometheus_metric};

    #[test]
    fn non_finite_samples_are_replaced_with_zero() {
        assert_eq!(finite_prometheus_value(f64::NAN), 0.0);
        assert_eq!(finite_prometheus_value(f64::INFINITY), 0.0);
        assert_eq!(finite_prometheus_value(f64::NEG_INFINITY), 0.0);
        assert_eq!(finite_prometheus_value(1.25), 1.25);
    }

    #[test]
    fn help_text_escapes_backslashes_and_newlines() {
        let mut output = String::new();
        write_prometheus_metric(
            &mut output,
            "test_metric",
            "gauge",
            "slash\\backslash\nline",
            7,
        );

        assert_eq!(
            output,
            "# HELP test_metric slash\\\\backslash\\nline\n# TYPE test_metric gauge\ntest_metric 7\n"
        );
    }
}

#[derive(Debug, Clone, Serialize)]
#[non_exhaustive]
/// Summary of the steps, accepted patches, and prediction-error change from a run.
pub struct RunReport {
    /// Number of steps completed by the run.
    pub steps: u64,
    /// Number of patches accepted during the run.
    pub patches_accepted: u64,
    /// Average prediction error during the early part of the run.
    pub early_avg_err: f64,
    /// Average prediction error at the end of the run.
    pub final_avg_err: f64,
    /// Prediction-error damping factor at the end of the run.
    pub final_damping: f64,
    /// Whether average prediction error fell during the run.
    pub error_decreased: bool,
    /// Actions selected during the latest steps of the run.
    pub last_actions: Vec<String>,
}

/// Offline summary of a `trajectory.jsonl` file (no world re-execution).
#[derive(Debug, Clone, Serialize)]
#[non_exhaustive]
pub struct TrajectoryReplaySummary {
    /// Path of the trajectory file that was read.
    pub path: String,
    /// Number of valid trajectory rows parsed.
    pub rows: usize,
    /// Number of rows that record an accepted patch.
    pub patches: usize,
    /// First average error.
    pub first_avg_err: Option<f64>,
    /// Most recent average error.
    pub last_avg_err: Option<f64>,
    /// Action names paired with their occurrence counts.
    pub action_counts: Vec<(String, usize)>,
    /// Last N step lines (step, action, patched, avg_err) for operator view.
    pub tail: Vec<TrajectoryReplayRow>,
}

#[derive(Debug, Clone, Serialize)]
#[non_exhaustive]
/// One parsed trajectory row with the fields shown in replay summaries.
pub struct TrajectoryReplayRow {
    /// Kernel step number recorded in the row.
    pub step: u64,
    /// Action recorded for the step.
    pub action: String,
    /// Whether the step recorded an accepted patch.
    pub patched: bool,
    /// Average prediction error reported for the step.
    pub avg_err: Option<f64>,
    /// Goal associated with the step, when present in the file.
    pub goal: Option<String>,
    /// L2 arm-selection record, when present in the file.
    pub l2_decision: Option<crate::types::L2DecisionRecord>,
    /// Current L2 gate state.
    pub l2_gate_state: crate::l2::control::L2GateState,
    /// L2 policy learning-rate parameter.
    pub l2_alpha: f64,
    /// Current weights assigned to L2 experts.
    pub l2_expert_weights: BTreeMap<String, f64>,
    /// L2 policy regularization parameter.
    pub l2_beta: f64,
    /// Current Lyapunov stability potential.
    pub l2_lyapunov_potential: f64,
    /// Whether the stability monitor vetoed an L2 change.
    pub l2_lyapunov_veto: bool,
    /// Whether the most recent L2 lookup hit the meta-cache.
    pub l2_meta_cache_hit: bool,
    /// Residual used by the L2 Dayan stability calculation.
    pub l2_dayan_residual: f64,
    /// L2 policy currently applied at the control boundary.
    pub l2_applied_policy: crate::types::L2Policy,
    /// L2 policy proposed but not yet applied.
    pub l2_pending_policy: crate::types::L2Policy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StepJournalStatus {
    Started,
    Dispatching,
    Executed,
    NotExecuted,
    Committed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StepJournalRecord {
    step_id: Uuid,
    goal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    goal_digest: Option<String>,
    attempt: u64,
    status: StepJournalStatus,
}

fn step_goal_digest(goal: &str) -> String {
    crate::safety::crypto::hex_encode(&crate::safety::crypto::sha256(goal.as_bytes()))
}

fn step_journal_goal_matches_record(record: &StepJournalRecord, goal: &str) -> bool {
    match record.goal_digest.as_deref() {
        Some(digest) => digest == step_goal_digest(goal),
        None => record.goal == goal,
    }
}

fn step_journal_records_have_same_goal(
    left: &StepJournalRecord,
    right: &StepJournalRecord,
) -> bool {
    match (left.goal_digest.as_deref(), right.goal_digest.as_deref()) {
        (Some(left_digest), Some(right_digest)) => left_digest == right_digest,
        (Some(left_digest), None) => left_digest == step_goal_digest(&right.goal),
        (None, Some(right_digest)) => step_goal_digest(&left.goal) == right_digest,
        (None, None) => left.goal == right.goal,
    }
}

fn step_journal_path(state_path: &Path, step_id: Uuid) -> PathBuf {
    let parent = state_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = state_path
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_else(|| "state".into());
    parent
        .join(format!("{file_name}.step-journal"))
        .join(format!("{step_id}.jsonl"))
}

#[cfg(any(unix, windows))]
fn step_journal_lock_path(state_path: &Path, step_id: Uuid) -> PathBuf {
    step_journal_path(state_path, step_id).with_extension("lock")
}

fn read_step_journal(state_path: &Path, step_id: Uuid) -> Result<Option<StepJournalRecord>> {
    let path = step_journal_path(state_path, step_id);
    if !path.exists() {
        return Ok(None);
    }
    let data = std::fs::read_to_string(&path).map_err(|error| {
        OmegaError::Persist(format!("step journal read {}: {error}", path.display()))
    })?;
    if data.is_empty() || !data.ends_with('\n') {
        return Err(OmegaError::Persist(format!(
            "step journal {} has an incomplete trailing record",
            path.display()
        )));
    }

    let mut latest: Option<StepJournalRecord> = None;
    for (index, line) in data.lines().enumerate() {
        let record: StepJournalRecord = serde_json::from_str(line).map_err(|error| {
            OmegaError::Persist(format!(
                "malformed step journal {} at line {}: {error}",
                path.display(),
                index + 1
            ))
        })?;
        if let Some(previous) = latest.as_ref() {
            if !step_journal_records_have_same_goal(&record, previous) {
                return Err(OmegaError::Persist(format!(
                    "step journal {} changes the goal for an existing ID",
                    path.display()
                )));
            }
        }
        if record.step_id != step_id {
            return Err(OmegaError::Persist(format!(
                "step journal {} contains a mismatched step ID",
                path.display()
            )));
        }
        let valid_transition = match latest.as_ref() {
            None => record.attempt == 1 && record.status == StepJournalStatus::Started,
            Some(previous) if record.attempt == previous.attempt => matches!(
                (previous.status, record.status),
                (StepJournalStatus::Started, StepJournalStatus::Dispatching)
                    | (StepJournalStatus::Started, StepJournalStatus::NotExecuted)
                    | (StepJournalStatus::Dispatching, StepJournalStatus::Executed)
                    | (
                        StepJournalStatus::Dispatching,
                        StepJournalStatus::NotExecuted
                    )
                    | (StepJournalStatus::Executed, StepJournalStatus::Committed)
            ),
            Some(previous) => {
                record.attempt == previous.attempt.saturating_add(1)
                    && record.status == StepJournalStatus::Started
                    && matches!(
                        previous.status,
                        StepJournalStatus::Started | StepJournalStatus::NotExecuted
                    )
            }
        };
        if !valid_transition {
            return Err(OmegaError::Persist(format!(
                "invalid step journal transition in {} at line {}",
                path.display(),
                index + 1
            )));
        }
        latest = Some(record);
    }
    latest
        .map(Some)
        .ok_or_else(|| OmegaError::Persist(format!("step journal {} is empty", path.display())))
}

fn append_step_journal(
    state_path: &Path,
    record: &StepJournalRecord,
    create_new: bool,
) -> Result<()> {
    let path = step_journal_path(state_path, record.step_id);
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    crate::private_fs::create_dir_all(parent).map_err(|error| {
        OmegaError::Persist(format!(
            "step journal directory {}: {error}",
            parent.display()
        ))
    })?;
    let mut options = crate::private_fs::open_options();
    options.write(true);
    if create_new {
        options.create_new(true);
    } else {
        options.create(true).append(true);
    }
    let mut file = options.open(&path).map_err(|error| {
        OmegaError::Persist(format!("step journal open {}: {error}", path.display()))
    })?;
    let line = serde_json::to_string(record).map_err(|error| {
        OmegaError::Persist(format!("step journal encode {}: {error}", path.display()))
    })?;
    writeln!(file, "{line}").map_err(|error| {
        OmegaError::Persist(format!("step journal write {}: {error}", path.display()))
    })?;
    file.sync_data().map_err(|error| {
        OmegaError::Persist(format!("step journal sync {}: {error}", path.display()))
    })
}

fn fresh_step_id() -> Uuid {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU32 = AtomicU32::new(1);
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    // Process IDs are unavailable on some std targets, including WASI.
    // Combine wall-clock nanoseconds with a process-local sequence instead.
    let suffix = COUNTER.fetch_add(1, Ordering::Relaxed) as u64;
    Uuid::from_u128(((timestamp as u128) << 64) | suffix as u128)
}

fn default_allowed_actions() -> Vec<String> {
    vec![
        "noop".into(),
        "observe".into(),
        "explore".into(),
        "exploit".into(),
        "stabilize".into(),
    ]
}

/// Read and summarize a trajectory.jsonl without running the kernel loop.
pub fn replay_trajectory_file(path: &Path, tail_n: usize) -> Result<TrajectoryReplaySummary> {
    use std::fs;
    if !path.exists() {
        return Err(OmegaError::Persist(format!(
            "trajectory not found: {}",
            path.display()
        )));
    }
    const MAX_TRACE_BYTES: u64 = 64 * 1024 * 1024;
    const MAX_TRACE_LINE_BYTES: usize = 1024 * 1024;
    const MAX_TRACE_ROWS: usize = 1_000_000;
    let mut file = fs::File::open(path).map_err(|e| OmegaError::Persist(e.to_string()))?;
    let mut data = String::new();
    std::io::Read::read_to_string(
        &mut std::io::Read::take(std::io::Read::by_ref(&mut file), MAX_TRACE_BYTES + 1),
        &mut data,
    )
    .map_err(|e| OmegaError::Persist(e.to_string()))?;
    if data.len() as u64 > MAX_TRACE_BYTES {
        return Err(OmegaError::Persist(format!(
            "trajectory replay byte limit exceeded: maximum {MAX_TRACE_BYTES} bytes"
        )));
    }
    let mut rows = 0usize;
    let mut patches = 0usize;
    let mut first_avg_err = None;
    let mut last_avg_err = None;
    let mut actions: BTreeMap<String, usize> = BTreeMap::new();
    let mut tail_buf: Vec<TrajectoryReplayRow> = Vec::new();

    for line in data.lines().filter(|l| !l.trim().is_empty()) {
        if line.len() > MAX_TRACE_LINE_BYTES {
            return Err(OmegaError::Persist(format!(
                "trajectory replay line exceeds {MAX_TRACE_LINE_BYTES} byte limit"
            )));
        }
        if rows >= MAX_TRACE_ROWS {
            return Err(OmegaError::Persist(format!(
                "trajectory replay row count exceeds {MAX_TRACE_ROWS} limit"
            )));
        }
        let v: serde_json::Value =
            serde_json::from_str(line).map_err(|e| OmegaError::Persist(e.to_string()))?;
        rows += 1;
        let step = v.get("step").and_then(|x| x.as_u64()).unwrap_or(0);
        let action = v
            .get("action")
            .and_then(|x| x.as_str())
            .unwrap_or("-")
            .to_string();
        let patched = v.get("patched").and_then(|x| x.as_bool()).unwrap_or(false);
        if patched {
            patches += 1;
        }
        let avg_err = v.get("avg_err").and_then(|x| x.as_f64());
        if first_avg_err.is_none() {
            first_avg_err = avg_err;
        }
        if avg_err.is_some() {
            last_avg_err = avg_err;
        }
        *actions.entry(action.clone()).or_insert(0) += 1;
        let goal = v
            .get("goal")
            .and_then(|x| x.as_str())
            .map(|s| s.to_string());
        tail_buf.push(TrajectoryReplayRow {
            step,
            action,
            patched,
            avg_err,
            goal,
            l2_decision: v
                .get("l2_decision")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok()),
            l2_gate_state: v
                .get("l2_gate_state")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok())
                .unwrap_or_default(),
            l2_alpha: v
                .get("l2_alpha")
                .and_then(|value| value.as_f64())
                .unwrap_or(0.0),
            l2_expert_weights: v
                .get("l2_expert_weights")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok())
                .unwrap_or_default(),
            l2_beta: v
                .get("l2_beta")
                .and_then(|value| value.as_f64())
                .unwrap_or(0.0),
            l2_lyapunov_potential: v
                .get("l2_lyapunov_potential")
                .and_then(|value| value.as_f64())
                .unwrap_or(1.0),
            l2_lyapunov_veto: v
                .get("l2_lyapunov_veto")
                .and_then(|value| value.as_bool())
                .unwrap_or(false),
            l2_meta_cache_hit: v
                .get("l2_meta_cache_hit")
                .and_then(|value| value.as_bool())
                .unwrap_or(false),
            l2_dayan_residual: v
                .get("l2_dayan_residual")
                .and_then(|value| value.as_f64())
                .unwrap_or(0.0),
            l2_applied_policy: v
                .get("l2_applied_policy")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok())
                .unwrap_or_default(),
            l2_pending_policy: v
                .get("l2_pending_policy")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok())
                .unwrap_or_default(),
        });
    }

    let mut action_counts: Vec<_> = actions.into_iter().collect();
    action_counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let tail = if tail_buf.len() > tail_n {
        tail_buf.split_off(tail_buf.len() - tail_n)
    } else {
        tail_buf
    };

    Ok(TrajectoryReplaySummary {
        path: path.display().to_string(),
        rows,
        patches,
        first_avg_err,
        last_avg_err,
        action_counts,
        tail,
    })
}

impl Kernel<MultiModalObserver, ConstrainedDecisionMaker, SandboxedExecutor> {
    /// Creates a new value of this type.
    pub fn new() -> Self {
        Self::with_state_path(DEFAULT_STATE_PATH)
    }

    /// Creates or updates a value with state path.
    pub fn with_state_path(path: impl Into<PathBuf>) -> Self {
        let l0 = L0WorldLayer {
            observer: MultiModalObserver::new(),
            predictor: ModelBasedPredictor,
            decision: ConstrainedDecisionMaker,
            executor: SandboxedExecutor::new(default_allowed_actions()),
            memory: MemoryFacade::new(),
            learner: Learner::default(),
        };
        Self {
            inner: OmegaOrchestrator {
                l0,
                l1: L1CognitiveLayer::new(),
                l2: L2MetaLayer::new(),
                biases: BTreeMap::new(),
                constraints: safety::default_constraints(),
                total_steps: 0,
            },
            state_path: path.into(),
            autosave: true,
            auto_checkpoint_on_patch: true,
            dump_trajectory: true,
            trajectory_max_bytes: DEFAULT_MAX_TRAJECTORY_BYTES,
            redact_user_content: false,
            audit_max_bytes: DEFAULT_MAX_AUDIT_BYTES,
            event_hook: None,
            external_loop_state: None,
            custom_state_store: None,
        }
    }

    /// Construct a Kernel with the standard UCB bandit decision maker.
    pub fn with_bandit_ucb(path: impl Into<PathBuf>) -> BanditKernel {
        let l0 = L0WorldLayer {
            observer: MultiModalObserver::new(),
            predictor: ModelBasedPredictor,
            decision: BanditUcbDecisionMaker::default(),
            executor: SandboxedExecutor::new(default_allowed_actions()),
            memory: MemoryFacade::new(),
            learner: Learner::default(),
        };
        BanditKernel {
            inner: OmegaOrchestrator {
                l0,
                l1: L1CognitiveLayer::new(),
                l2: L2MetaLayer::new(),
                biases: BTreeMap::new(),
                constraints: safety::default_constraints(),
                total_steps: 0,
            },
            state_path: path.into(),
            autosave: true,
            auto_checkpoint_on_patch: true,
            dump_trajectory: true,
            trajectory_max_bytes: DEFAULT_MAX_TRAJECTORY_BYTES,
            redact_user_content: false,
            audit_max_bytes: DEFAULT_MAX_AUDIT_BYTES,
            event_hook: None,
            external_loop_state: None,
            custom_state_store: None,
        }
    }

    /// Performs open for this type.
    pub fn open(path: Option<&str>) -> Result<Self> {
        let path = resolve_state_path(path);
        if path.exists() {
            let mut k = Self::with_state_path(path.clone());
            k.load()?;
            Ok(k)
        } else {
            Ok(Self::with_state_path(path))
        }
    }

    /// Open a kernel backed by a pluggable [`StateStore`] (for example [`crate::persist::MemoryStateStore`]).
    pub fn open_with_store(store: Box<dyn StateStore>) -> Result<Self> {
        let mut kernel = Self::new();
        kernel.dump_trajectory = false;
        kernel.auto_checkpoint_on_patch = false;
        if let Some(snap) = store.load_snapshot()? {
            kernel.apply_snapshot(snap);
        }
        kernel.custom_state_store = Some(store);
        Ok(kernel)
    }

    #[cfg(feature = "toml")]
    /// Creates a value from config path.
    pub fn from_config_path(config_path: impl AsRef<Path>) -> Result<Self> {
        let cfg = config_toml::KernelConfig::load(config_path)?;
        let mut k = Self::with_state_path(cfg.resolved_state_path());
        k.apply_config(&cfg);
        if k.state_path.exists() {
            k.load()?;
        }
        Ok(k)
    }

    /// Performs reset for this type.
    pub fn reset(&mut self) -> Result<()> {
        let path = self.state_path.clone();
        let autosave = self.autosave;
        let auto_ckpt = self.auto_checkpoint_on_patch;
        let dump = self.dump_trajectory;
        let trajectory_max_bytes = self.trajectory_max_bytes;
        let redact = self.redact_user_content;
        let audit_max_bytes = self.audit_max_bytes;
        let hook = self.event_hook.take();
        *self = Self::with_state_path(path);
        self.autosave = autosave;
        self.auto_checkpoint_on_patch = auto_ckpt;
        self.dump_trajectory = dump;
        self.trajectory_max_bytes = trajectory_max_bytes;
        self.redact_user_content = redact;
        self.audit_max_bytes = audit_max_bytes;
        self.event_hook = hook;
        if self.state_path.exists() {
            std::fs::remove_file(&self.state_path)
                .map_err(|e| crate::error::OmegaError::Persist(e.to_string()))?;
        }
        Ok(())
    }
}

impl Default for Kernel<MultiModalObserver, ConstrainedDecisionMaker, SandboxedExecutor> {
    fn default() -> Self {
        Self::new()
    }
}

impl<O, D, E> Kernel<O, D, E>
where
    O: Observer,
    D: crate::l0::decision::DecisionMaker,
    E: Executor,
{
    /// Creates or updates a value with adapters.
    pub fn with_adapters(observer: O, executor: E, decision: D) -> Self {
        Self::with_adapters_and_path(observer, executor, decision, DEFAULT_STATE_PATH)
    }

    /// Creates or updates a value with adapters and path.
    pub fn with_adapters_and_path(
        observer: O,
        executor: E,
        decision: D,
        path: impl Into<PathBuf>,
    ) -> Self {
        let l0 = L0WorldLayer {
            observer,
            predictor: ModelBasedPredictor,
            decision,
            executor,
            memory: MemoryFacade::new(),
            learner: Learner::default(),
        };
        Self {
            inner: OmegaOrchestrator {
                l0,
                l1: L1CognitiveLayer::new(),
                l2: L2MetaLayer::new(),
                biases: BTreeMap::new(),
                constraints: safety::default_constraints(),
                total_steps: 0,
            },
            state_path: path.into(),
            autosave: true,
            auto_checkpoint_on_patch: true,
            dump_trajectory: true,
            trajectory_max_bytes: DEFAULT_MAX_TRAJECTORY_BYTES,
            redact_user_content: false,
            audit_max_bytes: DEFAULT_MAX_AUDIT_BYTES,
            event_hook: None,
            external_loop_state: None,
            custom_state_store: None,
        }
    }

    /// Performs apply config for this type.
    pub fn apply_config(&mut self, cfg: &KernelConfig) {
        if let Some(ref p) = cfg.state_path {
            self.state_path = PathBuf::from(p);
        }
        self.autosave = cfg.autosave;
        self.auto_checkpoint_on_patch = cfg.auto_checkpoint_on_patch;
        self.dump_trajectory = cfg.dump_trajectory;
        self.redact_user_content = cfg.privacy.redact_user_content;
        self.inner.l0.decision.set_bandit_config(cfg.bandit.clone());
        self.inner.l1.reflector.error_threshold = cfg.error_threshold;
        self.inner.l1.reflector.min_steps_between_patches = cfg.min_steps_between_patches;
        self.inner.l1.self_modify_enabled = cfg.self_modify_enabled;
        self.inner.l1.shadow_mode = cfg.l1_shadow_mode;
        cfg.l2.apply_to(&mut self.inner.l2);
        self.inner
            .l0
            .decision
            .set_l2_policy(self.inner.l2.pending_policy.effective());
        self.inner
            .constraints
            .insert("max_risk".into(), cfg.max_risk);
    }

    /// Register an in-process event hook (fires after audit append).
    pub fn set_event_hook(&mut self, hook: impl FnMut(&AuditEvent) + Send + 'static) {
        self.event_hook = Some(Box::new(hook));
    }

    /// Remove the in-process event hook.
    pub fn clear_event_hook(&mut self) {
        self.event_hook = None;
    }

    /// Set the maximum trajectory JSONL file size in bytes for future records.
    ///
    /// The default is [`DEFAULT_MAX_TRAJECTORY_BYTES`]. A zero limit rejects all
    /// records; use `u64::MAX` for an effectively unlimited file. Existing
    /// history is never truncated or rotated, and remains available for replay.
    pub fn set_trajectory_max_bytes(&mut self, max_bytes: u64) {
        self.trajectory_max_bytes = max_bytes;
    }

    /// Get the maximum trajectory JSONL file size in bytes for future records.
    pub fn trajectory_max_bytes(&self) -> u64 {
        self.trajectory_max_bytes
    }

    /// Set the maximum audit JSONL file size in bytes for future events.
    ///
    /// The default is [`DEFAULT_MAX_AUDIT_BYTES`]. A zero limit rejects all
    /// records; use `u64::MAX` for an effectively unlimited file. Existing
    /// audit history is never truncated or rotated.
    pub fn set_audit_max_bytes(&mut self, max_bytes: u64) {
        self.audit_max_bytes = max_bytes;
    }

    /// Enable or disable L2 interventions while keeping metric evaluation
    /// available. Primarily useful for controlled baseline comparisons.
    pub fn set_l2_enabled(&mut self, enabled: bool) {
        self.inner.l2.enabled = enabled;
        if !enabled {
            self.inner.l2.in_fixed_point = false;
            self.inner.l2.dwell_steps = 0;
            self.inner.l2.controller.gate_state = crate::l2::control::L2GateState::Dormant;
            self.inner.l2.controller.retire_requested = false;
            self.inner.l2.controller.trust.alpha = 0.0;
            self.inner.l2.pending_policy = crate::types::L2Policy::default();
            self.inner.l2.applied_policy = crate::types::L2Policy::default();
            self.inner
                .l0
                .decision
                .set_l2_policy(crate::types::L2Policy::default());
        }
    }

    /// Whether L1 may apply self-modifying patches.
    pub fn l1_self_modify_enabled(&self) -> bool {
        self.inner.l1.self_modify_enabled
    }

    /// Enable or disable L1 self-modification without exposing the mutable
    /// orchestrator or bypassing the Kernel lifecycle.
    pub fn set_l1_self_modify_enabled(&mut self, enabled: bool) {
        self.inner.l1.self_modify_enabled = enabled;
    }

    /// Feed back the short-term consequence of the latest L2 modulation.
    pub fn observe_l2_consequence(&mut self, reward_delta: f64, error_delta: f64, risk_delta: f64) {
        self.inner
            .l2
            .observe_consequence(reward_delta, error_delta, risk_delta);
        self.inner.l2.last_reward = (reward_delta + 0.5).clamp(0.0, 1.0);
        if reward_delta < -0.15 {
            self.inner.l2.controller.trust.alpha = 0.0;
            self.inner.l2.controller.trust.cooldown_remaining =
                self.inner.l2.controller.trust.cooldown_steps.max(2);
        }
        if self.inner.l2.applied_policy.committed
            || reward_delta < -0.15
            || self.inner.l2.controller.retire_requested
        {
            self.inner.l2.pending_policy = crate::types::L2Policy::default();
            self.inner
                .l0
                .decision
                .set_l2_policy(crate::types::L2Policy::default());
            self.inner.l2.controller.finish_cycle();
        }
        if let Some(effect) = self.inner.l2.take_rollback_effect() {
            self.inner.l0.memory.cognitive_effect = effect;
            self.inner.l0.decision.request_safety_override();
        }
    }

    /// Settle the previously applied policy once. The task calls this after
    /// external reward and L1 rollback are known, before the next L0 decision.
    /// A policy produced by the current L2 step remains pending for next step.
    pub fn observe_l2_feedback(
        &mut self,
        reward: f64,
        error: f64,
        rollback: bool,
        consequence: f64,
        kl_policy: [f64; 2],
    ) {
        self.inner.l2.pending_l1_rollback |= rollback;
        self.inner.l2.last_reward = reward.clamp(0.0, 1.0);
        self.inner.l2.controller.observe(
            crate::l2::control::ControlFeedback {
                error,
                reward,
                rollback,
                consequence,
                kl_policy,
            },
            self.inner.l2.applied_policy,
        );
        if rollback || reward < 0.35 {
            self.inner.l2.pending_policy = crate::types::L2Policy::default();
            self.inner
                .l0
                .decision
                .set_l2_policy(crate::types::L2Policy::default());
            self.inner.l2.controller.retire_requested = true;
        }
        // A recovery request can be raised by either resident feedback or a
        // harmful external consequence. Do not require a committed policy:
        // KEEP_L0/dormant recovery must also be able to finish its cycle.
        if self.inner.l2.controller.feedback_settled && self.inner.l2.controller.retire_requested {
            self.inner.l2.pending_policy = crate::types::L2Policy::default();
            self.inner
                .l0
                .decision
                .set_l2_policy(crate::types::L2Policy::default());
            self.inner.l2.controller.finish_cycle();
        }
    }

    /// Apply L1 RuleEffect rollback independently of L2's own safety rollback.
    /// Returns whether an actual previous effect was restored.
    pub fn observe_l1_consequence(&mut self, error_delta: f64) -> bool {
        if !self.inner.l1.observe_consequence(error_delta) {
            return false;
        }
        if let Some(effect) = self.inner.l1.take_rollback_effect() {
            self.inner.l0.memory.cognitive_effect = effect;
            self.inner.l2.pending_l1_rollback = true;
            return true;
        }
        false
    }

    fn emit_event(&mut self, event: &AuditEvent) {
        if let Some(hook) = self.event_hook.as_mut() {
            hook(event);
        }
    }

    /// Append an audit event, then fire the hook only on a successful append.
    ///
    /// Persistence contract (fail-closed): a failure to durably record the event
    /// is returned to the caller so that a step cannot report success while the
    /// audit trail silently drops the transition. The in-process hook fires only
    /// after the append has actually succeeded.
    fn append_event(&mut self, event: AuditEvent) -> Result<()> {
        self.audit().append_with_privacy_and_max_bytes(
            event.clone(),
            self.redact_user_content,
            self.audit_max_bytes,
        )?;
        self.emit_event(&event);
        Ok(())
    }

    /// Operator nudge: set a strategy weight (0.1–10). Returns false if unknown.
    pub fn set_strategy_weight(&mut self, name: &str, weight: f64) -> bool {
        self.inner.l0.memory.strategy.set_weight(name, weight)
    }

    fn audit(&self) -> AuditLog {
        AuditLog::beside_state(&self.state_path)
    }

    fn checkpoints(&self) -> CheckpointStore {
        CheckpointStore::beside_state(&self.state_path)
    }

    fn trajectory_path(&self) -> PathBuf {
        let mut p = self.state_path.clone();
        p.set_file_name("trajectory.jsonl");
        p
    }

    /// Performs replay trajectory for this type.
    pub fn replay_trajectory(&self, tail_n: usize) -> Result<TrajectoryReplaySummary> {
        replay_trajectory_file(&self.trajectory_path(), tail_n)
    }

    fn append_trajectory(&self, goal: &str, result: &StepResult) -> Result<()> {
        if !self.dump_trajectory {
            return Ok(());
        }
        let path = self.trajectory_path();
        let persisted_goal = if self.redact_user_content {
            "[REDACTED]"
        } else {
            goal
        };
        let rec = serde_json::json!({
            "ts": crate::now_utc_string(),
            "step": self.inner.total_steps,
            "goal": persisted_goal,
            "action": result.trajectory.actions.first().map(|a| a.name.clone()),
            "prediction_errors": result.trajectory.prediction_errors,
            "patched": result.l1.patched,
            "patch_reason": result.l1.reason,
            "effect_damping": result.l1.effect_damping,
            "l2_in_fp": result.l2.in_fixed_point,
            "l2_align": result.l2.alignment_score,
            "l2_candidate_alignment": result.l2.candidate_alignment_score,
            "l2_dwell_steps": result.l2.dwell_steps,
            "l2_candidate_score": result.l2.candidate_score,
            "l2_modulation_proposed": result.l2.modulation_proposed,
            "l2_modulation_committed": result.l2.modulation_committed,
            "l2_modulation_gain": result.l2.modulation_gain,
            "l2_score_breakdown": result.l2.score_breakdown,
            "l2_decision": result.l2.decision,
            "l2_gate_state": result.l2.gate_state,
            "l2_alpha": result.l2.alpha,
            "l2_expert_weights": result.l2.expert_weights,
            "l2_beta": result.l2.beta,
            "l2_lyapunov_potential": result.l2.lyapunov_potential,
            "l2_lyapunov_veto": result.l2.lyapunov_veto,
            "l2_meta_cache_hit": result.l2.meta_cache_hit,
            "l2_rejection_reason": result.l2.rejection_reason,
            "l2_applied_policy": result.l2.applied_policy.effective(),
            "l2_pending_policy": self.inner.l2.pending_policy.effective(),
            "l2_selected_expert": result.l2.selected_expert,
            "l2_dayan_residual": result.l2.dayan_residual,
            "avg_err": self.inner.l0.memory.cas.avg_prediction_error,
            "self_modify_enabled": self.inner.l1.self_modify_enabled,
        });
        append_trajectory_record(&path, &rec, self.trajectory_max_bytes)
    }

    /// Run a step with a generated ID. Call [`Self::step_with_id`] with a
    /// caller-stable ID when a request may be retried after an error or timeout.
    pub fn step(&mut self, goal: &str) -> Result<StepResult> {
        self.step_with_id(fresh_step_id(), goal)
    }

    /// Run one step under a caller-supplied stable ID.
    ///
    /// The ID and goal are written to a durable sidecar journal before any
    /// executor call. Reusing the same ID and goal never replays a committed or
    /// possibly-dispatched action. A duplicate committed ID returns
    /// [`OmegaError::StepAlreadyCommitted`]; an incomplete or uncertain attempt
    /// returns a distinct error so callers can reconcile external effects.
    /// On Unix and Windows, concurrent calls using the same ID and state path
    /// are serialized across processes; a competing caller is blocked before
    /// executor dispatch.
    pub fn step_with_id(&mut self, step_id: Uuid, goal: &str) -> Result<StepResult> {
        self.step_with_id_inner(step_id, goal, || Ok(()))
    }

    fn step_with_id_inner(
        &mut self,
        step_id: Uuid,
        goal: &str,
        mut before_dispatch: impl FnMut() -> Result<()>,
    ) -> Result<StepResult> {
        let span = tracing::info_span!(
            "kernel.step",
            step_id = %step_id,
            kernel_step = self.inner.total_steps.saturating_add(1),
            user_content_redacted = self.redact_user_content
        );
        let _entered = span.enter();
        // Hold the per-ID lock through the final journal transition. A retry
        // must not make a read/append decision concurrently with another caller.
        #[cfg(any(unix, windows))]
        let _step_lock = {
            let lock_path = step_journal_lock_path(&self.state_path, step_id);
            if let Some(parent) = lock_path.parent() {
                crate::private_fs::create_dir_all(parent).map_err(|error| {
                    OmegaError::Persist(format!(
                        "step journal directory {}: {error}",
                        parent.display()
                    ))
                })?;
            }
            crate::safety::StorageLock::acquire(lock_path)?
        };
        #[cfg(not(any(unix, windows)))]
        let _step_lock = ();
        let previous = read_step_journal(&self.state_path, step_id).map_err(|error| {
            OmegaError::StepExecutionOutcomeUnknown {
                step_id,
                reason: format!("the step journal cannot be read: {error}"),
            }
        })?;
        let journal_goal = if self.redact_user_content {
            "[REDACTED]".to_owned()
        } else {
            goal.to_owned()
        };
        let journal_goal_digest = self.redact_user_content.then(|| step_goal_digest(goal));
        let record_for_status = |attempt, status| StepJournalRecord {
            step_id,
            goal: journal_goal.clone(),
            goal_digest: journal_goal_digest.clone(),
            attempt,
            status,
        };
        let attempt = if let Some(record) = previous.as_ref() {
            if !step_journal_goal_matches_record(record, goal) {
                return Err(OmegaError::StepIdConflict { step_id });
            }
            match record.status {
                StepJournalStatus::Committed => {
                    return Err(OmegaError::StepAlreadyCommitted { step_id });
                }
                StepJournalStatus::Executed => {
                    return Err(OmegaError::StepCommitIncomplete {
                        step_id,
                        stage:
                            "executor completed, but the prior attempt has no durable commit marker"
                                .into(),
                    });
                }
                StepJournalStatus::Dispatching => {
                    return Err(OmegaError::StepExecutionOutcomeUnknown {
                        step_id,
                        reason: "a durable executor-dispatch marker exists without a successful return marker"
                            .into(),
                    });
                }
                StepJournalStatus::Started | StepJournalStatus::NotExecuted => {
                    record.attempt.saturating_add(1)
                }
            }
        } else {
            1
        };

        let rollback_snapshot = self.snapshot();
        let checkpoint_snapshot = self
            .auto_checkpoint_on_patch
            .then(|| rollback_snapshot.clone());
        let state_path = self.state_path.clone();
        let started = record_for_status(attempt, StepJournalStatus::Started);
        if let Err(error) = append_step_journal(&state_path, &started, previous.is_none()) {
            return Err(OmegaError::StepNotExecuted {
                step_id,
                reason: error.to_string(),
            });
        }

        let mut executor_dispatched = false;
        let mut executor_returned_ok = false;
        let run_result = self.inner.run_once_with_executor_hooks(
            goal,
            || {
                before_dispatch()?;
                let record = record_for_status(attempt, StepJournalStatus::Dispatching);
                append_step_journal(&state_path, &record, false)?;
                executor_dispatched = true;
                Ok(())
            },
            || {
                // Set this before writing the marker: even a journal-sync error
                // happens after the executor has returned success.
                executor_returned_ok = true;
                let record = record_for_status(attempt, StepJournalStatus::Executed);
                append_step_journal(&state_path, &record, false)
            },
        );

        let result = match run_result {
            Ok(result) => result,
            Err(error) if executor_returned_ok => {
                return Err(OmegaError::StepCommitIncomplete {
                    step_id,
                    stage: format!(
                        "executor returned successfully but later step processing failed: {error}"
                    ),
                });
            }
            Err(error) if executor_dispatched => {
                return Err(OmegaError::StepExecutionOutcomeUnknown {
                    step_id,
                    reason: format!("executor was invoked but did not confirm success: {error}"),
                });
            }
            Err(error) => {
                self.apply_snapshot(rollback_snapshot);
                let not_executed = record_for_status(attempt, StepJournalStatus::NotExecuted);
                let reason = match append_step_journal(&state_path, &not_executed, false) {
                    Ok(()) => error.to_string(),
                    Err(journal_error) => format!(
                        "{error}; could not persist the safe-to-retry marker: {journal_error}"
                    ),
                };
                return Err(OmegaError::StepNotExecuted { step_id, reason });
            }
        };

        if !executor_returned_ok {
            return Err(OmegaError::StepExecutionOutcomeUnknown {
                step_id,
                reason: "the step pipeline completed without an executor success marker".into(),
            });
        }
        if let Err(error) = self.commit_step_records(goal, &result, checkpoint_snapshot) {
            return Err(OmegaError::StepCommitIncomplete {
                step_id,
                stage: error.to_string(),
            });
        }
        let committed = record_for_status(attempt, StepJournalStatus::Committed);
        if let Err(error) = append_step_journal(&state_path, &committed, false) {
            return Err(OmegaError::StepCommitIncomplete {
                step_id,
                stage: format!("final journal commit marker: {error}"),
            });
        }
        Ok(result)
    }

    fn commit_step_records(
        &mut self,
        goal: &str,
        result: &StepResult,
        pre_snap: Option<KernelSnapshot>,
    ) -> Result<()> {
        let action = result
            .trajectory
            .actions
            .first()
            .map(|a| a.name.clone())
            .unwrap_or_else(|| "-".into());
        let avg_err = self.inner.l0.memory.cas.avg_prediction_error;
        let damping = self.inner.l0.memory.cognitive_effect.error_damping;
        self.append_event(AuditEvent::Step {
            step: self.inner.total_steps,
            goal: goal.into(),
            action,
            avg_err,
            damping,
        })?;

        // Emit L2 fixed-point regime changes for observability.
        if result.l2.entered_fixed_point {
            self.append_event(AuditEvent::FixedPointEntered {
                step: self.inner.total_steps,
                alignment_score: result.l2.alignment_score,
            })?;
        }
        if result.l2.exited_fixed_point {
            self.append_event(AuditEvent::FixedPointExited {
                step: self.inner.total_steps,
                alignment_score: result.l2.alignment_score,
                dwell_steps: self.inner.l2.dwell_steps,
            })?;
        }
        if result.l2.modulation_proposed {
            self.append_event(AuditEvent::L2ModulationProposed {
                step: self.inner.total_steps,
                score: result.l2.candidate_score,
            })?;
        }
        if result.l2.modulation_committed {
            self.append_event(AuditEvent::L2ModulationCommitted {
                step: self.inner.total_steps,
                score: result.l2.candidate_score,
                gain: result.l2.modulation_gain,
            })?;
        }

        self.append_trajectory(goal, result)?;
        if result.l1.patched {
            if let Some(d) = result.l1.effect_damping {
                // Best-effort pre-patch checkpoint. A failure to save the optional
                // rollback snapshot must NOT suppress the primary PatchAccepted
                // event: the patch was really accepted and that fact is what the
                // audit trail must record. Checkpoint failure is propagated only
                // if its own audit event also fails.
                if let Some(snap) = pre_snap {
                    if let Ok(meta) = self.checkpoints().save_with_privacy(
                        "pre-patch",
                        self.inner.total_steps.saturating_sub(1),
                        snap.cas_avg_prediction_error,
                        snap.cognitive_effect.error_damping,
                        &snap,
                        self.redact_user_content,
                    ) {
                        self.append_event(AuditEvent::Checkpoint {
                            checkpoint_id: meta.id,
                            step: meta.step,
                            label: meta.label,
                        })?;
                    }
                }
                self.append_event(AuditEvent::PatchAccepted {
                    step: self.inner.total_steps,
                    patch_id: result.l1.patch_id.unwrap_or_else(Uuid::nil),
                    damping: d,
                    description: "cognitive_rules".into(),
                })?;
            }
        } else if result.l1.safety_degraded {
            self.append_event(AuditEvent::PatchRejected {
                step: self.inner.total_steps,
                reason: result
                    .l1
                    .reason
                    .clone()
                    .unwrap_or_else(|| "patch rejected".into()),
            })?;
        }
        if self.autosave {
            self.save()?;
        }
        Ok(())
    }

    /// Runs run and returns its result.
    pub fn run(&mut self, goal: &str, steps: u32) -> Result<RunReport> {
        let mut patches = 0u64;
        let mut actions = Vec::new();
        let mut early = 0.0;
        for i in 0..steps {
            let r = self.step(goal)?;
            if i == 0 {
                early = self.inner.l0.memory.cas.avg_prediction_error;
            }
            if r.l1.patched {
                patches += 1;
            }
            if let Some(a) = r.trajectory.actions.first() {
                actions.push(a.name.clone());
            }
        }
        let final_err = self.inner.l0.memory.cas.avg_prediction_error;
        Ok(RunReport {
            steps: steps as u64,
            patches_accepted: patches,
            early_avg_err: early,
            final_avg_err: final_err,
            final_damping: self.inner.l0.memory.cognitive_effect.error_damping,
            error_decreased: final_err < early,
            last_actions: actions,
        })
    }

    /// Performs status for this type.
    pub fn status(&self) -> KernelStatus {
        let cases = self.inner.l0.memory.case.retrieve("", 10_000).len();
        let strategies = self.inner.l0.memory.strategy.retrieve("", 10_000).len();
        let checkpoint_count = self.checkpoints().list().map(|v| v.len()).unwrap_or(0);
        let effect = &self.inner.l0.memory.cognitive_effect;
        let max_risk = self
            .inner
            .constraints
            .get("max_risk")
            .copied()
            .unwrap_or(0.65);
        KernelStatus {
            schema_version: CURRENT_SCHEMA_VERSION,
            total_steps: self.inner.total_steps,
            avg_prediction_error: self.inner.l0.memory.cas.avg_prediction_error,
            adaptation_score: self.inner.l0.memory.cas.adaptation_score,
            error_damping: effect.error_damping,
            explore_bonus: effect.explore_bonus,
            risk_tolerance: effect.risk_tolerance,
            active_modules: self.inner.l1.store.active.len(),
            strategy_count: strategies,
            case_count: cases,
            state_path: self.state_path.display().to_string(),
            checkpoint_count,
            in_fixed_point: self.inner.l2.in_fixed_point,
            dwell_steps: self.inner.l2.dwell_steps,
            last_alignment_score: self.inner.l2.last_alignment_score,
            max_risk,
            self_modify_enabled: self.inner.l1.self_modify_enabled,
            l2_enabled: self.inner.l2.enabled,
            l2_commit_cooldown: self.inner.l2.commit_cooldown_remaining,
            last_l2_consequence_score: self.inner.l2.last_consequence_score,
            l2_defensive_mode: self.inner.l2.defensive_mode,
            l2_negative_consequence_streak: self.inner.l2.negative_consequence_streak,
            last_l2_decision: self.inner.l0.decision.l2_decision(),
            l2_gate_state: self.inner.l2.controller.gate_state,
            l2_alpha: self.inner.l2.controller.trust.alpha,
            l2_expert_weights: self.inner.l2.controller.expert_weights(),
            l2_beta: self.inner.l2.controller.beta(),
            l2_lyapunov_potential: self.inner.l2.controller.residual.powi(2),
            l2_lyapunov_veto: self.inner.l2.controller.certificate.lyapunov_veto,
            l2_meta_cache_hit: self.inner.l2.controller.meta_cache_hit,
            l2_dayan_residual: self.inner.l2.controller.residual,
            l2_applied_policy: self.inner.l2.applied_policy.effective(),
            l2_pending_policy: self.inner.l2.pending_policy.effective(),
            l2_meta_cache_entries: self.inner.l2.controller.cache.entries.len(),
            l2_last_rejection_reason: self.inner.l2.last_rejection_reason.clone(),
        }
    }

    /// Returns a read-only in-memory metrics snapshot for external exporters.
    ///
    /// Unlike [`Self::status`], this method does not query case memory through
    /// its sampling API and does not inspect checkpoint files. It therefore
    /// does not advance the case-memory sampling sequence or perform I/O.
    pub fn metrics_snapshot(&self) -> KernelMetricsSnapshot {
        let memory = &self.inner.l0.memory;
        let effect = &memory.cognitive_effect;
        KernelMetricsSnapshot {
            steps_total: self.inner.total_steps,
            cases_in_memory: memory.case.len(),
            case_memory_capacity: memory.case.capacity(),
            strategies_in_memory: memory.strategy.stats(0).strategy_count,
            active_modules: self.inner.l1.store.active.len(),
            retained_patch_history: self.inner.l1.store.history.len(),
            average_prediction_error: memory.cas.avg_prediction_error,
            adaptation_score: memory.cas.adaptation_score,
            error_damping: effect.error_damping,
            explore_bonus: effect.explore_bonus,
            risk_tolerance: effect.risk_tolerance,
            max_risk: self
                .inner
                .constraints
                .get("max_risk")
                .copied()
                .unwrap_or(0.65),
            self_modify_enabled: self.inner.l1.self_modify_enabled,
            l2_enabled: self.inner.l2.enabled,
            l2_in_fixed_point: self.inner.l2.in_fixed_point,
            l2_defensive_mode: self.inner.l2.defensive_mode,
            l2_gate_state: self.inner.l2.controller.gate_state,
            l2_dwell_steps: self.inner.l2.dwell_steps,
            l2_alignment_score: self.inner.l2.last_alignment_score,
            l2_alpha: self.inner.l2.controller.trust.alpha,
            l2_beta: self.inner.l2.controller.beta(),
            l2_lyapunov_potential: self.inner.l2.controller.residual.powi(2),
            l2_dayan_residual: self.inner.l2.controller.residual,
            l2_lyapunov_veto: self.inner.l2.controller.certificate.lyapunov_veto,
            l2_meta_cache_hit: self.inner.l2.controller.meta_cache_hit,
            l2_meta_cache_entries: self.inner.l2.controller.cache.entries.len(),
            l2_commit_cooldown_remaining: self.inner.l2.commit_cooldown_remaining,
            l2_negative_consequence_streak: self.inner.l2.negative_consequence_streak,
            l2_last_consequence_score: self.inner.l2.last_consequence_score,
        }
    }

    /// Performs snapshot for this type.
    pub fn snapshot(&self) -> KernelSnapshot {
        let mut snapshot = self.snapshot_base();
        snapshot.bandit_ucb = self.inner.l0.decision.bandit_snapshot();
        snapshot
    }

    fn snapshot_base(&self) -> KernelSnapshot {
        let (cases, cap) = self.inner.l0.memory.case.snapshot();
        let (active, history) = self.inner.l1.store.snapshot();
        KernelSnapshot {
            version: CURRENT_SCHEMA_VERSION,
            total_steps: self.inner.total_steps,
            biases: self.inner.biases.clone(),
            constraints: self.inner.constraints.clone(),
            cas_total_steps: self.inner.l0.memory.cas.total_steps,
            cas_avg_prediction_error: self.inner.l0.memory.cas.avg_prediction_error,
            cas_adaptation_score: self.inner.l0.memory.cas.adaptation_score,
            cognitive_effect: self.inner.l0.memory.cognitive_effect.clone(),
            cases,
            case_capacity: cap,
            strategies: self.inner.l0.memory.strategy.snapshot(),
            active_modules: active,
            patch_history: history,
            l2_enabled: self.inner.l2.enabled,
            l2_in_fixed_point: self.inner.l2.in_fixed_point,
            l2_dwell_steps: self.inner.l2.dwell_steps,
            l2_last_alignment_score: self.inner.l2.last_alignment_score,
            l2_commit_threshold: self.inner.l2.commit_threshold,
            l2_commit_cooldown_steps: self.inner.l2.commit_cooldown_steps,
            l2_commit_cooldown_remaining: self.inner.l2.commit_cooldown_remaining,
            l2_last_consequence_score: self.inner.l2.last_consequence_score,
            l2_defensive_mode: self.inner.l2.defensive_mode,
            l2_negative_consequence_streak: self.inner.l2.negative_consequence_streak,
            l2_stable_consequence_steps: self.inner.l2.stable_consequence_steps,
            l2_reward_change_score: self.inner.l2.reward_change_score,
            l2_error_change_score: self.inner.l2.error_change_score,
            l2_awaiting_consequence: self.inner.l2.awaiting_consequence,
            l2_negative_reward_streak: self.inner.l2.negative_reward_streak,
            l2_negative_reward_required: self.inner.l2.negative_reward_required,
            l2_detector_history: self.inner.l2.detector.history.clone(),
            l2_detector_window: self.inner.l2.detector.window,
            l2_detector_pred_threshold: self.inner.l2.detector.pred_threshold,
            l2_detector_self_ref_threshold: self.inner.l2.detector.self_ref_threshold,
            l2_detector_cooldown_steps: self.inner.l2.detector.cooldown_steps,
            l2_detector_cooldown_remaining: self.inner.l2.detector.cooldown_remaining,
            self_modify_enabled: self.inner.l1.self_modify_enabled,
            steps_since_last_patch: self.inner.l1.steps_since_last_patch,
            l2_rollback_effect: self.inner.l2.rollback_effect.clone(),
            last_l2_decision: self.inner.l0.decision.l2_decision(),
            bandit_ucb: None,
            bandit_config: crate::types::BanditConfig::default(),
            l1_previous_effect: self.inner.l1.previous_effect.clone(),
            l1_pending_rollback: self.inner.l1.pending_rollback,
            l2_controller: self.inner.l2.controller.clone(),
            l2_pending_policy: self.inner.l2.pending_policy.effective(),
            l2_applied_policy: self.inner.l2.applied_policy.effective(),
            l2_pending_l1_rollback: self.inner.l2.pending_l1_rollback,
            l2_last_reward: self.inner.l2.last_reward,
            case_sample_counter: self.inner.l0.memory.case.sample_counter(),
            external_loop: self.external_loop_state.clone(),
        }
    }

    /// Performs apply snapshot for this type.
    pub fn apply_snapshot(&mut self, mut snap: KernelSnapshot) {
        let bandit_ucb = snap.bandit_ucb.take();
        self.apply_snapshot_base(snap);
        if let Some(bandit) = bandit_ucb {
            self.inner.l0.decision.restore_bandit_snapshot(bandit);
        }
    }

    fn apply_snapshot_base(&mut self, snap: KernelSnapshot) {
        self.inner.total_steps = snap.total_steps;
        self.inner.biases = snap.biases;
        self.inner.constraints = snap.constraints;
        self.inner.l0.memory.cas.total_steps = snap.cas_total_steps;
        self.inner.l0.memory.cas.avg_prediction_error = snap.cas_avg_prediction_error;
        self.inner.l0.memory.cas.adaptation_score = snap.cas_adaptation_score;
        self.inner.l0.memory.cognitive_effect = snap.cognitive_effect;
        self.inner.l0.memory.case = crate::memory::case::CaseMemory::restore_with_sample_counter(
            snap.cases,
            snap.case_capacity,
            snap.case_sample_counter,
        );
        self.inner.l0.memory.strategy =
            crate::memory::strategy::StrategyMemory::restore(snap.strategies);
        self.inner.l1.store =
            crate::l1::store::VersionedStore::restore(snap.active_modules, snap.patch_history);
        self.inner.l2.enabled = snap.l2_enabled;
        self.inner.l2.in_fixed_point = snap.l2_in_fixed_point;
        self.inner.l2.dwell_steps = snap.l2_dwell_steps;
        self.inner.l2.last_alignment_score = snap.l2_last_alignment_score;
        self.inner.l2.commit_threshold = snap.l2_commit_threshold;
        self.inner.l2.commit_cooldown_steps = snap.l2_commit_cooldown_steps;
        self.inner.l2.commit_cooldown_remaining = snap.l2_commit_cooldown_remaining;
        self.inner.l2.last_consequence_score = snap.l2_last_consequence_score;
        self.inner.l2.defensive_mode = snap.l2_defensive_mode;
        self.inner.l2.negative_consequence_streak = snap.l2_negative_consequence_streak;
        self.inner.l2.stable_consequence_steps = snap.l2_stable_consequence_steps;
        self.inner.l2.reward_change_score = snap.l2_reward_change_score;
        self.inner.l2.error_change_score = snap.l2_error_change_score;
        self.inner.l2.awaiting_consequence = snap.l2_awaiting_consequence;
        self.inner.l2.negative_reward_streak = snap.l2_negative_reward_streak;
        self.inner.l2.negative_reward_required = snap.l2_negative_reward_required;
        self.inner.l2.detector.history = snap.l2_detector_history;
        self.inner.l2.detector.window = snap.l2_detector_window.max(1);
        self.inner.l2.detector.pred_threshold = snap.l2_detector_pred_threshold;
        self.inner.l2.detector.self_ref_threshold = snap.l2_detector_self_ref_threshold;
        self.inner.l2.detector.cooldown_steps = snap.l2_detector_cooldown_steps;
        self.inner.l2.detector.cooldown_remaining = snap.l2_detector_cooldown_remaining;
        self.inner.l1.self_modify_enabled = snap.self_modify_enabled;
        self.inner.l1.steps_since_last_patch = snap.steps_since_last_patch;
        self.inner.l2.rollback_effect = snap.l2_rollback_effect;
        self.inner.l1.previous_effect = snap.l1_previous_effect;
        self.inner.l1.pending_rollback = snap.l1_pending_rollback;
        self.inner.l2.controller = snap.l2_controller;
        self.inner.l2.controller.gate_state = if self.inner.l2.enabled {
            self.inner.l2.controller.gate_state
        } else {
            crate::l2::control::L2GateState::Dormant
        };
        if !self.inner.l2.enabled {
            self.inner.l2.controller.trust.alpha = 0.0;
        }
        self.inner.l2.pending_policy = if self.inner.l2.enabled {
            snap.l2_pending_policy.effective()
        } else {
            crate::types::L2Policy::default()
        };
        self.inner.l2.applied_policy = if self.inner.l2.enabled {
            snap.l2_applied_policy.effective()
        } else {
            crate::types::L2Policy::default()
        };
        // Restore starts a fresh action cycle. The previous applied policy is
        // retained for audit/replay, but must not be paired with the restored
        // controller's partially settled feedback state.
        self.inner.l2.controller.feedback_settled = false;
        self.inner.l2.controller.retire_requested = false;
        self.inner.l2.controller.surprise_started = false;
        self.inner.l2.pending_l1_rollback = snap.l2_pending_l1_rollback;
        self.inner.l2.last_reward = snap.l2_last_reward;
        self.inner
            .l0
            .decision
            .set_l2_policy(crate::types::L2Policy::default());
        self.inner.l0.decision.set_bandit_config(snap.bandit_config);
        // A snapshot's pending policy still needs its explicit execution handoff
        // in `run_once`; restoring it directly here would bypass that audit step.
        if let Some(decision) = snap.last_l2_decision {
            self.inner.l0.decision.restore_l2_decision(decision);
        }
        self.external_loop_state = snap.external_loop;
    }

    /// Performs snapshot JSON for this type.
    pub fn snapshot_json(&self) -> Result<String> {
        self.persistence_snapshot().to_json()
    }

    /// Performs apply snapshot JSON for this type.
    pub fn apply_snapshot_json(&mut self, json: &str) -> Result<()> {
        let snapshot = KernelSnapshot::from_json(json)?;
        self.apply_snapshot(snapshot);
        Ok(())
    }

    /// Sets state store.
    pub fn set_state_store(&mut self, store: Box<dyn StateStore>) {
        self.custom_state_store = Some(store);
    }

    /// Returns whether this value has custom state store.
    pub fn has_custom_state_store(&self) -> bool {
        self.custom_state_store.is_some()
    }
    /// Saves the current value.
    pub fn save(&self) -> Result<()> {
        let span = tracing::debug_span!(
            "kernel.persistence.save",
            kernel_step = self.inner.total_steps,
            custom_store = self.custom_state_store.is_some()
        );
        let _entered = span.enter();
        let snapshot = self.persistence_snapshot();
        if let Some(ref store) = self.custom_state_store {
            store.save_snapshot(&snapshot)
        } else {
            FileStateStore::new(&self.state_path).save_snapshot(&snapshot)
        }
    }

    fn persistence_snapshot(&self) -> KernelSnapshot {
        let mut snapshot = self.snapshot();
        if self.redact_user_content {
            snapshot.redact_user_content();
        }
        snapshot
    }

    /// Loads the stored value.
    pub fn load(&mut self) -> Result<()> {
        let span = tracing::debug_span!("kernel.persistence.load");
        let _entered = span.enter();
        let snap = KernelSnapshot::load_from(&self.state_path)?;
        self.apply_snapshot(snap);
        Ok(())
    }

    /// Performs checkpoint for this type.
    pub fn checkpoint(&mut self, label: &str) -> Result<CheckpointMeta> {
        let snap = self.snapshot();
        let meta = self.checkpoints().save_with_privacy(
            label,
            self.inner.total_steps,
            self.inner.l0.memory.cas.avg_prediction_error,
            self.inner.l0.memory.cognitive_effect.error_damping,
            &snap,
            self.redact_user_content,
        )?;
        self.append_event(AuditEvent::Checkpoint {
            checkpoint_id: meta.id,
            step: meta.step,
            label: meta.label.clone(),
        })?;
        Ok(meta)
    }

    /// Performs list checkpoints for this type.
    pub fn list_checkpoints(&self) -> Result<Vec<CheckpointMeta>> {
        self.checkpoints().list()
    }

    /// Performs rollback for this type.
    pub fn rollback(&mut self, checkpoint_id: Uuid) -> Result<()> {
        let snap = self.checkpoints().load_snapshot(checkpoint_id)?;
        let step_before = self.inner.total_steps;
        self.apply_snapshot(snap);
        self.append_event(AuditEvent::Rollback {
            checkpoint_id,
            step_before,
        })?;
        Ok(())
    }

    /// Performs audit task for this type.
    pub fn audit_task(&mut self, task: &str, reward: f64, steps: u32) -> Result<()> {
        self.append_event(AuditEvent::TaskEpisode {
            task: task.into(),
            reward,
            steps,
        })?;
        Ok(())
    }

    /// Performs audit tail for this type.
    pub fn audit_tail(&self, n: usize) -> Result<Vec<crate::audit::AuditRecord>> {
        self.audit().tail(n)
    }

    /// Performs audit summary for this type.
    pub fn audit_summary(&self) -> Result<crate::audit::AuditSummary> {
        self.audit().summarize()
    }

    /// Performs inner for this type.
    pub fn inner(&self) -> &OmegaOrchestrator<O, ModelBasedPredictor, D, E> {
        &self.inner
    }

    // Keep mutation crate-private so callers cannot bypass Kernel's audit,
    // step journal, and autosave lifecycle through the orchestrator.
    pub(crate) fn inner_mut(&mut self) -> &mut OmegaOrchestrator<O, ModelBasedPredictor, D, E> {
        &mut self.inner
    }

    /// Performs state path for this type.
    pub fn state_path(&self) -> &Path {
        &self.state_path
    }

    /// Sets state path.
    pub fn set_state_path(&mut self, path: impl Into<PathBuf>) {
        self.state_path = path.into();
    }

    /// Performs autosave for this type.
    pub fn autosave(&self) -> bool {
        self.autosave
    }

    /// Sets autosave.
    pub fn set_autosave(&mut self, enabled: bool) {
        self.autosave = enabled;
    }

    /// Performs auto checkpoint on patch for this type.
    pub fn auto_checkpoint_on_patch(&self) -> bool {
        self.auto_checkpoint_on_patch
    }

    /// Sets auto checkpoint on patch.
    pub fn set_auto_checkpoint_on_patch(&mut self, enabled: bool) {
        self.auto_checkpoint_on_patch = enabled;
    }

    /// Performs dump trajectory for this type.
    pub fn dump_trajectory(&self) -> bool {
        self.dump_trajectory
    }

    /// Sets dump trajectory.
    pub fn set_dump_trajectory(&mut self, enabled: bool) {
        self.dump_trajectory = enabled;
    }

    /// Performs redact user content for this type.
    pub fn redact_user_content(&self) -> bool {
        self.redact_user_content
    }

    /// Sets redact user content.
    pub fn set_redact_user_content(&mut self, enabled: bool) {
        self.redact_user_content = enabled;
    }

    /// Performs external loop state for this type.
    pub fn external_loop_state(&self) -> Option<&ExternalLoopState> {
        self.external_loop_state.as_ref()
    }

    /// Sets external loop state.
    pub fn set_external_loop_state(&mut self, state: Option<ExternalLoopState>) {
        self.external_loop_state = state;
    }

    /// Performs audit maximum bytes for this type.
    pub fn audit_max_bytes(&self) -> u64 {
        self.audit_max_bytes
    }
}

impl<O, D, E> std::fmt::Debug for Kernel<O, D, E>
where
    O: Observer,
    D: crate::l0::decision::DecisionMaker,
    E: Executor,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Kernel")
            .field("state_path", &self.state_path)
            .field("autosave", &self.autosave)
            .field("auto_checkpoint_on_patch", &self.auto_checkpoint_on_patch)
            .field("dump_trajectory", &self.dump_trajectory)
            .field("redact_user_content", &self.redact_user_content)
            .field("trajectory_max_bytes", &self.trajectory_max_bytes)
            .field("audit_max_bytes", &self.audit_max_bytes)
            .field("has_event_hook", &self.event_hook.is_some())
            .field("has_custom_state_store", &self.custom_state_store.is_some())
            .field(
                "has_external_loop_state",
                &self.external_loop_state.is_some(),
            )
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::l0::decision::DecisionMaker;
    use std::env::temp_dir;
    use std::io::Write;

    #[test]
    fn kernel_accessors_and_debug_work() {
        let mut kernel = Kernel::with_state_path(PathBuf::from("initial_state.json"));
        let _ = kernel.inner();
        let _ = kernel.inner_mut();

        let self_modify = kernel.l1_self_modify_enabled();
        kernel.set_l1_self_modify_enabled(!self_modify);
        assert_eq!(kernel.l1_self_modify_enabled(), !self_modify);

        assert_eq!(kernel.state_path(), Path::new("initial_state.json"));
        kernel.set_state_path("updated_state.json");
        assert_eq!(kernel.state_path(), Path::new("updated_state.json"));

        let orig_autosave = kernel.autosave();
        kernel.set_autosave(!orig_autosave);
        assert_eq!(kernel.autosave(), !orig_autosave);

        let orig_cp = kernel.auto_checkpoint_on_patch();
        kernel.set_auto_checkpoint_on_patch(!orig_cp);
        assert_eq!(kernel.auto_checkpoint_on_patch(), !orig_cp);

        let orig_traj = kernel.dump_trajectory();
        kernel.set_dump_trajectory(!orig_traj);
        assert_eq!(kernel.dump_trajectory(), !orig_traj);

        let orig_redact = kernel.redact_user_content();
        kernel.set_redact_user_content(!orig_redact);
        assert_eq!(kernel.redact_user_content(), !orig_redact);

        assert!(kernel.external_loop_state().is_none());
        kernel.set_external_loop_state(None);
        assert!(kernel.external_loop_state().is_none());

        let _ = kernel.audit_max_bytes();

        let dbg = format!("{:?}", kernel);
        assert!(dbg.contains("Kernel"));
        assert!(dbg.contains("state_path"));
        assert!(dbg.contains("has_external_loop_state"));
    }

    struct FailingExecutor(std::sync::Arc<std::sync::atomic::AtomicUsize>);

    impl crate::l0::executor::Executor for FailingExecutor {
        fn execute(&mut self, _actions: &[crate::types::Action]) -> Result<Vec<serde_json::Value>> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(OmegaError::Persist("injected executor uncertainty".into()))
        }
    }

    struct BlockingFailingExecutor {
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        entered: std::sync::mpsc::SyncSender<()>,
        release: std::sync::mpsc::Receiver<()>,
    }

    impl crate::l0::executor::Executor for BlockingFailingExecutor {
        fn execute(&mut self, _actions: &[crate::types::Action]) -> Result<Vec<serde_json::Value>> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = self.entered.send(());
            let _ = self.release.recv();
            Err(OmegaError::Persist("injected executor uncertainty".into()))
        }
    }

    #[test]
    fn disabled_l1_is_not_a_patch_rejection_and_disabled_checkpoint_keeps_acceptance() {
        let dir = temp_dir().join(format!("omega-audit-patch-{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        let mut kernel = Kernel::with_state_path(path);
        kernel.autosave = false;
        kernel.dump_trajectory = false;
        kernel.step("disabled means no candidate").unwrap();
        assert_eq!(kernel.audit_summary().unwrap().patches_rejected, 0);

        kernel.auto_checkpoint_on_patch = false;
        kernel.set_l2_enabled(false);
        kernel.inner.l1.self_modify_enabled = true;
        kernel.inner.l1.steps_since_last_patch = 10;
        kernel.inner.l1.reflector.error_threshold = 0.15;
        kernel.inner.l0.memory.cas.avg_prediction_error = 0.6;
        let result = kernel.step("force a validated patch").unwrap();
        assert!(result.l1.patched);
        let summary = kernel.audit_summary().unwrap();
        assert_eq!(summary.patches_accepted, 1);
        assert_eq!(summary.patches_rejected, 0);
        assert_eq!(summary.checkpoints, 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn event_hook_fires() {
        let path = temp_dir().join(format!("omega-hook-{}.json", crate::new_uuid()));
        let mut k = Kernel::with_state_path(&path);
        k.autosave = false;
        let fired = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let f2 = fired.clone();
        k.set_event_hook(move |_| {
            f2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        let _ = k.step("test");
        assert!(fired.load(std::sync::atomic::Ordering::SeqCst) >= 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn privacy_redacts_user_text_from_all_kernel_persistence_paths() {
        let dir = temp_dir().join(format!("omega-privacy-{}", crate::new_uuid()));
        let _ = std::fs::remove_dir_all(&dir);
        let state_path = dir.join("state.json");
        let mut kernel = Kernel::with_state_path(&state_path);
        kernel.autosave = false;
        kernel.redact_user_content = true;

        let goal_secret = "private-goal-needle";
        let task_secret = "private-task-needle";
        let label_secret = "private-label-needle";
        let hook_saw_original_goal = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hook_flag = hook_saw_original_goal.clone();
        kernel.set_event_hook(move |event| {
            if let AuditEvent::Step { goal, .. } = event {
                hook_flag.store(goal == goal_secret, std::sync::atomic::Ordering::SeqCst);
            }
        });
        let step_id = crate::new_uuid();
        kernel.step_with_id(step_id, goal_secret).unwrap();
        assert!(hook_saw_original_goal.load(std::sync::atomic::Ordering::SeqCst));
        let journal_dir = dir.join("state.json.step-journal");
        let journal_path = journal_dir.join(format!("{step_id}.jsonl"));
        let journal_contents = std::fs::read_to_string(&journal_path).unwrap();
        assert!(!journal_contents.contains(goal_secret));
        assert!(journal_contents.contains("\"goal\":\"[REDACTED]\""));
        let expected_digest = step_goal_digest(goal_secret);
        assert!(journal_contents.contains(&format!("\"goal_digest\":\"{expected_digest}\"")));
        assert!(matches!(
            kernel.step_with_id(step_id, goal_secret),
            Err(OmegaError::StepAlreadyCommitted { .. })
        ));
        assert!(matches!(
            kernel.step_with_id(step_id, "a different goal"),
            Err(OmegaError::StepIdConflict { .. })
        ));
        let mut restarted = Kernel::with_state_path(state_path.clone());
        restarted.autosave = false;
        restarted.redact_user_content = true;
        assert!(matches!(
            restarted.step_with_id(step_id, goal_secret),
            Err(OmegaError::StepAlreadyCommitted { .. })
        ));
        kernel.audit_task(task_secret, 0.8, 1).unwrap();
        let checkpoint = kernel.checkpoint(label_secret).unwrap();
        kernel.save().unwrap();

        let snapshot_json = kernel.snapshot_json().unwrap();
        let audit_path = dir.join("audit.jsonl");
        let trajectory_path = dir.join("trajectory.jsonl");
        let checkpoint_dir = dir.join("checkpoints");
        let checkpoint_meta = checkpoint_dir.join(format!("{}.meta.json", checkpoint.id));
        let checkpoint_state = checkpoint_dir.join(format!("{}.state.json", checkpoint.id));
        let files = [
            std::fs::read_to_string(&state_path).unwrap(),
            std::fs::read_to_string(&audit_path).unwrap(),
            std::fs::read_to_string(&trajectory_path).unwrap(),
            std::fs::read_to_string(&checkpoint_meta).unwrap(),
            std::fs::read_to_string(&checkpoint_state).unwrap(),
            snapshot_json,
            journal_contents,
        ];
        for contents in &files {
            assert!(!contents.contains(goal_secret), "{contents}");
            assert!(!contents.contains(task_secret), "{contents}");
            assert!(!contents.contains(label_secret), "{contents}");
            assert!(contents.contains("[REDACTED]") || contents.contains("\"[REDACTED]\""));
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                std::fs::metadata(&journal_dir)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
            assert_eq!(
                std::fs::metadata(&journal_path)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(&state_path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(&audit_path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(&trajectory_path)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(&checkpoint_dir)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
            assert_eq!(
                std::fs::metadata(&checkpoint_meta)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(&checkpoint_state)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn snapshot_json_roundtrips_l2_state_at_arbitrary_step() {
        let source_path = temp_dir().join(format!("omega-hot-source-{}.json", crate::new_uuid()));
        let restored_path =
            temp_dir().join(format!("omega-hot-restored-{}.json", crate::new_uuid()));
        let mut source = Kernel::with_state_path(&source_path);
        source.autosave = false;
        source.dump_trajectory = false;
        for _ in 0..4 {
            source
                .step("maintain coherent self-model omega dayan")
                .unwrap();
        }
        source.inner.l2.in_fixed_point = true;
        source.inner.l2.dwell_steps = 7;
        source.inner.l2.defensive_mode = true;
        source.inner.l2.awaiting_consequence = true;
        source.inner.l2.commit_cooldown_remaining = 3;
        source.inner.l2.negative_reward_streak = 2;

        let json = source.snapshot_json().unwrap();
        let mut restored = Kernel::with_state_path(&restored_path);
        restored.autosave = false;
        restored.dump_trajectory = false;
        restored.apply_snapshot_json(&json).unwrap();

        assert_eq!(restored.inner.total_steps, source.inner.total_steps);
        assert!(restored.inner.l2.in_fixed_point);
        assert_eq!(restored.inner.l2.dwell_steps, 7);
        assert!(restored.inner.l2.defensive_mode);
        assert!(restored.inner.l2.awaiting_consequence);
        assert_eq!(restored.inner.l2.commit_cooldown_remaining, 3);
        assert_eq!(
            restored.inner.l2.detector.history.len(),
            source.inner.l2.detector.history.len()
        );

        restored.step("continue after hot restore").unwrap();
        assert_eq!(restored.inner.total_steps, source.inner.total_steps + 1);

        let _ = std::fs::remove_file(&source_path);
        let _ = std::fs::remove_file(&restored_path);
    }

    #[test]
    fn cas_counter_snapshot_at_maximum_saturates_on_update() {
        let path = temp_dir().join(format!("omega-cas-max-{}.json", crate::new_uuid()));
        let mut kernel = Kernel::with_state_path(&path);
        kernel.autosave = false;
        kernel.dump_trajectory = false;

        let mut snapshot = kernel.snapshot();
        snapshot.cas_total_steps = u64::MAX;
        kernel.apply_snapshot(snapshot);
        assert_eq!(kernel.snapshot().cas_total_steps, u64::MAX);

        let trajectory = crate::types::Trajectory {
            observations: vec![],
            predictions: vec![],
            actions: vec![],
            outcomes: vec![],
            prediction_errors: vec![0.25],
            meta: alloc::collections::BTreeMap::new(),
        };
        kernel.inner.l0.memory.cas.update(&trajectory);

        assert_eq!(kernel.snapshot().cas_total_steps, u64::MAX);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn restart_preserves_l1_self_modify_flag() {
        // Enable L1 self-modify, save, "restart" (reload from disk), verify the
        // switch is still on rather than falling back to the safe default-off.
        let path = temp_dir().join(format!("omega-restart-l1-{}.json", crate::new_uuid()));
        let mut k = Kernel::with_state_path(&path);
        k.autosave = false;
        k.dump_trajectory = false;
        k.inner.l1.self_modify_enabled = true;
        k.save().unwrap();

        let mut restarted = Kernel::with_state_path(&path);
        restarted.load().unwrap();
        assert!(
            restarted.inner.l1.self_modify_enabled,
            "L1 self-modify flag must survive restart"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn restart_preserves_l1_patch_cooldown() {
        // After accepting a patch the cooldown counter resets to 0; a restart
        // must not reset it back to the warm default (which would let a patch
        // fire immediately again).
        let path = temp_dir().join(format!("omega-restart-cd-{}.json", crate::new_uuid()));
        let mut k = Kernel::with_state_path(&path);
        k.autosave = false;
        k.dump_trajectory = false;
        k.inner.l1.self_modify_enabled = true;
        k.inner.l1.steps_since_last_patch = 1;
        k.save().unwrap();

        let mut restarted = Kernel::with_state_path(&path);
        restarted.load().unwrap();
        assert_eq!(
            restarted.inner.l1.steps_since_last_patch, 1,
            "patch cooldown must survive restart"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn restart_preserves_l2_rollback_effect_for_negative_feedback() {
        // Simulate an L2 commit that stored the pre-commit policy in
        // rollback_effect, restart, then feed negative feedback and verify the
        // old policy is actually restored.
        let path = temp_dir().join(format!("omega-restart-l2rb-{}.json", crate::new_uuid()));
        let prior = crate::types::RuleEffect {
            error_damping: 0.33,
            explore_bonus: 0.21,
            ..crate::types::RuleEffect::default()
        };
        let mut k = Kernel::with_state_path(&path);
        k.autosave = false;
        k.dump_trajectory = false;
        // Pre-commit policy preserved for rollback.
        k.inner.l2.rollback_effect = Some(prior.clone());
        // Current policy is the post-commit (worse) one.
        k.inner.l0.memory.cognitive_effect.error_damping = 0.95;
        k.save().unwrap();

        let mut restarted = Kernel::with_state_path(&path);
        restarted.load().unwrap();
        assert!(
            restarted.inner.l2.rollback_effect.is_some(),
            "rollback_effect must survive restart"
        );

        // Negative feedback triggers rollback to the pre-commit policy.
        restarted.observe_l2_consequence(-1.0, 1.0, 0.0);
        assert!(
            (restarted.inner.l0.memory.cognitive_effect.error_damping - 0.33).abs() < 1e-9,
            "negative feedback after restart must roll back to the preserved policy"
        );
        assert!(restarted.inner.l2.rollback_effect.is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn l2_observes_without_l1_self_modification() {
        // L1 and L2 have independent switches. L2 may calculate candidates with
        // L1 disabled, but only a validated KL policy can influence L0: the
        // retired additive RuleEffect channel must never fire implicitly.
        let dir = temp_dir().join(format!("omega-l2gate-{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        let mut k = Kernel::with_state_path(path.clone());
        k.autosave = false;
        k.dump_trajectory = false;
        k.auto_checkpoint_on_patch = false;
        k.set_l2_enabled(true);
        k.inner
            .l1
            .store
            .active
            .insert("cognitive_rules".into(), "self-model bias damp rule".into());
        let before = k.inner.l0.memory.cognitive_effect.clone();
        let mut saw_observation = false;
        for _ in 0..24 {
            let result = k.step("maintain coherent self-model omega dayan").unwrap();
            saw_observation |= result.l2.dayan_residual.is_finite();
            assert!(result.l2.effect_nudge.is_none());
            assert!(!result.l1.patched);
        }
        let after = &k.inner.l0.memory.cognitive_effect;
        assert!(saw_observation);
        assert_eq!(before.error_damping, after.error_damping);
        assert_eq!(before.explore_bonus, after.explore_bonus);
        assert_eq!(before.risk_tolerance, after.risk_tolerance);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn step_propagates_audit_append_failure() {
        // A directory at audit.jsonl makes only the audit append fail; the
        // executor and the step journal remain writable.
        let dir = temp_dir().join(format!("omega-audit-failure-{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let state_path = dir.join("state.json");
        std::fs::create_dir(dir.join("audit.jsonl")).unwrap();
        let mut k = Kernel::with_state_path(state_path.clone());
        k.autosave = false;
        k.dump_trajectory = false;
        let step_id = crate::new_uuid();
        let before_steps = k.inner.total_steps;

        let first = k.step_with_id(step_id, "audit failure after executor success");
        assert!(matches!(
            first,
            Err(OmegaError::StepCommitIncomplete { .. })
        ));
        assert_eq!(k.inner.total_steps, before_steps + 1);
        let record = read_step_journal(&state_path, step_id).unwrap().unwrap();
        assert_eq!(record.status, StepJournalStatus::Executed);

        let retry = k.step_with_id(step_id, "audit failure after executor success");
        assert!(matches!(
            retry,
            Err(OmegaError::StepCommitIncomplete { .. })
        ));
        assert_eq!(
            k.inner.total_steps,
            before_steps + 1,
            "retry must not re-execute"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn step_fails_closed_when_audit_size_limit_is_reached() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let dir = temp_dir().join(format!("omega-audit-limit-{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let state_path = dir.join("state.json");
        let mut k = Kernel::with_state_path(state_path);
        k.autosave = false;
        k.dump_trajectory = false;
        k.set_audit_max_bytes(0);
        let calls = Arc::new(AtomicUsize::new(0));
        let hook_calls = Arc::clone(&calls);
        k.set_event_hook(move |_| {
            hook_calls.fetch_add(1, Ordering::SeqCst);
        });

        let error = k
            .step_with_id(crate::new_uuid(), "limit audit growth")
            .unwrap_err();
        assert!(matches!(&error, OmegaError::StepCommitIncomplete { .. }));
        assert!(
            format!("{error:?}").contains("audit log size limit exceeded"),
            "{error:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(!dir.join("audit.jsonl").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn step_propagates_autosave_failure() {
        // A directory at state.json blocks only the final atomic state replace;
        // audit and journal writes are still available.
        let dir = temp_dir().join(format!("omega-autosave-failure-{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let state_path = dir.join("state.json");
        std::fs::create_dir(&state_path).unwrap();
        let mut k = Kernel::with_state_path(state_path.clone());
        k.autosave = true;
        k.dump_trajectory = false;
        let step_id = crate::new_uuid();
        let before_steps = k.inner.total_steps;

        let first = k.step_with_id(step_id, "autosave failure after executor success");
        assert!(matches!(
            first,
            Err(OmegaError::StepCommitIncomplete { .. })
        ));
        assert_eq!(k.inner.total_steps, before_steps + 1);
        let record = read_step_journal(&state_path, step_id).unwrap().unwrap();
        assert_eq!(record.status, StepJournalStatus::Executed);

        let retry = k.step_with_id(step_id, "autosave failure after executor success");
        assert!(matches!(
            retry,
            Err(OmegaError::StepCommitIncomplete { .. })
        ));
        assert_eq!(
            k.inner.total_steps,
            before_steps + 1,
            "retry must not re-execute"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn step_pre_dispatch_failure_can_safely_retry_with_the_same_id() {
        let dir = temp_dir().join(format!("omega-safe-retry-{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let state_path = dir.join("state.json");
        let mut kernel = Kernel::with_state_path(state_path.clone());
        kernel.autosave = false;
        kernel.dump_trajectory = false;
        let step_id = crate::new_uuid();
        let before_steps = kernel.inner.total_steps;

        let first = kernel.step_with_id_inner(step_id, "retry after pre-dispatch failure", || {
            Err(OmegaError::Persist("injected pre-dispatch failure".into()))
        });
        assert!(matches!(first, Err(OmegaError::StepNotExecuted { .. })));
        assert_eq!(
            kernel.inner.total_steps, before_steps,
            "failed attempt rolls back"
        );
        let first_record = read_step_journal(&state_path, step_id).unwrap().unwrap();
        assert_eq!(first_record.status, StepJournalStatus::NotExecuted);
        assert_eq!(first_record.attempt, 1);

        kernel.redact_user_content = true;
        kernel
            .step_with_id(step_id, "retry after pre-dispatch failure")
            .unwrap();
        assert_eq!(kernel.inner.total_steps, before_steps + 1);
        let final_record = read_step_journal(&state_path, step_id).unwrap().unwrap();
        assert_eq!(final_record.status, StepJournalStatus::Committed);
        assert_eq!(final_record.attempt, 2);
        assert_eq!(final_record.goal, "[REDACTED]");
        let expected_digest = step_goal_digest("retry after pre-dispatch failure");
        assert_eq!(
            final_record.goal_digest.as_deref(),
            Some(expected_digest.as_str())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn concurrent_same_step_id_does_not_dispatch_twice() {
        let dir = temp_dir().join(format!("omega-concurrent-step-id-{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let state_path = dir.join("state.json");
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
        let mut first = Kernel::with_adapters_and_path(
            MultiModalObserver::new(),
            BlockingFailingExecutor {
                calls: calls.clone(),
                entered: entered_tx,
                release: release_rx,
            },
            ConstrainedDecisionMaker,
            state_path.clone(),
        );
        first.autosave = false;
        first.dump_trajectory = false;
        let step_id = crate::new_uuid();
        let goal = "concurrent idempotency retry";

        let first_attempt = std::thread::spawn(move || first.step_with_id(step_id, goal));
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("first caller should reach the executor while holding its ID lock");

        let mut second = Kernel::with_adapters_and_path(
            MultiModalObserver::new(),
            FailingExecutor(calls.clone()),
            ConstrainedDecisionMaker,
            state_path.clone(),
        );
        second.autosave = false;
        second.dump_trajectory = false;
        assert!(matches!(
            second.step_with_id(step_id, goal),
            Err(OmegaError::ExecutionBlocked(_))
        ));
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "a concurrent retry must not reach its executor"
        );

        let mut independent = Kernel::with_adapters_and_path(
            MultiModalObserver::new(),
            FailingExecutor(calls.clone()),
            ConstrainedDecisionMaker,
            state_path.clone(),
        );
        independent.autosave = false;
        independent.dump_trajectory = false;
        assert!(matches!(
            independent.step_with_id(crate::new_uuid(), goal),
            Err(OmegaError::StepExecutionOutcomeUnknown { .. })
        ));
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "different step IDs should use independent locks"
        );

        release_tx.send(()).unwrap();
        assert!(matches!(
            first_attempt.join().unwrap(),
            Err(OmegaError::StepExecutionOutcomeUnknown { .. })
        ));
        assert!(matches!(
            second.step_with_id(step_id, goal),
            Err(OmegaError::StepExecutionOutcomeUnknown { .. })
        ));
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "a retry after the uncertain outcome must not dispatch again"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn executor_error_is_unknown_and_same_id_does_not_dispatch_again() {
        let dir = temp_dir().join(format!("omega-unknown-outcome-{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let state_path = dir.join("state.json");
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut kernel = Kernel::with_adapters_and_path(
            MultiModalObserver::new(),
            FailingExecutor(calls.clone()),
            ConstrainedDecisionMaker,
            state_path.clone(),
        );
        kernel.autosave = false;
        kernel.dump_trajectory = false;
        let step_id = crate::new_uuid();
        let goal = "executor may have produced an external effect";

        assert!(matches!(
            kernel.step_with_id(step_id, goal),
            Err(OmegaError::StepExecutionOutcomeUnknown { .. })
        ));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let record = read_step_journal(&state_path, step_id).unwrap().unwrap();
        assert_eq!(record.status, StepJournalStatus::Dispatching);

        assert!(matches!(
            kernel.step_with_id(step_id, goal),
            Err(OmegaError::StepExecutionOutcomeUnknown { .. })
        ));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn committed_step_id_is_not_replayed_and_rejects_a_different_goal() {
        let dir = temp_dir().join(format!("omega-committed-id-{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let state_path = dir.join("state.json");
        let mut kernel = Kernel::with_state_path(state_path.clone());
        kernel.autosave = false;
        kernel.dump_trajectory = false;
        let step_id = crate::new_uuid();
        let goal = "commit this request exactly once";

        kernel.step_with_id(step_id, goal).unwrap();
        let committed_steps = kernel.inner.total_steps;
        let record = read_step_journal(&state_path, step_id).unwrap().unwrap();
        assert_eq!(record.status, StepJournalStatus::Committed);

        assert!(matches!(
            kernel.step_with_id(step_id, goal),
            Err(OmegaError::StepAlreadyCommitted { .. })
        ));
        assert!(matches!(
            kernel.step_with_id(step_id, "a different request"),
            Err(OmegaError::StepIdConflict { .. })
        ));
        assert_eq!(kernel.inner.total_steps, committed_steps);

        let mut restarted = Kernel::with_state_path(state_path.clone());
        restarted.autosave = false;
        restarted.dump_trajectory = false;
        assert!(matches!(
            restarted.step_with_id(step_id, goal),
            Err(OmegaError::StepAlreadyCommitted { .. })
        ));
        assert_eq!(
            restarted.inner.total_steps, 0,
            "restart must not replay the step"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repeated_l2_feedback_does_not_update_twice() {
        let path = temp_dir().join(format!("omega-idempotent-{}.json", crate::new_uuid()));
        let mut kernel = Kernel::with_bandit_ucb(path);
        kernel.autosave = false;
        kernel.auto_checkpoint_on_patch = false;
        kernel.dump_trajectory = false;
        kernel
            .step("maintain coherent self-model omega dayan")
            .unwrap();
        kernel.observe_l2_feedback(1.0, 0.1, false, 0.1, [0.8, 0.2]);
        let observations = kernel.inner.l2.controller.observations;
        let rounds = kernel.inner.l2.controller.experts.rounds;
        kernel.observe_l2_feedback(0.0, 0.9, true, -1.0, [0.2, 0.8]);
        assert_eq!(kernel.inner.l2.controller.observations, observations);
        assert_eq!(kernel.inner.l2.controller.experts.rounds, rounds);
    }

    #[test]
    fn snapshot_preserves_valid_policy_queue_and_rejects_malformed_commit() {
        let path = temp_dir().join(format!("omega-policy-restore-{}.json", crate::new_uuid()));
        let mut kernel = Kernel::with_bandit_ucb(path);
        kernel.autosave = false;
        kernel.dump_trajectory = false;
        let policy = crate::types::L2Policy {
            prior: [0.8, 0.2],
            beta: 0.4,
            alpha: 0.2,
            committed: true,
            expert: 1,
            expert_probabilities: [0.05, 0.85, 0.05, 0.05],
            gate_state: crate::l2::control::L2GateState::Active,
            confidence: 0.9,
            spectral_weighting: false,
        };
        kernel.set_l2_enabled(true);
        kernel.inner.l2.controller.gate_state = crate::l2::control::L2GateState::Active;
        kernel.inner.l2.pending_policy = policy;
        kernel.inner.l2.controller.feedback_settled = true;
        kernel.inner.l2.controller.retire_requested = true;

        let mut restored = Kernel::with_bandit_ucb(&kernel.state_path);
        restored.apply_snapshot(kernel.snapshot());
        assert_eq!(restored.inner.l2.pending_policy, policy);
        // The pending policy survives the snapshot; L0 receives it at the next
        // cycle boundary, rather than silently executing during restoration.
        assert_eq!(
            restored.inner.l0.decision.snapshot().l2_policy,
            crate::types::L2Policy::default()
        );
        assert!(!restored.inner.l2.controller.feedback_settled);
        assert!(!restored.inner.l2.controller.retire_requested);

        let mut malformed = kernel.snapshot();
        malformed.l2_pending_policy.prior = [f64::NAN, 0.5];
        restored.apply_snapshot(malformed);
        assert_eq!(
            restored.inner.l2.pending_policy,
            crate::types::L2Policy::default()
        );
        assert_eq!(
            restored.inner.l0.decision.snapshot().l2_policy,
            crate::types::L2Policy::default()
        );
        let _ = std::fs::remove_file(kernel.state_path);
    }

    #[test]
    fn checkpoint_and_rollback_emit_audit_events() {
        // Unique subdirectory so the shared `<parent>/audit.jsonl` and
        // `<parent>/checkpoints/` sidecars are isolated per test.
        let dir = temp_dir().join(format!("omega-audit-ops-{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        let mut k = Kernel::with_state_path(path.clone());
        k.autosave = false;
        k.dump_trajectory = false;
        k.step("create checkpoint").unwrap();
        let checkpoint = k.checkpoint("before rollback").unwrap();
        k.step("change state").unwrap();
        k.rollback(checkpoint.id).unwrap();

        let summary = k.audit_summary().unwrap();
        assert_eq!(summary.checkpoints, 1);
        assert_eq!(summary.rollbacks, 1);
        let records = k.audit_tail(20).unwrap();
        assert!(records.iter().any(|record| matches!(
            &record.event,
            AuditEvent::Checkpoint { checkpoint_id, .. } if *checkpoint_id == checkpoint.id
        )));
        assert!(records.iter().any(|record| matches!(
            record.event,
            AuditEvent::Rollback { checkpoint_id, step_before: 2 } if checkpoint_id == checkpoint.id
        )));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn l1_effect_rollback_is_independent_of_restored_error() {
        let path = temp_dir().join(format!("omega-l1-effect-rb-{}.json", crate::new_uuid()));
        let mut kernel = Kernel::with_bandit_ucb(path);
        kernel.autosave = false;
        kernel.auto_checkpoint_on_patch = false;
        kernel.inner.l1.previous_effect = Some(crate::types::RuleEffect::default());
        kernel.inner.l1.pending_rollback = true;
        kernel.inner.l0.memory.cognitive_effect.error_damping = 1.4;
        assert!(kernel.observe_l1_consequence(0.1));
        assert_eq!(kernel.inner.l0.memory.cognitive_effect.error_damping, 1.0);
        assert!(!kernel.observe_l1_consequence(-0.1));
        kernel.inner.l0.decision.observe_with_feedback(
            0,
            1.0,
            crate::types::DecisionFeedback {
                l1_rollback: true,
                error_delta: -0.1,
                ..crate::types::DecisionFeedback::default()
            },
        );
        let decision = kernel.inner.l0.decision.l2_decision().unwrap();
        assert_eq!(decision.rollback_count, 1);
        assert!(decision.adjusted_reward.unwrap() < 1.0);
        let _ = std::fs::remove_file(kernel.state_path);
    }

    #[test]
    fn committed_policy_executes_then_settles_its_actual_consequence() {
        let dir = temp_dir().join(format!("omega-l2-policy-cycle-{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        let mut kernel = Kernel::with_bandit_ucb(path);
        kernel.autosave = false;
        kernel.auto_checkpoint_on_patch = false;
        kernel.dump_trajectory = false;
        kernel.set_l2_enabled(true);
        kernel.inner.l2.commit_threshold = 0.0;
        kernel.inner.l2.controller.calm_required = 1;
        kernel.inner.l2.controller.gate_state = crate::l2::control::L2GateState::Active;
        kernel.inner.l2.controller.trust.alpha = 0.2;
        kernel.inner.l2.controller.model_confidence = 1.0;
        kernel.inner.l2.controller.residual = 0.3;
        kernel.inner.l2.controller.residual_ema = 0.3;
        kernel.inner.l2.controller.observations = 4;
        kernel.inner.l2.controller.residual_slope = 0.0;
        kernel.inner.l2.controller.ema_error = 0.0;

        let committed = kernel
            .step("maintain coherent self-model omega dayan")
            .unwrap();
        assert!(
            committed.l2.modulation_committed,
            "rejection={:?} gate={:?} alpha={} beta={} confidence={} residual={} predicted={} retire={}",
            committed.l2.rejection_reason,
            committed.l2.gate_state,
            committed.l2.alpha,
            committed.l2.beta,
            kernel.inner.l2.controller.model_confidence,
            kernel.inner.l2.controller.residual,
            kernel.inner.l2.controller.certificate.predicted_potential,
            kernel.inner.l2.controller.retire_requested,
        );
        assert!(!committed.l2.applied_policy.committed);
        assert_eq!(committed.l2.l2_policy.expert, 1);
        assert!(kernel.inner.l2.awaiting_consequence);

        // Recovery is observed before the next step. L2 waits until that
        // policy acts and its feedback settles before finalizing retirement.
        kernel.observe_l2_feedback(1.0, 0.1, false, 0.3, [0.8, 0.2]);
        kernel.inner.l2.controller.episode_start_residual = 0.6;
        kernel.inner.l2.controller.residual = 0.1;
        kernel.inner.l2.controller.dayan_state = 0.1;
        // The intermediate observation settles the pending commit and allows
        // the already calm controller to retire normally.
        kernel
            .step("settle the next resident feedback cycle")
            .unwrap();
        kernel.observe_l2_feedback(1.0, 0.1, false, 0.3, [0.8, 0.2]);
        assert_eq!(
            kernel.inner.l2.controller.gate_state,
            crate::l2::control::L2GateState::Dormant
        );
        kernel.inner.l2.controller.gate_state = crate::l2::control::L2GateState::Active;
        kernel.inner.l2.controller.retire_requested = true;
        kernel.inner.l2.controller.trust.alpha = 0.0;
        kernel.inner.l2.controller.trust.cooldown_remaining = 3;
        kernel.inner.l2.controller.feedback_settled = false;
        kernel.inner.l2.controller.residual = 0.1;
        kernel.inner.l2.controller.dayan_state = 0.1;
        kernel.inner.l2.controller.episode_start_residual = 0.6;
        // An already queued commit is immutable. Retirement prevents a new
        // proposal, not the execution or feedback attribution of that commit.
        assert!(
            kernel.inner.l2.controller.retire_requested,
            "gate={:?} obs={} residual={} start={} ema={} base={} reward={} reward_base={} calm={} settled={}",
            kernel.inner.l2.controller.gate_state,
            kernel.inner.l2.controller.observations,
            kernel.inner.l2.controller.residual,
            kernel.inner.l2.controller.episode_start_residual,
            kernel.inner.l2.controller.ema_error,
            kernel.inner.l2.controller.baseline_error,
            kernel.inner.l2.controller.ema_reward,
            kernel.inner.l2.controller.baseline_reward,
            kernel.inner.l2.controller.calm_streak,
            kernel.inner.l2.controller.feedback_settled,
        );
        assert_eq!(
            kernel.inner.l2.controller.gate_state,
            crate::l2::control::L2GateState::Active
        );
        let policy = kernel.inner.l2.pending_policy;
        let applied = kernel
            .step("maintain coherent self-model omega dayan")
            .unwrap();
        assert!(!applied.l2.modulation_committed);
        assert_eq!(
            applied.l2.gate_state,
            crate::l2::control::L2GateState::Active
        );
        assert_eq!(applied.l2.applied_policy, policy);
        let logged: crate::types::L2Policy =
            serde_json::from_value(applied.trajectory.actions[0].params["l2_policy"].clone())
                .unwrap();
        assert_eq!(logged, policy);

        let before = kernel.inner.l2.controller.experts.cumulative_reward[policy.expert];
        kernel.observe_l2_feedback(1.0, 0.1, false, 0.3, [0.8, 0.2]);
        let after = kernel.inner.l2.controller.experts.cumulative_reward[policy.expert];
        assert!(after > before);
        assert_eq!(
            kernel.inner.l2.controller.gate_state,
            crate::l2::control::L2GateState::Dormant
        );
        assert!(!kernel.inner.l2.pending_policy.committed);
        kernel.observe_l2_consequence(0.5, -0.1, 0.0);
        assert_eq!(
            kernel.inner.l2.controller.gate_state,
            crate::l2::control::L2GateState::Dormant
        );
        assert!(!kernel.inner.l2.awaiting_consequence);
        assert!(!kernel.inner.l2.pending_policy.committed);
        assert_eq!(kernel.inner.l2.applied_policy, policy);

        // The resident update consumes that same policy exactly once, even
        // though pending injection has been cleared by consequence settlement.
        let before = kernel.inner.l2.controller.experts.cumulative_reward[policy.expert];
        kernel.observe_l2_feedback(0.0, 0.2, false, -0.3, [0.8, 0.2]);
        assert_eq!(
            kernel.inner.l2.controller.experts.cumulative_reward[policy.expert],
            before * kernel.inner.l2.controller.experts.forgetting
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn harmful_feedback_cancels_pending_without_erasing_applied_consequence() {
        let path = temp_dir().join(format!("omega-l2-safety-cycle-{}.json", crate::new_uuid()));
        let mut kernel = Kernel::with_bandit_ucb(path);
        kernel.autosave = false;
        kernel.auto_checkpoint_on_patch = false;
        kernel.dump_trajectory = false;
        let applied = crate::types::L2Policy {
            prior: [0.8, 0.2],
            beta: 0.4,
            alpha: 0.2,
            committed: true,
            expert: 1,
            gate_state: crate::l2::control::L2GateState::Active,
            ..crate::types::L2Policy::default()
        };
        kernel.inner.l2.applied_policy = applied;
        kernel.inner.l2.pending_policy = crate::types::L2Policy {
            expert: 2,
            ..applied
        };
        kernel.inner.l2.awaiting_consequence = true;
        kernel.inner.l2.controller.retire_requested = true;

        kernel.observe_l2_feedback(0.0, 0.4, true, -0.5, [0.8, 0.2]);
        assert!(!kernel.inner.l2.pending_policy.committed);
        assert_eq!(kernel.inner.l2.applied_policy, applied);
        kernel.observe_l2_consequence(-0.5, 0.2, 0.0);
        assert!(!kernel.inner.l2.awaiting_consequence);
        assert!(kernel.inner.l2.last_consequence_score < 0.0);
        assert_eq!(kernel.inner.l2.applied_policy, applied);
        assert_eq!(
            kernel.inner.l0.decision.snapshot().l2_policy,
            crate::types::L2Policy::default()
        );
        let _ = std::fs::remove_file(kernel.state_path);
    }

    #[test]
    fn bandit_decision_replay_and_restart_are_auditable() {
        let dir = temp_dir().join(format!("omega-bandit-replay-{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        let mut kernel = Kernel::with_bandit_ucb(&path);
        kernel.autosave = false;
        kernel.auto_checkpoint_on_patch = false;
        kernel.dump_trajectory = true;
        kernel.inner.l0.decision.observe_with_feedback(
            0,
            1.0,
            crate::types::DecisionFeedback::default(),
        );
        kernel.step("audit local UCB").unwrap();
        kernel.observe_l2_consequence(0.5, 0.0, 0.0);
        let decision = kernel.status().last_l2_decision.expect("UCB explanation");
        assert_eq!(decision.selected_bias, "explore");
        assert!(decision.exploration_bonus >= 0.0);
        kernel.save().unwrap();

        let mut restarted = Kernel::with_bandit_ucb(&path);
        restarted.load().unwrap();
        restarted.observe_l2_consequence(0.5, 0.0, 0.0);
        assert_eq!(
            restarted.inner.l0.decision.snapshot().counts,
            kernel.inner.l0.decision.snapshot().counts
        );
        assert!(restarted.status().last_l2_decision.is_some());
        let replay = restarted.replay_trajectory(1).unwrap();
        let raw = std::fs::read_to_string(path.with_file_name("trajectory.jsonl")).unwrap();
        assert!(!raw.is_empty(), "trajectory was not written: {raw}");
        let replayed = replay.tail[0]
            .l2_decision
            .as_ref()
            .unwrap_or_else(|| panic!("replay UCB missing: {raw}"));
        assert_eq!(replayed.selected_arm, 1);
        assert_eq!(replayed.reason, crate::types::L2DecisionReason::Switched);
        assert_eq!(
            replay.tail[0].l2_applied_policy.expert,
            crate::l2::control::KEEP_L0
        );
        assert!(replay.tail[0]
            .l2_applied_policy
            .expert_probabilities
            .iter()
            .all(|p| *p > 0.0));
        assert!(replay.tail[0].l2_dayan_residual.is_finite());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn trajectory_append_accepts_exact_boundary_and_preserves_history_on_rejection() {
        let dir = temp_dir().join(format!("omega-traj-cap-{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("trajectory.jsonl");
        let first = serde_json::json!({"step": 1});
        let second = serde_json::json!({"step": 2});
        let mut first_line = serde_json::to_vec(&first).unwrap();
        first_line.push(b'\n');
        let mut second_line = serde_json::to_vec(&second).unwrap();
        second_line.push(b'\n');
        let limit = first_line.len() as u64;

        append_trajectory_record(&path, &first, limit).unwrap();
        let before = std::fs::read(&path).unwrap();
        assert_eq!(before, first_line);
        let one_byte_over_limit = limit + second_line.len() as u64 - 1;
        assert_eq!(
            before.len() as u64 + second_line.len() as u64,
            one_byte_over_limit + 1
        );
        let error = append_trajectory_record(&path, &second, one_byte_over_limit).unwrap_err();
        assert!(error.to_string().contains("trajectory size limit exceeded"));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let legacy_error = append_trajectory_record(&path, &second, limit - 1).unwrap_err();
        assert!(legacy_error
            .to_string()
            .contains("trajectory size limit exceeded"));
        assert_eq!(std::fs::read(&path).unwrap(), before);

        let replay = replay_trajectory_file(&path, 10).unwrap();
        assert_eq!(replay.rows, 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn concurrent_trajectory_appends_do_not_exceed_limit() {
        let dir = temp_dir().join(format!("omega-traj-concurrent-cap-{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("trajectory.jsonl");
        let record = serde_json::json!({"step": 1});
        let limit = serde_json::to_vec(&record).unwrap().len() as u64 + 1;
        let workers: Vec<_> = (0..8)
            .map(|_| {
                let path = path.clone();
                let record = record.clone();
                std::thread::spawn(move || append_trajectory_record(&path, &record, limit).is_ok())
            })
            .collect();
        let successes = workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .filter(|succeeded| *succeeded)
            .count();
        assert_eq!(successes, 1);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), limit);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn trajectory_size_failure_propagates_through_kernel_step() {
        let dir = temp_dir().join(format!("omega-traj-cap-step-{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut kernel = Kernel::with_state_path(dir.join("state.json"));
        kernel.autosave = false;
        kernel.set_trajectory_max_bytes(0);

        let error = kernel
            .step("trajectory cap should fail closed")
            .unwrap_err();
        match error {
            OmegaError::StepCommitIncomplete { stage, .. } => {
                assert!(stage.contains("trajectory size limit exceeded"), "{stage}");
            }
            other => panic!("expected an incomplete commit, got {other:?}"),
        }
        assert!(!dir.join("trajectory.jsonl").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn disabled_trajectory_dump_skips_size_limit() {
        let dir = temp_dir().join(format!("omega-traj-disabled-{}", crate::new_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut kernel = Kernel::with_state_path(dir.join("state.json"));
        kernel.autosave = false;
        kernel.dump_trajectory = false;
        kernel.set_trajectory_max_bytes(0);

        kernel.step("trajectory disabled").unwrap();
        assert!(!dir.join("trajectory.jsonl").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn replay_trajectory_rejects_oversized_line() {
        let path = temp_dir().join(format!("omega-traj-long-{}.jsonl", crate::new_uuid()));
        std::fs::write(&path, vec![b'x'; 1024 * 1024 + 1]).unwrap();
        let err = replay_trajectory_file(&path, 1).unwrap_err().to_string();
        assert!(err.contains("trajectory replay line exceeds"), "{err}");
        let _ = std::fs::remove_file(path);
    }
    #[test]
    fn replay_trajectory_file_works() {
        let path = temp_dir().join(format!("omega-traj-{}.jsonl", crate::new_uuid()));
        let mut f = std::fs::File::create(&path).unwrap();
        let line1 = serde_json::json!({
            "step": 1,
            "action": "observe",
            "patched": false,
            "avg_err": 0.5,
            "goal": "g"
        });
        let line2 = serde_json::json!({
            "step": 2,
            "action": "stabilize",
            "patched": true,
            "avg_err": 0.3,
            "goal": "g"
        });
        writeln!(f, "{line1}").unwrap();
        writeln!(f, "{line2}").unwrap();
        let sum = replay_trajectory_file(&path, 10).unwrap();
        assert_eq!(sum.rows, 2);
        assert_eq!(sum.patches, 1);
        assert!((sum.first_avg_err.unwrap() - 0.5).abs() < 1e-9);
        assert!((sum.last_avg_err.unwrap() - 0.3).abs() < 1e-9);
        assert_eq!(sum.tail.len(), 2);
        assert!(sum.tail.iter().all(|row| row.l2_decision.is_none()));
        let _ = std::fs::remove_file(&path);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// Outcome reported for an externally executed step.
pub enum ExternalOutcome {
    /// The external action was accepted and improved the measured outcome.
    AcceptedAndImproved,
    /// The external action degraded the measured outcome.
    Degraded,
    /// The external action timed out or was skipped.
    TimeoutOrSkipped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
/// External measurements supplied for one closed-loop step.
pub struct StepTelemetry {
    /// Identifier assigned to this external step.
    pub step_id: u64,
    /// Prediction error observed for this step.
    pub prediction_error: f64,
    /// Risk measured while executing this step.
    pub observed_risk: f64,
    /// Recent signal samples used by the controller when evaluating feedback.
    pub signal_window: Vec<f64>,
    /// Outcome of the preceding external step, when known.
    pub last_outcome: Option<ExternalOutcome>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
/// Single named policy-parameter update.
pub struct ParamPatch {
    /// Name used to identify this parameter or action.
    pub name: String,
    /// Parameter value before the proposed update.
    pub old_value: f64,
    /// Parameter value after the proposed update.
    pub new_value: f64,
    /// Difference between `new_value` and `old_value`.
    pub delta: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
/// Serialized payload describing a proposed rule update.
pub struct RulePatchPayload {
    /// Identifier assigned to this proposed rule patch.
    pub patch_id: String,
    /// Whether to evaluate the patch in shadow mode without applying it.
    pub shadow_only: bool,
    /// Name of the rule targeted by the patch.
    pub target_rule: String,
    /// Proposed change to the target rule's weight.
    pub delta_weight: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    /// Parameter changes bundled with this rule patch.
    pub param_updates: Vec<ParamPatch>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
/// L2 policy and stability data supplied to the control plane.
pub struct L2PriorPayload {
    /// Whether the L2 controller detected a regime change.
    pub regime_detected: bool,
    /// Whether historical evidence is being discounted.
    pub history_discount_enabled: bool,
    /// Per-action prior biases used by the KL-regularized policy.
    pub kl_prior_bias: Vec<f64>,
    #[serde(default)]
    /// Whether L2 is currently in a fixed-point regime.
    pub in_fixed_point: bool,
    #[serde(default)]
    /// Current Lyapunov stability potential.
    pub lyapunov_potential: f64,
    #[serde(default)]
    /// Whether the Lyapunov monitor vetoed the proposed update.
    pub lyapunov_veto: bool,
    #[serde(default)]
    /// L2 learning-rate parameter.
    pub alpha: f64,
    #[serde(default)]
    /// L2 regularization parameter.
    pub beta: f64,
    #[serde(default)]
    /// Identifier of the expert selected by the L2 controller.
    pub selected_expert: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
/// Control decisions returned to an external closed-loop host.
pub struct ControlDirective {
    /// Identifier of the step to which this directive applies.
    pub step_id: u64,
    /// L1 gate decision governing whether a proposed update may proceed.
    pub l1_gate: L1RuntimeGate,
    /// Whether the host should keep its current policy unchanged.
    pub keep_steady: bool,
    /// Optional L1 rule update proposed for the host.
    pub rule_patch: Option<RulePatchPayload>,
    /// Optional L2 prior and stability data for the host.
    pub l2_prior: Option<L2PriorPayload>,
    /// Checkpoint identifier requested for rollback, when present.
    pub rollback_to_checkpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// UUID of the checkpoint associated with this directive, when present.
    pub checkpoint_uuid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// UUID of the checkpoint to restore during rollback, when present.
    pub rollback_checkpoint_uuid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Current values of named active parameters, when supplied.
    pub active_params: Option<BTreeMap<String, f64>>,
}

/// Interface for a kernel that accepts internal steps or external telemetry.
pub trait ClosedLoopKernel {
    /// Error returned when a step cannot be processed.
    type Error;

    /// Returns the layer switches currently used by the kernel.
    fn switches(&self) -> LayerSwitches;

    /// Runs one step using the kernel's internal world adapters.
    fn step_internal(&mut self) -> std::result::Result<ControlDirective, Self::Error>;

    /// Processes one externally measured step and returns the resulting control directive.
    fn step_external(
        &mut self,
        telemetry: StepTelemetry,
    ) -> std::result::Result<ControlDirective, Self::Error>;
}
/// Resolves the effective value from the supplied inputs.
pub fn resolve_l1_gate(
    switches: LayerSwitches,
    blocked_by_l2: bool,
    shadow_mode: bool,
) -> L1RuntimeGate {
    if !switches.l1 {
        L1RuntimeGate::Disabled
    } else if blocked_by_l2 {
        L1RuntimeGate::BlockedByL2
    } else if shadow_mode {
        L1RuntimeGate::ShadowOnly
    } else {
        L1RuntimeGate::Active
    }
}

fn build_l2_prior(
    l2_result: &L2Result,
    regime_detected: bool,
    history_discount_enabled: bool,
) -> L2PriorPayload {
    L2PriorPayload {
        regime_detected,
        history_discount_enabled,
        kl_prior_bias: l2_result.l2_policy.expert_probabilities.to_vec(),
        in_fixed_point: l2_result.in_fixed_point,
        lyapunov_potential: l2_result.lyapunov_potential,
        lyapunov_veto: l2_result.lyapunov_veto,
        alpha: l2_result.alpha,
        beta: l2_result.beta,
        selected_expert: l2_result.selected_expert.clone(),
    }
}
/// Compute a bounded `[0.25, 1.0]` step-size damping factor from L2 stability
/// metrics (`lyapunov_potential` and `alpha`). Higher potential dampens
/// multi-parameter L1 steps to prevent overshoot; returns `1.0` when L2 is off.
pub fn l2_step_damping(l2_prior: Option<&L2PriorPayload>) -> f64 {
    match l2_prior {
        Some(prior) => {
            let pot = if prior.lyapunov_potential.is_finite() && prior.lyapunov_potential > 0.0 {
                prior.lyapunov_potential
            } else {
                0.0
            };
            let alpha = if prior.alpha.is_finite() && prior.alpha > 0.0 {
                prior.alpha
            } else {
                0.0
            };
            (1.0 / (1.0 + pot + 0.5 * alpha)).clamp(0.25, 1.0)
        }
        None => 1.0,
    }
}
/// Stateful coordinator for running the kernel with internal or external telemetry.
///
/// The session retains layer switches, cooldown state, and external-step bookkeeping between
/// calls. Create it from a kernel and a [`KernelConfig`], then invoke one of the
/// [`ClosedLoopKernel`] step methods.
///
/// # Examples
///
/// ```
/// use omega_cognitive_kernel::{
///     api::{ClosedLoopKernel, ClosedLoopSession},
///     persist::MemoryStateStore,
///     Kernel, KernelConfig,
/// };
///
/// fn main() -> omega_cognitive_kernel::Result<()> {
///     let config = KernelConfig::default();
///     let kernel = Kernel::open_with_store(Box::new(MemoryStateStore::new()))?;
///     let mut session = ClosedLoopSession::from_kernel(kernel, &config);
///     assert!(session.switches().l0);
///
///     let directive = session.step_internal().expect("internal step succeeds");
///     assert!(directive.step_id > 0);
///     assert!(directive.keep_steady);
///     Ok(())
/// }
/// ```
pub struct ClosedLoopSession<
    O = MultiModalObserver,
    D = ConstrainedDecisionMaker,
    E = SandboxedExecutor,
> where
    O: Observer,
    D: crate::l0::decision::DecisionMaker,
    E: Executor,
{
    /// Kernel instance managed by this session.
    pub kernel: Kernel<O, D, E>,
    switches: LayerSwitches,
    cooldown: CooldownTracker,
    shadow_mode: bool,
    error_threshold: f64,
    max_risk: f64,
    default_goal: String,
    last_external_step_id: Option<u64>,
    last_checkpoint_id: Option<String>,
    last_checkpoint_uuid: Option<String>,
    policy_schema: Option<PolicySchema>,
    current_params: Option<BTreeMap<String, f64>>,
    last_checkpoint_params: Option<BTreeMap<String, f64>>,
}

impl<O, D, E> ClosedLoopSession<O, D, E>
where
    O: Observer,
    D: crate::l0::decision::DecisionMaker,
    E: Executor,
{
    /// Creates a session from a kernel and configuration, restoring saved loop state when present.
    pub fn from_kernel(kernel: Kernel<O, D, E>, config: &KernelConfig) -> Self {
        let (
            cooldown,
            last_external_step_id,
            last_checkpoint_id,
            last_checkpoint_uuid,
            mut current_params,
            last_checkpoint_params,
        ) = if let Some(ref ext) = kernel.external_loop_state {
            (
                ext.cooldown.clone(),
                ext.last_external_step_id,
                ext.last_checkpoint_id.clone(),
                ext.last_checkpoint_uuid.clone(),
                ext.current_params.clone(),
                ext.last_checkpoint_params.clone(),
            )
        } else {
            (
                CooldownTracker::new(config.min_steps_between_patches),
                None,
                None,
                None,
                None,
                None,
            )
        };
        if current_params.is_none() {
            if let Some(ref schema) = config.policy_schema {
                current_params = Some(schema.initial_values());
            }
        }
        Self {
            kernel,
            switches: config.effective_switches(),
            cooldown,
            shadow_mode: config.l1_shadow_mode,
            error_threshold: config.error_threshold,
            max_risk: config.max_risk,
            default_goal: config
                .default_goal
                .clone()
                .unwrap_or_else(|| String::from("closed_loop_step")),
            last_external_step_id,
            last_checkpoint_id,
            last_checkpoint_uuid,
            policy_schema: config.policy_schema.clone(),
            current_params,
            last_checkpoint_params,
        }
    }

    /// Returns the cooldown tracker used to limit consecutive policy updates.
    pub fn cooldown(&self) -> &CooldownTracker {
        &self.cooldown
    }
}

impl<O, D, E> ClosedLoopKernel for ClosedLoopSession<O, D, E>
where
    O: Observer,
    D: crate::l0::decision::DecisionMaker,
    E: Executor,
{
    type Error = OmegaError;

    fn switches(&self) -> LayerSwitches {
        self.switches
    }

    fn step_internal(&mut self) -> std::result::Result<ControlDirective, Self::Error> {
        let mode = self
            .switches
            .validate()
            .map_err(|e| OmegaError::Config(String::from(e)))?;
        if mode != LoopMode::InternalWorld {
            return Err(OmegaError::Config(String::from(
                "step_internal requires L0 to be enabled in LayerSwitches",
            )));
        }

        let res = self.kernel.inner.run_once(&self.default_goal)?;
        let l1_gate = resolve_l1_gate(self.switches, res.l1_blocked_by_l2, self.shadow_mode);
        let l2_prior = if self.switches.l2 {
            Some(build_l2_prior(
                &res.l2,
                res.l1_blocked_by_l2,
                self.kernel.inner.l2.enabled,
            ))
        } else {
            None
        };

        Ok(ControlDirective {
            step_id: self.kernel.inner.total_steps,
            l1_gate,
            keep_steady: l1_gate != L1RuntimeGate::Active,
            rule_patch: None,
            l2_prior,
            rollback_to_checkpoint: None,
            checkpoint_uuid: None,
            rollback_checkpoint_uuid: None,
            active_params: self.current_params.clone(),
        })
    }

    fn step_external(
        &mut self,
        telemetry: StepTelemetry,
    ) -> std::result::Result<ControlDirective, Self::Error> {
        let mode = self
            .switches
            .validate()
            .map_err(|e| OmegaError::Config(String::from(e)))?;
        if mode != LoopMode::ExternalTelemetry {
            return Err(OmegaError::Config(String::from(
                "step_external requires L0 to be disabled in LayerSwitches",
            )));
        }

        // Custom StateStore implementations persist snapshots only; they do not
        // provide durable audit/checkpoint storage. Fail before mutating the loop.
        if self.kernel.has_custom_state_store() {
            return Err(OmegaError::Config(String::from(
                "external telemetry requires file-backed audit and checkpoint storage; custom StateStore is unsupported",
            )));
        }

        if let Some(prev) = self.last_external_step_id {
            if telemetry.step_id <= prev {
                let audit = AuditLog::beside_state(&self.kernel.state_path);
                audit.append_with_privacy_and_max_bytes(
                    AuditEvent::ExternalStepDuplicate {
                        step_id: telemetry.step_id,
                        last_step_id: prev,
                    },
                    self.kernel.redact_user_content,
                    self.kernel.audit_max_bytes,
                )?;
                return Ok(ControlDirective {
                    step_id: telemetry.step_id,
                    l1_gate: resolve_l1_gate(self.switches, false, self.shadow_mode),
                    keep_steady: true,
                    rule_patch: None,
                    l2_prior: None,
                    rollback_to_checkpoint: None,
                    checkpoint_uuid: None,
                    rollback_checkpoint_uuid: None,
                    active_params: self.current_params.clone(),
                });
            }
        }
        self.last_external_step_id = Some(telemetry.step_id);
        self.cooldown.tick();

        let mut rollback_to_checkpoint = None;
        let mut rollback_checkpoint_uuid = None;
        match telemetry.last_outcome {
            Some(ExternalOutcome::AcceptedAndImproved) => {
                self.cooldown.record_improved();
                if self.switches.l2 {
                    let reward = (1.0 - telemetry.prediction_error).clamp(0.0, 1.0);
                    self.kernel.observe_l2_feedback(
                        reward,
                        telemetry.prediction_error,
                        false,
                        0.2,
                        [0.5, 0.5],
                    );
                }
            }
            Some(ExternalOutcome::Degraded) => {
                self.cooldown.record_rollback();
                rollback_to_checkpoint = self.last_checkpoint_id.clone();
                if let Some(ref prev_params) = self.last_checkpoint_params {
                    self.current_params = Some(prev_params.clone());
                }
                rollback_checkpoint_uuid = self.last_checkpoint_uuid.clone();
                if self.switches.l2 {
                    self.kernel.observe_l2_feedback(
                        0.0,
                        telemetry.prediction_error,
                        true,
                        -0.35,
                        [0.5, 0.5],
                    );
                }
            }
            Some(ExternalOutcome::TimeoutOrSkipped) | None => {}
        }

        let (blocked_by_l2, l2_prior) = if self.switches.l2 {
            let l2_res = self.kernel.inner.step_l2_from_telemetry(
                telemetry.step_id,
                telemetry.prediction_error,
                &self.default_goal,
            )?;
            let spectral_regime = l2_res
                .spectral_output
                .is_some_and(|output| output.regime_detected);
            let blocked = l2_res.in_fixed_point
                || l2_res.lyapunov_veto
                || spectral_regime
                || telemetry.prediction_error < self.error_threshold;
            let prior = build_l2_prior(&l2_res, blocked, blocked);
            (blocked, Some(prior))
        } else {
            (false, None)
        };
        let l1_gate = resolve_l1_gate(self.switches, blocked_by_l2, self.shadow_mode);

        let can_emit_patch = matches!(l1_gate, L1RuntimeGate::Active | L1RuntimeGate::ShadowOnly)
            && self.cooldown.can_patch(
                telemetry.prediction_error,
                self.error_threshold,
                telemetry.observed_risk,
                self.max_risk,
            );
        let mut created_checkpoint_uuid = None;
        let rule_patch = if can_emit_patch {
            if l1_gate == L1RuntimeGate::Active {
                self.cooldown.mark_patched();
                self.last_checkpoint_id = Some(format!("ckpt-{}", telemetry.step_id));
                if self.kernel.autosave && self.kernel.auto_checkpoint_on_patch {
                    let meta = self
                        .kernel
                        .checkpoint(&format!("external-step-{}", telemetry.step_id))?;
                    let id_str = meta.id.to_string();
                    created_checkpoint_uuid = Some(id_str.clone());
                    self.last_checkpoint_uuid = Some(id_str);
                }
            }
            let param_updates = if let Some(ref schema) = self.policy_schema {
                if schema.validate().is_ok() {
                    let excess = ((telemetry.prediction_error - self.error_threshold)
                        / (1.0 - self.error_threshold).max(1e-6))
                    .clamp(0.1, 1.0);
                    let damping = l2_step_damping(l2_prior.as_ref());
                    let base_params = self
                        .current_params
                        .clone()
                        .unwrap_or_else(|| schema.initial_values());
                    let mut next_params = base_params.clone();
                    let mut updates = Vec::with_capacity(schema.params.len());
                    for spec in &schema.params {
                        let old_val = base_params.get(&spec.name).copied().unwrap_or(spec.initial);
                        let sign = match spec.direction {
                            PatchDirection::IncreaseOnError => 1.0,
                            PatchDirection::DecreaseOnError => -1.0,
                        };
                        let new_val = (old_val + sign * spec.max_step * excess * damping)
                            .clamp(spec.min, spec.max);
                        next_params.insert(spec.name.clone(), new_val);
                        updates.push(ParamPatch {
                            name: spec.name.clone(),
                            old_value: old_val,
                            new_value: new_val,
                            delta: new_val - old_val,
                        });
                    }
                    if l1_gate == L1RuntimeGate::Active {
                        self.last_checkpoint_params = Some(base_params);
                        self.current_params = Some(next_params);
                    }
                    updates
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
            Some(RulePatchPayload {
                patch_id: format!("patch-{}", telemetry.step_id),
                shadow_only: l1_gate == L1RuntimeGate::ShadowOnly,
                target_rule: String::from("external_policy_weight"),
                delta_weight: -telemetry.prediction_error * 0.1,
                param_updates,
            })
        } else {
            None
        };
        let audit = AuditLog::beside_state(&self.kernel.state_path);
        if let Some(ref ckpt_id) = rollback_to_checkpoint {
            audit.append_with_privacy_and_max_bytes(
                AuditEvent::ExternalRollback {
                    step_id: telemetry.step_id,
                    checkpoint_id: ckpt_id.clone(),
                    consecutive_rollbacks: self.cooldown.consecutive_rollbacks(),
                    next_cooldown: self.cooldown.current_cooldown(),
                },
                self.kernel.redact_user_content,
                self.kernel.audit_max_bytes,
            )?;
        }
        audit.append_with_privacy_and_max_bytes(
            AuditEvent::ExternalStep {
                step_id: telemetry.step_id,
                prediction_error: telemetry.prediction_error,
                observed_risk: telemetry.observed_risk,
                l1_gate: format!("{l1_gate:?}"),
                keep_steady: rule_patch.is_none(),
                patch_id: rule_patch.as_ref().map(|p| p.patch_id.clone()),
            },
            self.kernel.redact_user_content,
            self.kernel.audit_max_bytes,
        )?;
        self.kernel.external_loop_state = Some(ExternalLoopState {
            last_external_step_id: self.last_external_step_id,
            cooldown: self.cooldown.clone(),
            last_checkpoint_id: self.last_checkpoint_id.clone(),
            last_checkpoint_uuid: self.last_checkpoint_uuid.clone(),
            current_params: self.current_params.clone(),
            last_checkpoint_params: self.last_checkpoint_params.clone(),
        });
        if self.kernel.autosave {
            self.kernel.save()?;
        }

        Ok(ControlDirective {
            step_id: telemetry.step_id,
            l1_gate,
            keep_steady: rule_patch.is_none(),
            rule_patch,
            l2_prior,
            rollback_to_checkpoint,
            checkpoint_uuid: created_checkpoint_uuid,
            rollback_checkpoint_uuid,
            active_params: self.current_params.clone(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
/// Identifies a supported loop benchmark scenario.
pub enum LoopBenchmarkScenario {
    /// Variant representing steady.
    Steady,
    /// Variant representing shift.
    Shift,
    /// Variant representing noisy.
    Noisy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
/// Data structure representing loop preset benchmark row.
pub struct LoopPresetBenchmarkRow {
    /// Preset for this value.
    pub preset: String,
    /// Mode for this value.
    pub mode: String,
    /// Number of steps completed by the run.
    pub steps: u32,
    /// Mean error for this value.
    pub mean_error: f64,
    /// Patches emitted for this value.
    pub patches_emitted: u32,
    /// Rollbacks for this value.
    pub rollbacks: u32,
    /// Number of steady.
    pub steady_steps: u32,
    /// Average step us.
    pub avg_step_us: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
/// Report of loop matrix benchmark.
pub struct LoopMatrixBenchmarkReport {
    /// Scenario for this value.
    pub scenario: LoopBenchmarkScenario,
    /// Steps per preset for this value.
    pub steps_per_preset: u32,
    /// Collection of rows.
    pub rows: Vec<LoopPresetBenchmarkRow>,
}

fn scenario_telemetry(scenario: LoopBenchmarkScenario, step: u32, total: u32) -> StepTelemetry {
    let idx = step as f64;
    let third = (total / 3).max(1);
    let (err, risk, outcome) = match scenario {
        LoopBenchmarkScenario::Steady => (0.06 + 0.02 * (idx * 0.5).sin().abs(), 0.10, None),
        LoopBenchmarkScenario::Shift => {
            if step <= third {
                (0.08, 0.10, None)
            } else if step <= third.saturating_mul(2) {
                let out = match step.cmp(&(third + 2)) {
                    std::cmp::Ordering::Less => None,
                    std::cmp::Ordering::Equal => Some(ExternalOutcome::Degraded),
                    std::cmp::Ordering::Greater => Some(ExternalOutcome::AcceptedAndImproved),
                };
                (0.62, 0.22, out)
            } else {
                (0.12, 0.12, Some(ExternalOutcome::AcceptedAndImproved))
            }
        }
        LoopBenchmarkScenario::Noisy => {
            let err = if step.is_multiple_of(2) { 0.68 } else { 0.24 };
            let risk = if step.is_multiple_of(5) { 0.80 } else { 0.25 };
            let out = if step > 1 && step.is_multiple_of(3) {
                Some(ExternalOutcome::Degraded)
            } else {
                None
            };
            (err, risk, out)
        }
    };
    StepTelemetry {
        step_id: u64::from(step),
        prediction_error: err,
        observed_risk: risk,
        signal_window: vec![err],
        last_outcome: outcome,
    }
}

/// Runs run closed loop matrix benchmark and returns its result.
pub fn run_closed_loop_matrix_benchmark(
    scenario: LoopBenchmarkScenario,
    steps: u32,
) -> LoopMatrixBenchmarkReport {
    let steps_clamped = steps.max(1);
    let presets = [
        ("deterministic", LoopPreset::Deterministic),
        ("hot_patcher", LoopPreset::HotPatcher),
        ("meta_guard", LoopPreset::MetaGuard),
        ("fast_adapt", LoopPreset::FastAdapt),
        ("steady_prior", LoopPreset::SteadyPrior),
        ("control_plane", LoopPreset::ControlPlane),
        ("full_kernel", LoopPreset::FullKernel),
    ];

    let base_dir = std::env::temp_dir().join(format!(
        "omega-bench-loops-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::create_dir_all(&base_dir);

    let mut rows = Vec::with_capacity(presets.len());
    for (name, preset) in presets {
        let cfg = KernelConfig::default().with_loop_preset(preset);
        let mode = cfg
            .effective_switches()
            .validate()
            .unwrap_or(LoopMode::InternalWorld);
        let state_path = base_dir.join(format!("{name}.json"));
        let mut kernel = DefaultKernel::with_state_path(state_path);
        kernel.autosave = false;
        kernel.dump_trajectory = false;
        let mut session = ClosedLoopSession::from_kernel(kernel, &cfg);

        let start = std::time::Instant::now();
        let mut err_sum = 0.0;
        let mut patches_emitted = 0u32;
        let mut rollbacks = 0u32;
        let mut steady_steps = 0u32;

        for step in 1..=steps_clamped {
            let directive = match mode {
                LoopMode::InternalWorld => {
                    let res = session.step_internal();
                    err_sum += session.kernel.inner.l0.memory.cas.avg_prediction_error;
                    res.ok()
                }
                LoopMode::ExternalTelemetry => {
                    let tel = scenario_telemetry(scenario, step, steps_clamped);
                    err_sum += tel.prediction_error;
                    session.step_external(tel).ok()
                }
            };
            if let Some(d) = directive {
                if d.rule_patch.is_some() {
                    patches_emitted += 1;
                }
                if d.rollback_to_checkpoint.is_some() {
                    rollbacks += 1;
                }
                if d.keep_steady {
                    steady_steps += 1;
                }
            }
        }

        let elapsed_us = start.elapsed().as_secs_f64() * 1_000_000.0;
        rows.push(LoopPresetBenchmarkRow {
            preset: String::from(name),
            mode: match mode {
                LoopMode::InternalWorld => String::from("internal"),
                LoopMode::ExternalTelemetry => String::from("external"),
            },
            steps: steps_clamped,
            mean_error: err_sum / f64::from(steps_clamped),
            patches_emitted,
            rollbacks,
            steady_steps,
            avg_step_us: elapsed_us / f64::from(steps_clamped),
        });
    }

    let _ = std::fs::remove_dir_all(&base_dir);
    LoopMatrixBenchmarkReport {
        scenario,
        steps_per_preset: steps_clamped,
        rows,
    }
}
