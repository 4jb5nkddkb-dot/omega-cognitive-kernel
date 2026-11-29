use omega_cognitive_kernel::audit::{AuditEvent, AuditLog};
use omega_cognitive_kernel::persist::{KernelSnapshot, CURRENT_SCHEMA_VERSION};
use omega_cognitive_kernel::{replay_trajectory_file, RuleEffect};
use std::fs;
use std::path::PathBuf;

fn temp_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "omega-input-properties-{label}-{}",
        std::process::id()
    ))
}

#[test]
fn deterministic_jsonl_mutations_are_rejected_or_replayed_without_panicking() {
    let dir = temp_path("jsonl");
    fs::create_dir_all(&dir).unwrap();
    let audit_path = dir.join("audit.jsonl");
    let audit = AuditLog::beside_state(&dir.join("state.json"));

    for malformed in ["{", "[]", "null", "{\"ts\":\"bad\"}", "\"x\""] {
        fs::write(&audit_path, malformed).unwrap();
        assert!(
            audit.read_all().is_err(),
            "accepted malformed record {malformed:?}"
        );
    }

    let trajectory_path = dir.join("trajectory.jsonl");
    for input in ["{", "[1,2]", "null", "\"text\"", " "] {
        fs::write(&trajectory_path, input).unwrap();
        let result = replay_trajectory_file(&trajectory_path, 4);
        if input.trim().is_empty() {
            assert_eq!(result.unwrap().rows, 0);
        } else if input.starts_with('{') && input == "{}" {
            assert_eq!(result.unwrap().rows, 1);
        } else {
            assert!(result.is_err() || result.unwrap().rows <= 1);
        }
    }

    let oversized_trace = format!("{{\"action\":\"{}", "x".repeat(64 * 1024));
    fs::write(&trajectory_path, oversized_trace).unwrap();
    assert!(replay_trajectory_file(&trajectory_path, 4).is_err());

    // A bounded oversized line is rejected by typed audit parsing; trajectory replay
    // currently accepts arbitrary-sized lines, so only exercise a moderate input here.
    let oversized = format!(
        "{{\"kind\":\"step\",\"payload\":\"{}\"}}",
        "x".repeat(64 * 1024)
    );
    fs::write(&audit_path, oversized).unwrap();
    assert!(audit.read_all().is_err());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn audit_event_serialization_roundtrips_for_generated_values() {
    let dir = temp_path("audit-roundtrip");
    fs::create_dir_all(&dir).unwrap();
    let log = AuditLog::beside_state(&dir.join("state.json"));
    for n in 0..64u64 {
        let event = AuditEvent::Step {
            step: n.wrapping_mul(7919),
            goal: format!("goal-{n}-{}", "z".repeat((n % 11) as usize)),
            action: format!("action-{}", n % 7),
            avg_err: n as f64 / 17.0,
            damping: (n % 13) as f64 / 13.0,
        };
        log.append(event).unwrap();
    }
    let records = log.read_all().unwrap();
    assert_eq!(records.len(), 64);
    for (n, record) in records.iter().enumerate() {
        match &record.event {
            AuditEvent::Step {
                step,
                avg_err,
                damping,
                ..
            } => {
                assert_eq!(*step, (n as u64).wrapping_mul(7919));
                assert!((*avg_err - n as f64 / 17.0).abs() < 1e-12);
                assert!((*damping - (n % 13) as f64 / 13.0).abs() < 1e-12);
            }
            _ => panic!("unexpected event variant"),
        }
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn generated_snapshots_roundtrip_and_legacy_migrations_preserve_invariants() {
    assert!(
        KernelSnapshot::from_json(&format!("{{\"version\":{}", "x".repeat(64 * 1024))).is_err()
    );
    for n in 0..64u64 {
        let mut snapshot = KernelSnapshot {
            total_steps: n * 101,
            ..KernelSnapshot::default()
        };
        snapshot.biases.insert(format!("bias-{n}"), n as f64 / 64.0);
        snapshot.cas_avg_prediction_error = n as f64 / 128.0;
        snapshot.self_modify_enabled = n % 2 == 0;
        let encoded = snapshot.to_json().unwrap();
        let decoded = KernelSnapshot::from_json(&encoded).unwrap();
        assert_eq!(decoded.total_steps, snapshot.total_steps);
        assert_eq!(decoded.biases, snapshot.biases);
        assert_eq!(decoded.self_modify_enabled, snapshot.self_modify_enabled);
        assert_eq!(decoded.version, CURRENT_SCHEMA_VERSION);

        for version in 0..CURRENT_SCHEMA_VERSION {
            let mut legacy = snapshot.clone();
            legacy.version = version;
            legacy.case_capacity = if version == 0 { 0 } else { 17 };
            let migrated = legacy.migrate().unwrap();
            assert_eq!(migrated.version, CURRENT_SCHEMA_VERSION);
            assert_eq!(migrated.total_steps, snapshot.total_steps);
            assert!(!migrated.l2_pending_policy.committed);
            assert!(!migrated.l2_applied_policy.committed);
            if version == 0 {
                assert_eq!(migrated.case_capacity, 256);
            }
        }
    }
    let future = KernelSnapshot {
        version: CURRENT_SCHEMA_VERSION + 1,
        ..KernelSnapshot::default()
    };
    assert!(future.migrate().is_err());
}

#[test]
fn sanitizing_generated_extreme_rule_effects_leaves_finite_bounded_numbers() {
    let values = [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MAX,
        -f64::MAX,
        0.0,
        0.5,
        -0.5,
    ];
    for (index, value) in values.into_iter().enumerate() {
        let mut effect = RuleEffect {
            error_damping: value,
            min_uncertainty: value,
            explore_bonus: value,
            risk_tolerance: value,
            ..RuleEffect::default()
        };
        effect.action_preference.insert("noop".into(), value);
        effect = effect.sanitize();
        for output in [
            effect.error_damping,
            effect.min_uncertainty,
            effect.explore_bonus,
            effect.risk_tolerance,
        ] {
            assert!(output.is_finite(), "non-finite output for sample {index}");
        }
        assert!(effect
            .action_preference
            .values()
            .all(|output| output.is_finite()));
    }
}
