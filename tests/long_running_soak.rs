#![cfg(feature = "std")]

use std::fs;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use omega_cognitive_kernel::{Kernel, KernelMetricsSnapshot};

const SOAK_SEED: u64 = 0x0A14_5EED_CAFE_BABE;
const DEFAULT_SOAK_STEPS: u64 = 256;
const FILE_LIMIT_BYTES: u64 = 8 * 1024 * 1024;
const FILE_LIMIT_BYTES_PER_STEP: u64 = 4 * 1024;
const L2_META_CACHE_CAPACITY: usize = 16;

fn configured_soak_steps() -> u64 {
    let steps = match std::env::var("OMEGA_SOAK_STEPS") {
        Ok(value) => value
            .parse::<u64>()
            .expect("OMEGA_SOAK_STEPS must be a positive integer"),
        Err(std::env::VarError::NotPresent) => DEFAULT_SOAK_STEPS,
        Err(std::env::VarError::NotUnicode(_)) => {
            panic!("OMEGA_SOAK_STEPS must be valid Unicode")
        }
    };
    assert!(steps > 0, "OMEGA_SOAK_STEPS must be greater than zero");
    steps
}

fn temporary_directory(label: &str) -> PathBuf {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock should be after the Unix epoch")
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "omega-long-running-soak-{label}-{}-{timestamp}",
        std::process::id()
    ));
    fs::create_dir_all(&path).expect("temporary test directory should be created");
    path
}

fn next_seeded_value(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    *state
}

fn assert_metrics_are_finite(metrics: &KernelMetricsSnapshot) {
    for (name, value) in [
        ("average_prediction_error", metrics.average_prediction_error),
        ("adaptation_score", metrics.adaptation_score),
        ("error_damping", metrics.error_damping),
        ("explore_bonus", metrics.explore_bonus),
        ("risk_tolerance", metrics.risk_tolerance),
        ("max_risk", metrics.max_risk),
        ("l2_alignment_score", metrics.l2_alignment_score),
        ("l2_alpha", metrics.l2_alpha),
        ("l2_beta", metrics.l2_beta),
        ("l2_lyapunov_potential", metrics.l2_lyapunov_potential),
        ("l2_dayan_residual", metrics.l2_dayan_residual),
        (
            "l2_last_consequence_score",
            metrics.l2_last_consequence_score,
        ),
    ] {
        assert!(value.is_finite(), "{name} must be finite, got {value}");
    }
}

#[test]
fn prometheus_export_covers_each_snapshot_field_with_stable_type() {
    const METRIC_NAMES: [&str; 29] = [
        "omega_kernel_steps_total",
        "omega_kernel_cases_in_memory",
        "omega_kernel_case_memory_capacity",
        "omega_kernel_strategies_in_memory",
        "omega_kernel_active_modules",
        "omega_kernel_retained_patch_history",
        "omega_kernel_average_prediction_error",
        "omega_kernel_adaptation_score",
        "omega_kernel_error_damping",
        "omega_kernel_explore_bonus",
        "omega_kernel_risk_tolerance",
        "omega_kernel_max_risk",
        "omega_kernel_self_modify_enabled",
        "omega_kernel_l2_enabled",
        "omega_kernel_l2_in_fixed_point",
        "omega_kernel_l2_defensive_mode",
        "omega_kernel_l2_gate_state",
        "omega_kernel_l2_dwell_steps",
        "omega_kernel_l2_alignment_score",
        "omega_kernel_l2_alpha",
        "omega_kernel_l2_beta",
        "omega_kernel_l2_lyapunov_potential",
        "omega_kernel_l2_dayan_residual",
        "omega_kernel_l2_lyapunov_veto",
        "omega_kernel_l2_meta_cache_hit",
        "omega_kernel_l2_meta_cache_entries",
        "omega_kernel_l2_commit_cooldown_remaining",
        "omega_kernel_l2_negative_consequence_streak",
        "omega_kernel_l2_last_consequence_score",
    ];

    let directory = temporary_directory("prometheus");
    let kernel = Kernel::with_state_path(directory.join("state.json"));
    let output = kernel.metrics_snapshot().to_prometheus_text();
    let samples: Vec<_> = output
        .lines()
        .filter(|line| !line.starts_with('#'))
        .collect();

    assert_eq!(samples.len(), METRIC_NAMES.len());
    assert!(output.contains("omega_kernel_steps_total 0\n"));
    assert!(!output.contains("NaN"));
    assert!(!output.contains("Inf"));
    for name in METRIC_NAMES {
        let expected_type = if name == "omega_kernel_steps_total" {
            "counter"
        } else {
            "gauge"
        };
        assert!(
            output
                .lines()
                .any(|line| line == format!("# TYPE {name} {expected_type}")),
            "missing or incorrect TYPE for {name}"
        );
        assert!(
            output
                .lines()
                .any(|line| line.starts_with(&format!("{name} "))),
            "missing sample for {name}"
        );
    }

    drop(kernel);
    fs::remove_dir_all(directory).expect("temporary test files should be removed");
}

#[test]
fn deterministic_soak_keeps_metrics_and_bounded_outputs_valid_across_toggles() {
    let directory = temporary_directory("standard");
    let state_path = directory.join("state.json");
    let audit_path = directory.join("audit.jsonl");
    let trajectory_path = directory.join("trajectory.jsonl");
    let mut kernel = Kernel::with_state_path(state_path);
    kernel.set_autosave(false);

    let soak_steps = configured_soak_steps();
    let file_limit_bytes =
        FILE_LIMIT_BYTES.max(soak_steps.saturating_mul(FILE_LIMIT_BYTES_PER_STEP));
    kernel.set_audit_max_bytes(file_limit_bytes);
    kernel.set_trajectory_max_bytes(file_limit_bytes);
    let started = Instant::now();
    let mut input_seed = SOAK_SEED;
    for step in 0..soak_steps {
        if step % 8 == 0 {
            let cycle = step / 8;
            kernel.set_l1_self_modify_enabled(cycle % 2 == 0);
            kernel.set_l2_enabled(cycle % 3 != 1);
        }

        let value = next_seeded_value(&mut input_seed);
        let goal = format!("fixed-seed-{SOAK_SEED}-step-{step}-input-{value}");
        kernel
            .run(&goal, 1)
            .expect("each deterministic soak step should complete");

        if step % 2 == 0 {
            let consequence = ((value % 2_001) as i64 - 1_000) as f64 / 2_000.0;
            kernel.observe_l2_consequence(consequence, -consequence / 2.0, consequence / 4.0);
        }

        let metrics = kernel.metrics_snapshot();
        assert_eq!(metrics.steps_total, step + 1);
        assert_eq!(metrics.self_modify_enabled, (step / 8) % 2 == 0);
        assert_eq!(metrics.l2_enabled, (step / 8) % 3 != 1);
        assert_metrics_are_finite(&metrics);
        assert!(
            metrics.cases_in_memory <= metrics.case_memory_capacity,
            "resident cases must not exceed configured case capacity"
        );
        assert!(
            metrics.retained_patch_history <= omega_cognitive_kernel::l1::store::MAX_HISTORY,
            "retained L1 patch history must remain within MAX_HISTORY"
        );
        assert!(
            metrics.l2_meta_cache_entries <= L2_META_CACHE_CAPACITY,
            "resident L2 meta-cache entries must remain within its configured capacity"
        );

        let prometheus = metrics.to_prometheus_text();
        assert!(!prometheus.contains("NaN"));
        assert!(!prometheus.contains("Inf"));
    }

    assert_eq!(
        kernel
            .audit_summary()
            .expect("audit summary should be readable")
            .steps as u64,
        soak_steps
    );
    assert!(
        fs::metadata(audit_path)
            .expect("audit log should exist")
            .len()
            <= file_limit_bytes
    );
    assert!(
        fs::metadata(trajectory_path)
            .expect("trajectory log should exist")
            .len()
            <= file_limit_bytes
    );
    eprintln!(
        "deterministic soak: seed={SOAK_SEED:#x}, steps={soak_steps}, elapsed={:?}",
        started.elapsed()
    );

    drop(kernel);
    fs::remove_dir_all(directory).expect("temporary test files should be removed");
}

#[cfg(feature = "sqlite")]
#[test]
fn sqlite_state_remains_consistent_across_repeated_kernel_restarts() {
    use omega_cognitive_kernel::persist::SqliteStateStore;

    let directory = temporary_directory("sqlite-restarts");
    let database_path = directory.join("state.sqlite");
    let reopen = || SqliteStateStore::open(&database_path).expect("SQLite state store should open");

    let mut expected_snapshot = None;
    let mut expected_metrics = None;
    for restart in 0..10 {
        let mut kernel =
            Kernel::open_with_store(Box::new(reopen())).expect("kernel should reopen from SQLite");
        if let Some(expected) = expected_snapshot.as_ref() {
            assert_eq!(
                serde_json::to_value(kernel.snapshot()).expect("snapshot should serialize"),
                *expected,
                "snapshot must match after SQLite restart {restart}"
            );
            assert_eq!(
                &kernel.metrics_snapshot(),
                expected_metrics
                    .as_ref()
                    .expect("metrics should have been captured before restart"),
                "metrics must match after SQLite restart {restart}"
            );
        }

        kernel.set_l1_self_modify_enabled(restart % 2 == 0);
        kernel.set_l2_enabled(restart % 3 != 1);
        kernel
            .save()
            .expect("current kernel snapshot should persist");
        expected_snapshot =
            Some(serde_json::to_value(kernel.snapshot()).expect("snapshot should serialize"));
        expected_metrics = Some(kernel.metrics_snapshot());
        drop(kernel);

        let reopened = Kernel::open_with_store(Box::new(reopen()))
            .expect("kernel should reload the newly saved SQLite snapshot");
        assert_eq!(
            serde_json::to_value(reopened.snapshot()).expect("reopened snapshot should serialize"),
            *expected_snapshot
                .as_ref()
                .expect("snapshot should be captured before reopening")
        );
        assert_eq!(
            &reopened.metrics_snapshot(),
            expected_metrics
                .as_ref()
                .expect("metrics should be captured before reopening")
        );
        drop(reopened);
    }

    drop(reopen());
    fs::remove_dir_all(directory).expect("temporary SQLite test files should be removed");
}
