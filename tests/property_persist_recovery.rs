//! Property-based tests for persistence recovery.
//!
//! Invariants: arbitrary bytes fed to the snapshot loaders must be a clean
//! error, never a panic; a snapshot stamped with a future schema version
//! must be rejected fail-closed; and a valid snapshot must round-trip
//! through `save_to`/`load_from` unchanged (including after migration).

use omega_cognitive_kernel::persist::{
    FileStateStore, KernelSnapshot, StateStore, CURRENT_SCHEMA_VERSION,
};
use proptest::prelude::*;
use serde_json::Value;

fn temp_path(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "omega-property-persist-{tag}-{}",
        std::process::id()
    ))
}

proptest! {
    #[test]
    fn arbitrary_bytes_never_panic_load_from(bytes in any::<Vec<u8>>()) {
        let path = temp_path("garbage");
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, &bytes).expect("write garbage");
        let result = KernelSnapshot::load_from(&path);
        let _ = std::fs::remove_file(&path);
        // Either a clean parse/migrate error, or (astronomically unlikely
        // for random bytes) a structurally valid snapshot. Never a panic.
        prop_assert!(result.is_ok() || result.is_err());
    }

    #[test]
    fn future_schema_version_is_rejected(extra in 1u32..100_000) {
        let mut value = serde_json::to_value(KernelSnapshot::default()).expect("serialize");
        value["version"] = Value::from(CURRENT_SCHEMA_VERSION + extra);
        let path = temp_path("future");
        std::fs::write(&path, value.to_string()).expect("write future snapshot");
        let result = KernelSnapshot::load_from(&path);
        let _ = std::fs::remove_file(&path);
        prop_assert!(result.is_err(), "future schema must be rejected fail-closed");
        let err = result.expect_err("checked above");
        prop_assert!(err.to_string().contains("newer than supported"));
    }

    #[test]
    fn valid_snapshot_round_trips(steps in 0u64..1_000_000) {
        let snapshot = KernelSnapshot {
            total_steps: steps,
            ..KernelSnapshot::default()
        };
        let path = temp_path("roundtrip");
        let _ = std::fs::remove_file(&path);
        snapshot.save_to(&path).expect("save snapshot");
        let loaded = KernelSnapshot::load_from(&path).expect("load snapshot");
        let _ = std::fs::remove_file(&path);
        prop_assert_eq!(loaded.total_steps, steps);
        prop_assert_eq!(loaded.version, CURRENT_SCHEMA_VERSION);
    }
}

/// Loading a corrupt fenced file must surface an error through the public
/// store API, not a panic (deterministic companion to the proptests).
#[test]
fn corrupt_fenced_file_errors_without_panicking() {
    let dir = temp_path("fenced");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("state.json");
    std::fs::write(format!("{}.fenced", path.display()), b"{not json").expect("write corrupt");
    let store = FileStateStore::new(&path);
    let result = store.load_snapshot();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        result.is_err(),
        "corrupt fenced snapshot must error, got {result:?}"
    );
}

/// A fenced envelope with a valid shape but a corrupt inner snapshot must
/// also error cleanly rather than panic or silently downgrade.
#[test]
fn fenced_envelope_with_bad_snapshot_errors_without_panicking() {
    let dir = temp_path("fenced-bad-snapshot");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("state.json");
    let doc = r#"{"fencing_epoch":3,"snapshot":{"version":9999}}"#;
    std::fs::write(format!("{}.fenced", path.display()), doc).expect("write fenced");
    let store = FileStateStore::new(&path);
    let result = store.load_snapshot();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        result.is_err(),
        "bad fenced snapshot must error, got {result:?}"
    );
}
