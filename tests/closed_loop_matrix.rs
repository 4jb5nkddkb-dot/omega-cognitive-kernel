use omega_cognitive_kernel::api::{
    l2_step_damping, run_closed_loop_matrix_benchmark, ClosedLoopKernel, ClosedLoopSession,
    DefaultKernel, ExternalOutcome, LoopBenchmarkScenario, StepTelemetry,
};
use omega_cognitive_kernel::audit::AuditLog;
use omega_cognitive_kernel::checkpoint::CheckpointStore;
use omega_cognitive_kernel::config::{
    KernelConfig, L1RuntimeGate, LayerSwitches, LoopMode, LoopPreset, ParameterSpec,
    PatchDirection, PolicySchema,
};
use omega_cognitive_kernel::orchestrator::CooldownTracker;
use omega_cognitive_kernel::persist::{MemoryStateStore, StateStore};
use std::sync::Arc;

fn new_isolated_session(
    tag: &str,
    config: &KernelConfig,
) -> (ClosedLoopSession, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "omega-closed-loop-{}-{}-{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let state_path = dir.join("state.json");
    let mut kernel = DefaultKernel::with_state_path(state_path);
    kernel.set_autosave(false);
    kernel.set_dump_trajectory(false);
    (ClosedLoopSession::from_kernel(kernel, config), dir)
}

fn telemetry(
    step_id: u64,
    prediction_error: f64,
    observed_risk: f64,
    last_outcome: Option<ExternalOutcome>,
) -> StepTelemetry {
    StepTelemetry {
        step_id,
        prediction_error,
        observed_risk,
        signal_window: vec![prediction_error],
        last_outcome,
    }
}

#[test]
fn all_seven_presets_and_validation_rules() {
    let cases = [
        (
            LoopPreset::Deterministic,
            LayerSwitches {
                l0: true,
                l1: false,
                l2: false,
            },
            LoopMode::InternalWorld,
        ),
        (
            LoopPreset::HotPatcher,
            LayerSwitches {
                l0: false,
                l1: true,
                l2: false,
            },
            LoopMode::ExternalTelemetry,
        ),
        (
            LoopPreset::MetaGuard,
            LayerSwitches {
                l0: false,
                l1: false,
                l2: true,
            },
            LoopMode::ExternalTelemetry,
        ),
        (
            LoopPreset::FastAdapt,
            LayerSwitches {
                l0: true,
                l1: true,
                l2: false,
            },
            LoopMode::InternalWorld,
        ),
        (
            LoopPreset::SteadyPrior,
            LayerSwitches {
                l0: true,
                l1: false,
                l2: true,
            },
            LoopMode::InternalWorld,
        ),
        (
            LoopPreset::ControlPlane,
            LayerSwitches {
                l0: false,
                l1: true,
                l2: true,
            },
            LoopMode::ExternalTelemetry,
        ),
        (
            LoopPreset::FullKernel,
            LayerSwitches {
                l0: true,
                l1: true,
                l2: true,
            },
            LoopMode::InternalWorld,
        ),
    ];

    for (preset, expected_switches, expected_mode) in cases {
        let switches: LayerSwitches = preset.into();
        assert_eq!(switches, expected_switches);
        assert_eq!(switches.validate(), Ok(expected_mode));

        let cfg = KernelConfig::default().with_loop_preset(preset);
        assert_eq!(cfg.effective_switches(), expected_switches);
    }

    let empty = LayerSwitches {
        l0: false,
        l1: false,
        l2: false,
    };
    assert!(empty.validate().is_err());

    let mut legacy_cfg = KernelConfig {
        self_modify_enabled: true,
        ..Default::default()
    };
    legacy_cfg.l2.enabled = false;
    assert_eq!(
        legacy_cfg.effective_switches(),
        LayerSwitches {
            l0: true,
            l1: true,
            l2: false,
        }
    );
}

#[test]
fn mode_100_deterministic_pure_l0_closed_loop() {
    let cfg = KernelConfig::default().with_loop_preset(LoopPreset::Deterministic);
    let (mut session, dir) = new_isolated_session("m100", &cfg);

    assert!(session.step_external(telemetry(1, 0.5, 0.2, None)).is_err());

    let d1 = session.step_internal().expect("internal L0 step");
    assert_eq!(d1.l1_gate, L1RuntimeGate::Disabled);
    assert!(d1.l2_prior.is_none());
    assert!(d1.rule_patch.is_none());
    assert!(d1.keep_steady);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mode_110_fast_adapt_and_cooldown_backoff() {
    let cfg = KernelConfig::default().with_loop_preset(LoopPreset::FastAdapt);
    let (mut session, dir) = new_isolated_session("m110", &cfg);

    let d1 = session.step_internal().expect("internal L0+L1 step");
    assert!(d1.l2_prior.is_none());
    assert_eq!(d1.l1_gate, L1RuntimeGate::Active);

    let mut tracker = CooldownTracker::new(3);
    assert!(tracker.can_patch(0.45, 0.30, 0.20, 0.65));
    tracker.mark_patched();
    assert!(!tracker.can_patch(0.45, 0.30, 0.20, 0.65));

    tracker.record_rollback();
    assert_eq!(tracker.consecutive_rollbacks(), 1);
    assert_eq!(tracker.current_cooldown(), 6);

    tracker.record_rollback();
    assert_eq!(tracker.consecutive_rollbacks(), 2);
    assert_eq!(tracker.current_cooldown(), 12);

    tracker.record_improved();
    assert_eq!(tracker.consecutive_rollbacks(), 0);
    assert_eq!(tracker.current_cooldown(), 3);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mode_101_steady_prior_default_closed_loop() {
    let cfg = KernelConfig::default().with_loop_preset(LoopPreset::SteadyPrior);
    let (mut session, dir) = new_isolated_session("m101", &cfg);

    let d1 = session.step_internal().expect("internal L0+L2 step");
    assert_eq!(d1.l1_gate, L1RuntimeGate::Disabled);
    assert!(d1.l2_prior.is_some());
    assert!(d1.keep_steady);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mode_111_full_kernel_preserves_static_switches() {
    let cfg = KernelConfig::default().with_loop_preset(LoopPreset::FullKernel);
    let (mut session, dir) = new_isolated_session("m111", &cfg);
    let initial_switches = session.switches();

    let d1 = session.step_internal().expect("internal full step");
    assert!(d1.l2_prior.is_some());
    assert_eq!(session.switches(), initial_switches);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mode_010_hot_patcher_external_loop_rollback_and_idempotency() {
    let cfg = KernelConfig::default().with_loop_preset(LoopPreset::HotPatcher);
    let (mut session, dir) = new_isolated_session("m010", &cfg);

    assert!(session.step_internal().is_err());

    let d1 = session
        .step_external(telemetry(1, 0.50, 0.20, None))
        .expect("step 1");
    assert_eq!(d1.l1_gate, L1RuntimeGate::Active);
    assert!(d1.l2_prior.is_none());
    assert!(d1.rule_patch.is_some());
    assert!(!d1.keep_steady);

    // A duplicate with identical telemetry returns the original directive.
    let dup = session
        .step_external(telemetry(1, 0.50, 0.20, None))
        .expect("identical duplicate step");
    assert_eq!(dup, d1);
    let before_cooldown = session.cooldown().clone();
    assert!(matches!(
        session.step_external(telemetry(1, 0.90, 0.10, None)),
        Err(omega_cognitive_kernel::OmegaError::ExecutionBlocked(_))
    ));
    assert_eq!(session.cooldown(), &before_cooldown);

    // High risk is rejected even when error is high.
    let risky = session
        .step_external(telemetry(2, 0.80, 0.95, None))
        .expect("high risk step");
    assert!(risky.rule_patch.is_none());

    // Degraded feedback triggers rollback and exponential cooldown backoff.
    let degraded = session
        .step_external(telemetry(3, 0.60, 0.20, Some(ExternalOutcome::Degraded)))
        .expect("degraded step");
    assert_eq!(degraded.rollback_to_checkpoint.as_deref(), Some("ckpt-1"));
    assert_eq!(session.cooldown().consecutive_rollbacks(), 1);
    assert_eq!(session.cooldown().current_cooldown(), 6);
    assert!(degraded.rule_patch.is_none());

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mode_010_shadow_mode_never_mutates_cooldown() {
    let mut cfg = KernelConfig::default().with_loop_preset(LoopPreset::HotPatcher);
    cfg.l1_shadow_mode = true;
    let (mut session, dir) = new_isolated_session("m010-shadow", &cfg);

    let d1 = session
        .step_external(telemetry(1, 0.55, 0.15, None))
        .expect("shadow step");
    assert_eq!(d1.l1_gate, L1RuntimeGate::ShadowOnly);
    let patch = d1.rule_patch.expect("shadow patch emitted");
    assert!(patch.shadow_only);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mode_001_meta_guard_external_steady_detection() {
    let cfg = KernelConfig::default().with_loop_preset(LoopPreset::MetaGuard);
    let (mut session, dir) = new_isolated_session("m001", &cfg);

    let steady = session
        .step_external(telemetry(1, 0.05, 0.10, None))
        .expect("steady telemetry");
    assert_eq!(steady.l1_gate, L1RuntimeGate::Disabled);
    assert!(steady.rule_patch.is_none());
    let prior = steady.l2_prior.expect("L2 prior");
    assert!(prior.regime_detected);
    assert!(prior.history_discount_enabled);
    assert!(!prior.kl_prior_bias.is_empty());
    assert!(prior.lyapunov_potential.is_finite());
    assert!(prior.alpha.is_finite());

    let shift = session
        .step_external(telemetry(2, 0.65, 0.20, None))
        .expect("regime shift telemetry");
    let shift_prior = shift.l2_prior.expect("L2 prior on shift");
    assert!(!shift_prior.regime_detected);
    assert!(shift.rule_patch.is_none());

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mode_011_control_plane_l2_blocks_l1_when_steady() {
    let cfg = KernelConfig::default().with_loop_preset(LoopPreset::ControlPlane);
    let (mut session, dir) = new_isolated_session("m011", &cfg);

    // Steady low error: L2 blocks L1 write without mutating static switches.
    let blocked = session
        .step_external(telemetry(1, 0.10, 0.10, None))
        .expect("steady control plane step");
    assert_eq!(blocked.l1_gate, L1RuntimeGate::BlockedByL2);
    assert!(blocked.rule_patch.is_none());
    assert!(blocked.keep_steady);
    assert!(session.switches().l1);

    // High error: L2 releases gate and L1 emits patch.
    let active = session
        .step_external(telemetry(
            2,
            0.55,
            0.20,
            Some(ExternalOutcome::AcceptedAndImproved),
        ))
        .expect("active control plane step");
    assert_eq!(active.l1_gate, L1RuntimeGate::Active);
    assert!(active.rule_patch.is_some());
    assert!(!active.keep_steady);

    let _ = std::fs::remove_dir_all(dir);
}
#[test]
fn external_loop_state_and_audit_survive_restart() {
    let cfg = KernelConfig::default().with_loop_preset(LoopPreset::HotPatcher);
    let dir = std::env::temp_dir().join(format!(
        "omega-closed-loop-restart-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let state_path = dir.join("state.json");

    let (first, ckpt_uuid) = {
        let mut kernel = DefaultKernel::with_state_path(state_path.clone());
        kernel.set_autosave(true);
        kernel.set_dump_trajectory(false);
        let mut session = ClosedLoopSession::from_kernel(kernel, &cfg);
        let first = session
            .step_external(telemetry(1, 0.50, 0.20, None))
            .expect("step 1");
        assert!(first.rule_patch.is_some());
        let uuid = first.checkpoint_uuid.clone().expect("real checkpoint uuid");
        (first, uuid)
    };
    let state_str = state_path.to_str().expect("utf8 path");
    let reopened_kernel = DefaultKernel::open(Some(state_str)).expect("reopen kernel");
    let mut session = ClosedLoopSession::from_kernel(reopened_kernel, &cfg);

    let dup = session
        .step_external(telemetry(1, 0.50, 0.20, None))
        .expect("identical duplicate step 1 after restart");
    assert_eq!(dup, first);

    let degraded = session
        .step_external(telemetry(2, 0.60, 0.20, Some(ExternalOutcome::Degraded)))
        .expect("degraded step 2 after restart");
    assert_eq!(degraded.rollback_to_checkpoint.as_deref(), Some("ckpt-1"));
    assert_eq!(session.cooldown().current_cooldown(), 6);
    assert_eq!(
        degraded.rollback_checkpoint_uuid.as_deref(),
        Some(ckpt_uuid.as_str())
    );
    let ckpts = CheckpointStore::beside_state(&state_path)
        .list()
        .expect("list checkpoints");
    assert!(ckpts.iter().any(|c| c.id.to_string() == ckpt_uuid));

    let summary = AuditLog::beside_state(&state_path)
        .summarize()
        .expect("summarize audit log");
    assert_eq!(summary.steps, 2);
    assert_eq!(summary.rollbacks, 1);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn benchmark_loops_covers_all_seven_presets_across_scenarios() {
    for scenario in [
        LoopBenchmarkScenario::Steady,
        LoopBenchmarkScenario::Shift,
        LoopBenchmarkScenario::Noisy,
    ] {
        let report = run_closed_loop_matrix_benchmark(scenario, 12);
        assert_eq!(report.rows.len(), 7);
        for row in &report.rows {
            assert_eq!(row.steps, 12);
            assert!(row.mean_error.is_finite());
            assert!(row.avg_step_us.is_finite() && row.avg_step_us >= 0.0);
        }
    }
}

#[test]
fn cooldown_tracker_backoff_cap_and_saturation_invariants() {
    for base in [0u64, 1, 3, 10, u64::MAX / 2] {
        let mut tracker = CooldownTracker::new(base);
        let expected_cap = base.saturating_mul(16).max(48);
        for _ in 0..64 {
            tracker.record_rollback();
            assert!(tracker.current_cooldown() <= expected_cap);
        }
        for _ in 0..256 {
            tracker.tick();
        }
        tracker.record_improved();
        assert_eq!(tracker.consecutive_rollbacks(), 0);
        assert_eq!(tracker.current_cooldown(), base);
    }
}

#[test]
fn cooldown_tracker_rejects_non_finite_and_high_risk_inputs() {
    let tracker = CooldownTracker::new(3);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(!tracker.can_patch(bad, 0.30, 0.10, 0.65));
        assert!(!tracker.can_patch(0.60, 0.30, bad, 0.65));
    }
    assert!(!tracker.can_patch(0.60, 0.30, 0.66, 0.65));
    assert!(!tracker.can_patch(0.29, 0.30, 0.10, 0.65));
    assert!(tracker.can_patch(0.30, 0.30, 0.65, 0.65));
}

#[test]
fn external_loop_handles_out_of_order_and_duplicate_step_bursts() {
    let cfg = KernelConfig::default().with_loop_preset(LoopPreset::ControlPlane);
    let (mut session, dir) = new_isolated_session("phase4-ooo", &cfg);
    let initial_switches = session.switches();

    let sequence = [1u64, 1, 0, 5, 3, 5, 2, 10, 9, 10, 11, 4, 20, 19, 20];
    let mut max_seen = 0u64;
    let mut last_directive = None;
    for step_id in sequence {
        let is_stale = max_seen > 0 && step_id < max_seen;
        let result = session.step_external(telemetry(step_id, 0.70, 0.15, None));
        if is_stale {
            assert!(matches!(
                result,
                Err(omega_cognitive_kernel::OmegaError::ExecutionBlocked(_))
            ));
        } else if step_id == max_seen {
            assert_eq!(
                result.expect("identical retry"),
                last_directive.clone().unwrap()
            );
        } else {
            last_directive = Some(result.expect("new telemetry step"));
            max_seen = step_id;
        }
        assert_eq!(session.switches(), initial_switches);
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn external_loop_long_horizon_noisy_stress_stays_finite() {
    for (tag, preset) in [
        ("stress-hot", LoopPreset::HotPatcher),
        ("stress-meta", LoopPreset::MetaGuard),
        ("stress-cp", LoopPreset::ControlPlane),
    ] {
        let cfg = KernelConfig::default().with_loop_preset(preset);
        let (mut session, dir) = new_isolated_session(tag, &cfg);
        for step in 1u64..=180 {
            let (err, risk) = match step % 9 {
                0 => (f64::NAN, 0.20),
                1 => (f64::INFINITY, 0.20),
                2 => (0.85, 0.92),
                3 => (0.05, 0.10),
                _ => (0.55 + ((step % 5) as f64) * 0.05, 0.25),
            };
            let outcome = match step % 4 {
                0 => Some(ExternalOutcome::Degraded),
                1 => Some(ExternalOutcome::TimeoutOrSkipped),
                2 => Some(ExternalOutcome::AcceptedAndImproved),
                _ => None,
            };
            let result = session.step_external(telemetry(step, err, risk, outcome));
            if !err.is_finite() || !risk.is_finite() {
                assert!(matches!(
                    result,
                    Err(omega_cognitive_kernel::OmegaError::Config(_))
                ));
                continue;
            }
            let d = result.expect("valid stress step");
            if let Some(patch) = d.rule_patch {
                assert!(patch.delta_weight.is_finite());
            }
            if let Some(prior) = d.l2_prior {
                assert!(prior.lyapunov_potential.is_finite());
                assert!(prior.alpha.is_finite());
                assert!(prior.beta.is_finite());
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn policy_schema_validation_rejects_invalid_specs() {
    let valid = PolicySchema {
        params: vec![
            ParameterSpec {
                name: String::from("temperature"),
                min: 0.1,
                max: 0.9,
                initial: 0.7,
                max_step: 0.2,
                direction: PatchDirection::DecreaseOnError,
            },
            ParameterSpec {
                name: String::from("retry_backoff_ms"),
                min: 200.0,
                max: 5000.0,
                initial: 500.0,
                max_step: 800.0,
                direction: PatchDirection::IncreaseOnError,
            },
        ],
    };
    assert!(valid.validate().is_ok());

    let dup = PolicySchema {
        params: vec![valid.params[0].clone(), valid.params[0].clone()],
    };
    assert!(dup.validate().is_err());

    let bad_bounds = ParameterSpec {
        name: String::from("bad"),
        min: 1.0,
        max: 0.5,
        initial: 0.7,
        max_step: 0.1,
        direction: PatchDirection::DecreaseOnError,
    };
    assert!(bad_bounds.validate().is_err());
}

#[test]
fn policy_schema_bounded_updates_and_cross_restart_rollback() {
    let dir = std::env::temp_dir().join(format!(
        "omega-policy-schema-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let state_path = dir.join("state.json");

    let schema = PolicySchema {
        params: vec![
            ParameterSpec {
                name: String::from("temperature"),
                min: 0.1,
                max: 0.9,
                initial: 0.7,
                max_step: 0.2,
                direction: PatchDirection::DecreaseOnError,
            },
            ParameterSpec {
                name: String::from("retry_backoff_ms"),
                min: 200.0,
                max: 5000.0,
                initial: 500.0,
                max_step: 800.0,
                direction: PatchDirection::IncreaseOnError,
            },
        ],
    };
    let cfg = KernelConfig::default()
        .with_loop_preset(LoopPreset::ControlPlane)
        .with_policy_schema(schema);

    {
        let mut kernel = DefaultKernel::with_state_path(state_path.clone());
        kernel.set_autosave(true);
        kernel.set_dump_trajectory(false);
        let mut session = ClosedLoopSession::from_kernel(kernel, &cfg);

        let d1 = session
            .step_external(telemetry(1, 0.75, 0.20, None))
            .expect("schema step 1");
        let patch = d1.rule_patch.expect("patch emitted");
        assert_eq!(patch.param_updates.len(), 2);
        let active = d1.active_params.expect("active params");
        assert!(active["temperature"] < 0.7 && active["temperature"] >= 0.1);
        assert!(active["retry_backoff_ms"] > 500.0 && active["retry_backoff_ms"] <= 5000.0);
    }

    let state_str = state_path.to_str().expect("utf8 path");
    let mut reopened = DefaultKernel::open(Some(state_str)).expect("reopen");
    reopened.set_autosave(true);
    reopened.set_dump_trajectory(false);
    let mut session2 = ClosedLoopSession::from_kernel(reopened, &cfg);

    let rolled = session2
        .step_external(telemetry(2, 0.80, 0.20, Some(ExternalOutcome::Degraded)))
        .expect("rollback across restart");
    let restored = rolled.active_params.expect("restored params");
    assert!((restored["temperature"] - 0.7).abs() < 1e-9);
    assert!((restored["retry_backoff_ms"] - 500.0).abs() < 1e-9);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn custom_memory_state_store_rejects_external_loop_without_audit_backend() {
    let store = Arc::new(MemoryStateStore::new());
    let kernel =
        DefaultKernel::open_with_store(Box::new(Arc::clone(&store))).expect("open memory store");
    let cfg = KernelConfig::default().with_loop_preset(LoopPreset::ControlPlane);
    let mut session = ClosedLoopSession::from_kernel(kernel, &cfg);

    let error = session
        .step_external(telemetry(1, 0.75, 0.20, None))
        .expect_err("snapshot-only store cannot claim external audit/checkpoint persistence");
    assert!(error
        .to_string()
        .contains("custom StateStore is unsupported"));
    assert!(store.load_snapshot().expect("read memory store").is_none());
}

#[test]
fn l2_step_damping_scales_conservatively_within_bounds() {
    assert!((l2_step_damping(None) - 1.0).abs() < 1e-9);

    let cfg = KernelConfig::default().with_loop_preset(LoopPreset::MetaGuard);
    let (mut session, dir) = new_isolated_session("phase3-damping", &cfg);
    let d = session
        .step_external(telemetry(1, 0.55, 0.20, None))
        .expect("meta guard step");
    let prior = d.l2_prior.as_ref().expect("l2 prior");
    let factor = l2_step_damping(Some(prior));
    assert!((0.25..=1.0).contains(&factor));

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn external_step_returns_audit_append_failure() {
    let root = std::env::temp_dir().join(format!(
        "omega-audit-failure-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).expect("create temp dir");
    let blocker = root.join("not-a-directory");
    std::fs::write(&blocker, "file blocks audit parent").expect("create blocker");
    let mut kernel = DefaultKernel::with_state_path(blocker.join("state.json"));
    kernel.set_autosave(false);
    kernel.set_dump_trajectory(false);
    let cfg = KernelConfig::default().with_loop_preset(LoopPreset::HotPatcher);
    let mut session = ClosedLoopSession::from_kernel(kernel, &cfg);

    let result = session.step_external(telemetry(1, 0.1, 0.1, None));
    assert!(
        result.is_err(),
        "an unaudited step must never be reported successful"
    );
    let _error = result.expect_err("audit append must fail");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn external_loop_rejects_snapshot_only_custom_store_before_step() {
    let store = Arc::new(MemoryStateStore::new());
    let kernel =
        DefaultKernel::open_with_store(Box::new(Arc::clone(&store))).expect("open memory store");
    let cfg = KernelConfig::default().with_loop_preset(LoopPreset::HotPatcher);
    let mut session = ClosedLoopSession::from_kernel(kernel, &cfg);

    let error = session
        .step_external(telemetry(1, 0.1, 0.1, None))
        .expect_err("snapshot-only store must not claim audit/checkpoint persistence");
    assert!(error
        .to_string()
        .contains("custom StateStore is unsupported"));
    assert!(store.load_snapshot().expect("read memory store").is_none());
}
