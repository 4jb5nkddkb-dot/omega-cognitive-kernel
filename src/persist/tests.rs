use super::stores::*;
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
    assert!(FileStateStore::new(temp_dir().join("capability.json")).supports_fenced_persistence());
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
    let store = SqliteStateStore::open_with_busy_timeout(&path, std::time::Duration::from_secs(1))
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
