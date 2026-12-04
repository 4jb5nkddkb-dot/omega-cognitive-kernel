use omega_cognitive_kernel::api::{
    ClosedLoopKernel, ClosedLoopSession, DefaultKernel, ExternalOutcome, StepTelemetry,
};
use omega_cognitive_kernel::audit::{AuditEvent, AuditLog};
use omega_cognitive_kernel::checkpoint::CheckpointStore;
use omega_cognitive_kernel::config::{KernelConfig, LoopPreset};
use omega_cognitive_kernel::persist::{FileStateStore, KernelSnapshot, StateStore};
use omega_cognitive_kernel::OmegaError;
use std::path::{Path, PathBuf};

struct TestDir(PathBuf);

impl TestDir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "omega-external-recovery-{tag}-{}-{}",
            std::process::id(),
            omega_cognitive_kernel::new_uuid()
        ));
        std::fs::create_dir_all(&path).expect("create test directory");
        Self(path)
    }

    fn state(&self) -> PathBuf {
        self.0.join("state.json")
    }

    fn journal(&self, step_id: u64) -> PathBuf {
        self.0
            .join("state.json.external-journal")
            .join(format!("{step_id}.jsonl"))
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn telemetry(step_id: u64) -> StepTelemetry {
    StepTelemetry {
        step_id,
        prediction_error: 0.75,
        observed_risk: 0.20,
        signal_window: vec![0.75],
        last_outcome: None,
    }
}

fn session(path: &Path, config: &KernelConfig) -> ClosedLoopSession {
    let mut kernel = DefaultKernel::with_state_path(path);
    kernel.set_autosave(true);
    kernel.set_dump_trajectory(false);
    ClosedLoopSession::from_kernel(kernel, config)
}

fn reopen(path: &Path, config: &KernelConfig) -> ClosedLoopSession {
    let kernel = DefaultKernel::open(path.to_str()).expect("reopen kernel");
    ClosedLoopSession::from_kernel(kernel, config)
}

fn journal_rows(path: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(path)
        .expect("read journal")
        .lines()
        .map(|line| serde_json::from_str(line).expect("decode journal row"))
        .collect()
}

fn write_journal_rows(path: &Path, rows: &[serde_json::Value]) {
    let mut text = String::new();
    for row in rows {
        text.push_str(&serde_json::to_string(row).expect("encode journal row"));
        text.push('\n');
    }
    std::fs::write(path, text).expect("replace journal fixture");
}

fn load(path: &Path) -> KernelSnapshot {
    FileStateStore::new(path)
        .load_snapshot()
        .expect("load snapshot")
        .expect("snapshot exists")
}

fn external_audit_count(path: &Path) -> usize {
    AuditLog::beside_state(path)
        .read_all()
        .expect("read audit")
        .iter()
        .filter(|record| matches!(record.event, AuditEvent::ExternalStep { .. }))
        .count()
}

#[test]
fn completed_journal_recovers_an_evicted_response_without_relearning() {
    let dir = TestDir::new("evicted-response");
    let config = KernelConfig::default().with_loop_preset(LoopPreset::HotPatcher);
    let mut first_session = session(&dir.state(), &config);
    let original = first_session
        .step_external(telemetry(1))
        .expect("original external step");
    drop(first_session);

    // Bound the snapshot cache without deleting the durable operation journal.
    for step_id in 2..=1025 {
        let mut next = reopen(&dir.state(), &config);
        next.step_external(StepTelemetry {
            step_id,
            ..telemetry(step_id)
        })
        .expect("advance retained response window");
    }
    // The response journal is independent of later controller state and the
    // in-memory replay cache. Replaying an old ID must not roll back learning.
    let current = load(&dir.state());
    assert_eq!(
        current
            .external_loop
            .as_ref()
            .unwrap()
            .last_external_step_id,
        Some(1025)
    );
    let rows = journal_rows(&dir.journal(1));
    assert_eq!(rows.len(), 4);
    let mut recovered = session(&dir.state(), &config);
    assert_eq!(
        recovered
            .step_external(telemetry(1))
            .expect("recover original response"),
        original
    );
    assert_eq!(external_audit_count(&dir.state()), 1025);
    assert_eq!(
        load(&dir.state()).to_json().expect("snapshot JSON"),
        current.to_json().expect("original snapshot JSON")
    );
    assert_eq!(journal_rows(&dir.journal(1)).len(), 4);
    assert!(
        CheckpointStore::beside_state(&dir.state())
            .list()
            .expect("list bounded checkpoints")
            .len()
            <= 32
    );
}

#[test]
fn saved_snapshot_is_never_overwritten_by_an_incomplete_older_commit() {
    let dir = TestDir::new("newer-snapshot");
    let config = KernelConfig::default().with_loop_preset(LoopPreset::HotPatcher);
    let mut first_session = session(&dir.state(), &config);
    first_session
        .step_external(telemetry(1))
        .expect("original external step");
    drop(first_session);

    let mut second_session = reopen(&dir.state(), &config);
    second_session
        .step_external(StepTelemetry {
            step_id: 2,
            last_outcome: Some(ExternalOutcome::Degraded),
            ..telemetry(2)
        })
        .expect("newer committed step");
    let newer_state = std::fs::read_to_string(dir.state()).expect("read newer state");
    let rows = journal_rows(&dir.journal(1));
    assert_eq!(rows.len(), 4);
    write_journal_rows(&dir.journal(1), &rows[..2]);
    let mut recovered = session(&dir.state(), &config);
    assert!(matches!(
        recovered.step_external(telemetry(1)),
        Err(OmegaError::ExternalStepCommitIncomplete { step_id: 1, .. })
    ));
    assert_eq!(
        std::fs::read_to_string(dir.state()).expect("read preserved state"),
        newer_state
    );
}

#[test]
fn missing_snapshot_commit_requires_reconciliation() {
    let dir = TestDir::new("missing-snapshot-commit");
    let config = KernelConfig::default().with_loop_preset(LoopPreset::HotPatcher);
    let mut first_session = session(&dir.state(), &config);
    first_session
        .step_external(telemetry(1))
        .expect("original external step");

    let rows = journal_rows(&dir.journal(1));
    let checkpoint = CheckpointStore::beside_state(&dir.state())
        .list()
        .expect("list original checkpoint")
        .into_iter()
        .next()
        .expect("pre-step checkpoint");
    let before = CheckpointStore::beside_state(&dir.state())
        .load_snapshot(checkpoint.id)
        .expect("load exact pre-step snapshot");
    FileStateStore::new(dir.state())
        .save_snapshot(&before)
        .expect("restore pre-step controller state");
    write_journal_rows(&dir.journal(1), &rows[..1]);
    let before_state = std::fs::read_to_string(dir.state()).expect("read pre-step state");

    let mut recovered = session(&dir.state(), &config);
    let result = recovered.step_external(telemetry(1));
    assert!(matches!(
        result,
        Err(OmegaError::ExternalStepCommitIncomplete { step_id: 1, .. })
    ));
    assert_eq!(
        std::fs::read_to_string(dir.state()).expect("state is unchanged"),
        before_state
    );
}

#[test]
fn malformed_journal_fails_closed_without_a_new_directive() {
    let dir = TestDir::new("malformed-journal");
    let config = KernelConfig::default().with_loop_preset(LoopPreset::HotPatcher);
    let mut first_session = session(&dir.state(), &config);
    first_session
        .step_external(telemetry(1))
        .expect("original external step");
    // Removing the final commit marker leaves a recoverable response only when
    // its recorded snapshot is still current.
    std::fs::write(dir.journal(1), b"{\"version\":1,\"step_id\":1").unwrap();
    let before_state = std::fs::read_to_string(dir.state()).expect("read before state");

    let mut recovered = session(&dir.state(), &config);
    assert!(matches!(
        recovered.step_external(telemetry(1)),
        Err(OmegaError::Persist(_))
    ));
    assert_eq!(
        std::fs::read_to_string(dir.state()).expect("state is unchanged"),
        before_state
    );
}

#[test]
fn matching_retries_do_not_add_checkpoints_audit_or_learning() {
    let dir = TestDir::new("retry-no-effects");
    let config = KernelConfig::default().with_loop_preset(LoopPreset::HotPatcher);
    let mut first_session = session(&dir.state(), &config);
    let original = first_session
        .step_external(telemetry(1))
        .expect("original external step");
    let before_state = std::fs::read_to_string(dir.state()).expect("read first state");
    let before_journal = std::fs::read_to_string(dir.journal(1)).expect("read first journal");
    let before_audit = external_audit_count(&dir.state());
    let before_checkpoints: Vec<_> = CheckpointStore::beside_state(&dir.state())
        .list()
        .expect("list checkpoints")
        .into_iter()
        .map(|meta| meta.id)
        .collect();

    let mut recovered = reopen(&dir.state(), &config);
    assert_eq!(
        recovered
            .step_external(telemetry(1))
            .expect("same request and settings"),
        original
    );
    assert_eq!(
        std::fs::read_to_string(dir.state()).expect("read unchanged state"),
        before_state
    );
    assert_eq!(
        std::fs::read_to_string(dir.journal(1)).expect("read unchanged journal"),
        before_journal
    );
    assert_eq!(external_audit_count(&dir.state()), before_audit);
    assert_eq!(
        CheckpointStore::beside_state(&dir.state())
            .list()
            .expect("list unchanged checkpoints")
            .into_iter()
            .map(|meta| meta.id)
            .collect::<Vec<_>>(),
        before_checkpoints
    );

    let mut changed_config = config.clone();
    changed_config.error_threshold = 0.4;
    let mut changed = reopen(&dir.state(), &changed_config);
    assert!(matches!(
        changed.step_external(telemetry(1)),
        Err(OmegaError::Config(_))
    ));
}

#[test]
fn responded_journal_is_completed_without_relearning() {
    let dir = TestDir::new("complete-journal");
    let config = KernelConfig::default().with_loop_preset(LoopPreset::HotPatcher);
    let mut first_session = session(&dir.state(), &config);
    let original = first_session
        .step_external(telemetry(1))
        .expect("original external step");
    drop(first_session);
    let rows = journal_rows(&dir.journal(1));
    write_journal_rows(&dir.journal(1), &rows[..2]);
    let before_state = std::fs::read_to_string(dir.state()).expect("read saved state");
    let before_audit = external_audit_count(&dir.state());
    let mut recovered = reopen(&dir.state(), &config);
    assert_eq!(
        recovered
            .step_external(telemetry(1))
            .expect("complete matching recovery"),
        original
    );
    assert_eq!(journal_rows(&dir.journal(1)).len(), 4);
    assert_eq!(external_audit_count(&dir.state()), before_audit);
    assert_eq!(
        std::fs::read_to_string(dir.state()).expect("read preserved state"),
        before_state
    );
}

#[test]
fn in_memory_retry_has_no_side_effects() {
    let dir = TestDir::new("in-memory-retry");
    let config = KernelConfig::default().with_loop_preset(LoopPreset::HotPatcher);
    let mut session = session(&dir.state(), &config);
    let original = session
        .step_external(telemetry(1))
        .expect("original external step");
    let before_audit = external_audit_count(&dir.state());
    let before_cooldown = session.cooldown().clone();
    assert_eq!(
        session.step_external(telemetry(1)).expect("matching retry"),
        original
    );
    assert_eq!(external_audit_count(&dir.state()), before_audit);
    assert_eq!(session.cooldown(), &before_cooldown);
    assert!(matches!(
        session.step_external(StepTelemetry {
            prediction_error: 0.8,
            ..telemetry(1)
        }),
        Err(OmegaError::ExecutionBlocked(_))
    ));
    assert_eq!(session.cooldown(), &before_cooldown);
}

#[test]
fn non_finite_telemetry_is_rejected_before_learning() {
    let dir = TestDir::new("non-finite-input");
    let config = KernelConfig::default().with_loop_preset(LoopPreset::ControlPlane);
    let mut session = session(&dir.state(), &config);
    session
        .step_external(telemetry(1))
        .expect("valid first step");
    let before_state = std::fs::read_to_string(dir.state()).expect("read first state");
    let before_cooldown = session.cooldown().clone();
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let error = session
            .step_external(StepTelemetry {
                step_id: 2,
                prediction_error: bad,
                ..telemetry(2)
            })
            .expect_err("non-finite input must fail");
        assert!(matches!(error, OmegaError::Config(_)));
        assert_eq!(session.cooldown(), &before_cooldown);
        assert_eq!(
            std::fs::read_to_string(dir.state()).expect("read unchanged state"),
            before_state
        );
    }
    assert!(session
        .step_external(StepTelemetry {
            step_id: 2,
            signal_window: vec![0.7, f64::NAN],
            ..telemetry(2)
        })
        .is_err());
    assert_eq!(session.cooldown(), &before_cooldown);
}
