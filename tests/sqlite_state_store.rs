#![cfg(all(feature = "std", feature = "sqlite"))]

use omega_cognitive_kernel::persist::{
    KernelSnapshot, SqliteStateStore, StateStore, CURRENT_SCHEMA_VERSION,
};
use omega_cognitive_kernel::Kernel;
use rusqlite::Connection;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};
use std::time::Duration;

const TEST_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

fn test_database_path(label: &str) -> (PathBuf, PathBuf) {
    let directory = std::env::temp_dir().join(format!(
        "omega-sqlite-{label}-{}-{}",
        std::process::id(),
        omega_cognitive_kernel::new_uuid()
    ));
    fs::create_dir_all(&directory).expect("create temporary test directory");
    (directory.clone(), directory.join("state.sqlite"))
}

fn open_store(path: &Path) -> SqliteStateStore {
    SqliteStateStore::open_with_busy_timeout(path, TEST_BUSY_TIMEOUT)
        .expect("open SQLite store with explicit busy timeout")
}

fn open_connection(path: &Path) -> Connection {
    let connection = Connection::open(path).expect("open SQLite connection");
    connection
        .busy_timeout(TEST_BUSY_TIMEOUT)
        .expect("configure explicit SQLite busy timeout");
    connection
}

fn remove_test_directory(directory: &Path) {
    let _ = fs::remove_dir_all(directory);
}

#[test]
fn linked_system_sqlite_meets_the_security_minimum() {
    let version_number = rusqlite::version_number();
    assert!(
        version_number >= 3_054_000,
        "SQLite 3.54.0 or newer is required; linked version number is {version_number}"
    );
}

#[test]
fn file_store_integrates_kernel_restart_and_rolls_back_failed_write() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<SqliteStateStore>();

    let (directory, path) = test_database_path("file-roundtrip");
    let mut kernel = Kernel::open_with_store(Box::new(open_store(&path)))
        .expect("open kernel with SQLite store");
    kernel.set_autosave(false);
    kernel
        .run("persist this kernel state", 3)
        .expect("run kernel");
    kernel.save().expect("save SQLite snapshot");
    let persisted_before_failure = kernel.snapshot();

    let connection = open_connection(&path);
    let journal_mode: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("read journal mode");
    assert_eq!(journal_mode.to_ascii_lowercase(), "wal");
    let (stored_version, updated_at): (i64, String) = connection
        .query_row(
            "SELECT schema_version, updated_at FROM omega_state WHERE singleton_id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read state metadata");
    assert_eq!(stored_version, i64::from(CURRENT_SCHEMA_VERSION));
    assert!(omega_cognitive_kernel::UtcTimestamp::from_rfc3339(&updated_at).is_ok());
    drop(connection);

    let connection = open_connection(&path);
    connection
        .execute_batch(
            "CREATE TRIGGER reject_state_update
             BEFORE UPDATE ON omega_state
             BEGIN
                 SELECT RAISE(ABORT, 'forced transaction failure');
             END;",
        )
        .expect("install update failure trigger");
    drop(connection);

    kernel
        .run("change state that must not be committed", 1)
        .expect("run with autosave disabled");
    assert!(kernel.save().is_err(), "trigger must reject the write");
    drop(kernel);

    let reopened = Kernel::open_with_store(Box::new(open_store(&path)))
        .expect("restart kernel from SQLite snapshot");
    let persisted_after_failure = reopened.snapshot();
    assert_eq!(
        serde_json::to_value(&persisted_after_failure).expect("serialize restored snapshot"),
        serde_json::to_value(&persisted_before_failure).expect("serialize prior snapshot")
    );

    drop(reopened);
    remove_test_directory(&directory);
}

#[test]
fn in_memory_store_completes_kernel_save_and_reopen_cycle() {
    let store = Arc::new(
        SqliteStateStore::open_in_memory_with_busy_timeout(TEST_BUSY_TIMEOUT)
            .expect("open in-memory SQLite with explicit busy timeout"),
    );
    assert!(store.load_snapshot().expect("read empty store").is_none());

    let mut kernel = Kernel::open_with_store(Box::new(Arc::clone(&store)))
        .expect("open kernel with in-memory SQLite store");
    kernel.set_autosave(false);
    kernel
        .run("keep this state in memory", 2)
        .expect("run kernel");
    kernel.save().expect("save in-memory SQLite snapshot");
    let expected = serde_json::to_value(kernel.snapshot()).expect("serialize expected snapshot");
    drop(kernel);

    let reopened = Kernel::open_with_store(Box::new(Arc::clone(&store)))
        .expect("reopen kernel from shared in-memory store");
    assert_eq!(
        serde_json::to_value(reopened.snapshot()).expect("serialize restored snapshot"),
        expected
    );
}

#[test]
fn sqlite_rejects_unconditional_save_after_fenced_epoch_zero() {
    let store = SqliteStateStore::open_in_memory().expect("open in-memory SQLite store");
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
fn corrupted_payload_and_invalid_schema_versions_fail_closed() {
    let (directory, path) = test_database_path("invalid-state");
    let store = open_store(&path);
    store
        .save_snapshot(&KernelSnapshot::default())
        .expect("seed database");
    let connection = open_connection(&path);

    connection
        .execute(
            "UPDATE omega_state SET payload = ?1 WHERE singleton_id = 1",
            ["{not valid json"],
        )
        .expect("corrupt serialized payload");
    assert!(
        store.load_snapshot().is_err(),
        "malformed serialized state must not be treated as empty or default state"
    );

    let valid_payload = serde_json::to_string(&KernelSnapshot::default()).expect("serialize seed");
    connection
        .execute(
            "UPDATE omega_state SET schema_version = ?1, payload = ?2 WHERE singleton_id = 1",
            (
                i64::from(CURRENT_SCHEMA_VERSION) + 1,
                valid_payload.as_str(),
            ),
        )
        .expect("write unsupported future schema version");
    assert!(store
        .load_snapshot()
        .expect_err("future schema must be rejected")
        .to_string()
        .contains("newer than supported"));

    connection
        .execute(
            "UPDATE omega_state SET schema_version = -1 WHERE singleton_id = 1",
            [],
        )
        .expect("write invalid negative schema version");
    assert!(
        store.load_snapshot().is_err(),
        "negative schema versions must be rejected"
    );

    drop(connection);
    drop(store);
    remove_test_directory(&directory);
}

#[test]
fn corrupted_fenced_sqlite_payload_fails_closed_without_overwrite() {
    let (directory, path) = test_database_path("corrupt-fenced-state");
    let store = open_store(&path);
    let committed = KernelSnapshot {
        total_steps: 41,
        ..KernelSnapshot::default()
    };
    store
        .save_snapshot_fenced(&committed, 0, 7)
        .expect("write initial fenced snapshot");

    let connection = open_connection(&path);
    let corrupted_payload = "{not valid json";
    connection
        .execute(
            "UPDATE omega_state SET payload = ?1 WHERE singleton_id = 1",
            [corrupted_payload],
        )
        .expect("corrupt fenced snapshot payload");

    assert!(
        store.load_snapshot().is_err(),
        "corrupt fenced payload must not be treated as an empty or default snapshot"
    );
    let replacement = KernelSnapshot {
        total_steps: 99,
        ..KernelSnapshot::default()
    };
    assert!(
        store.save_snapshot_fenced(&replacement, 0, 8).is_err(),
        "fenced writes must reject a corrupt existing snapshot"
    );
    assert!(
        store.save_snapshot(&replacement).is_err(),
        "ordinary writes must not bypass a corrupt fenced row"
    );

    let (persisted_payload, persisted_epoch): (String, i64) = connection
        .query_row(
            "SELECT payload, fencing_epoch FROM omega_state WHERE singleton_id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read unchanged fenced row");
    assert_eq!(persisted_payload, corrupted_payload);
    assert_eq!(persisted_epoch, 7);

    drop(connection);
    drop(store);
    let reopened = open_store(&path);
    assert!(
        reopened.load_snapshot().is_err(),
        "reopening must not repair or hide the corrupt fenced snapshot"
    );
    drop(reopened);
    fs::remove_dir_all(&directory).expect("remove temporary test directory");
}

#[test]
fn fenced_sqlite_write_failure_rolls_back_last_committed_row() {
    let (directory, path) = test_database_path("fenced-write-failure");
    let store = open_store(&path);
    let initial = KernelSnapshot {
        total_steps: 41,
        ..KernelSnapshot::default()
    };
    store
        .save_snapshot_fenced(&initial, 0, 7)
        .expect("write initial fenced SQLite snapshot");

    let connection = open_connection(&path);
    let initial_row: (String, i64) = connection
        .query_row(
            "SELECT payload, fencing_epoch FROM omega_state WHERE singleton_id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read initial fenced row");
    connection
        .execute_batch(
            "CREATE TRIGGER reject_fenced_state_update
             BEFORE UPDATE ON omega_state
             BEGIN
                 SELECT RAISE(ABORT, 'forced fenced write failure');
             END;",
        )
        .expect("install deterministic fenced-write failure trigger");
    drop(connection);

    let replacement = KernelSnapshot {
        total_steps: 99,
        ..KernelSnapshot::default()
    };
    let error = store
        .save_snapshot_fenced(&replacement, 0, 8)
        .expect_err("trigger must reject the fenced update");
    assert!(
        error.to_string().contains("write SQLite fenced snapshot"),
        "{error}"
    );

    let loaded = store
        .load_snapshot()
        .expect("load should retain the previous committed row")
        .expect("previous snapshot remains present");
    assert_eq!(loaded.total_steps, 41);
    let connection = open_connection(&path);
    let persisted_row: (String, i64) = connection
        .query_row(
            "SELECT payload, fencing_epoch FROM omega_state WHERE singleton_id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("read fenced row after rejected update");
    assert_eq!(persisted_row, initial_row);

    drop(connection);
    drop(store);
    fs::remove_dir_all(&directory).expect("remove temporary test directory");
}

#[test]
fn fenced_sqlite_busy_begin_preserves_last_committed_row() {
    let (directory, path) = test_database_path("fenced-busy-begin");
    let store = SqliteStateStore::open_with_busy_timeout(&path, Duration::from_millis(100))
        .expect("open SQLite store with short busy timeout");
    let initial = KernelSnapshot {
        total_steps: 41,
        ..KernelSnapshot::default()
    };
    store
        .save_snapshot_fenced(&initial, 0, 7)
        .expect("write initial fenced SQLite snapshot");

    let blocker = open_connection(&path);
    blocker
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("hold SQLite writer lock");
    let replacement = KernelSnapshot {
        total_steps: 99,
        ..KernelSnapshot::default()
    };
    let error = store
        .save_snapshot_fenced(&replacement, 0, 8)
        .expect_err("busy writer lock must reject fenced transaction begin");
    assert!(
        error
            .to_string()
            .contains("begin SQLite fenced transaction"),
        "{error}"
    );
    blocker
        .execute_batch("ROLLBACK;")
        .expect("release SQLite writer lock");
    drop(blocker);

    let loaded = store
        .load_snapshot()
        .expect("load should retain the previous committed row")
        .expect("previous snapshot remains present");
    assert_eq!(loaded.total_steps, 41);
    let connection = open_connection(&path);
    let persisted_epoch: i64 = connection
        .query_row(
            "SELECT fencing_epoch FROM omega_state WHERE singleton_id = 1",
            [],
            |row| row.get(0),
        )
        .expect("read fencing epoch after busy failure");
    assert_eq!(persisted_epoch, 7);

    drop(connection);
    drop(store);
    fs::remove_dir_all(&directory).expect("remove temporary test directory");
}

#[test]
fn concurrent_sessions_replace_whole_snapshots_with_barrier_synchronization() {
    const SESSION_COUNT: usize = 8;

    let (directory, path) = test_database_path("concurrent-sessions");
    let stores: Vec<_> = (0..SESSION_COUNT).map(|_| open_store(&path)).collect();
    let barrier = Arc::new(Barrier::new(SESSION_COUNT + 1));
    let workers: Vec<_> = stores
        .into_iter()
        .enumerate()
        .map(|(index, store)| {
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                let step = index as u64 + 1;
                let mut snapshot = KernelSnapshot {
                    total_steps: step,
                    ..Default::default()
                };
                snapshot
                    .constraints
                    .insert("writer_marker".into(), step as f64);
                barrier.wait();
                store
                    .save_snapshot(&snapshot)
                    .expect("concurrent SQLite snapshot replacement should succeed");
                step
            })
        })
        .collect();

    barrier.wait();
    for worker in workers {
        assert!(worker.join().expect("writer thread should not panic") > 0);
    }

    let reopened = open_store(&path);
    let snapshot = reopened
        .load_snapshot()
        .expect("read final concurrent snapshot")
        .expect("one writer must commit a snapshot");
    let marker = snapshot
        .constraints
        .get("writer_marker")
        .expect("committed snapshot marker should exist");
    assert_eq!(*marker as u64, snapshot.total_steps);
    assert!((1..=SESSION_COUNT as u64).contains(&snapshot.total_steps));

    drop(reopened);
    remove_test_directory(&directory);
}

#[test]
fn wal_reader_can_read_last_commit_while_another_session_holds_writer_lock() {
    let (directory, path) = test_database_path("wal-reader-writer");
    let store = open_store(&path);
    let initial = KernelSnapshot {
        total_steps: 17,
        ..Default::default()
    };
    store
        .save_snapshot(&initial)
        .expect("seed committed snapshot");

    let writer = open_connection(&path);
    writer
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("acquire deterministic WAL writer reservation");

    let visible = store
        .load_snapshot()
        .expect("WAL reader should not block behind an uncommitted writer")
        .expect("previous commit should remain readable");
    assert_eq!(visible.total_steps, 17);

    writer
        .execute_batch("ROLLBACK;")
        .expect("release writer reservation");
    drop(writer);
    drop(store);
    remove_test_directory(&directory);
}

#[test]
fn zero_busy_timeout_fails_deterministically_when_another_session_holds_write_lock() {
    let (directory, path) = test_database_path("zero-busy-timeout");
    let store = SqliteStateStore::open_with_busy_timeout(&path, Duration::ZERO)
        .expect("open SQLite store with explicit zero busy timeout");
    let writer = open_connection(&path);
    writer
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("acquire deterministic writer reservation");

    let error = store
        .save_snapshot(&KernelSnapshot::default())
        .expect_err("a zero-timeout write must fail while the database is locked")
        .to_string();
    assert!(
        error.to_ascii_lowercase().contains("locked")
            || error.to_ascii_lowercase().contains("busy"),
        "expected a lock-contention error, got: {error}"
    );

    writer
        .execute_batch("ROLLBACK;")
        .expect("release writer reservation");
    drop(writer);
    drop(store);
    remove_test_directory(&directory);
}

#[test]
fn reopening_after_uncommitted_writer_disconnect_recovers_last_commit() {
    let (directory, path) = test_database_path("crash-recovery");
    let store = open_store(&path);
    let committed = KernelSnapshot {
        total_steps: 41,
        ..Default::default()
    };
    store
        .save_snapshot(&committed)
        .expect("write initial committed snapshot");
    drop(store);

    let writer = open_connection(&path);
    writer
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("begin simulated interrupted write");
    let uncommitted = KernelSnapshot {
        total_steps: 99,
        ..Default::default()
    };
    let uncommitted_payload =
        serde_json::to_string(&uncommitted).expect("serialize uncommitted replacement");
    let updated_at = omega_cognitive_kernel::UtcTimestamp::UNIX_EPOCH.to_rfc3339();
    writer
        .execute(
            "UPDATE omega_state
             SET schema_version = ?1, updated_at = ?2, payload = ?3
             WHERE singleton_id = 1",
            rusqlite::params![
                i64::from(CURRENT_SCHEMA_VERSION),
                updated_at,
                uncommitted_payload
            ],
        )
        .expect("write uncommitted replacement inside transaction");
    drop(writer);

    let reopened = open_store(&path);
    let recovered = reopened
        .load_snapshot()
        .expect("SQLite should recover the database after writer disconnect")
        .expect("previously committed snapshot should survive");
    assert_eq!(recovered.total_steps, 41);

    drop(reopened);
    remove_test_directory(&directory);
}

#[cfg(feature = "async")]
#[tokio::test]
async fn async_store_adapter_roundtrips_snapshots_through_blocking_pool() {
    use omega_cognitive_kernel::persist::{AsyncStateStore, AsyncStateStoreAdapter};

    let (directory, path) = test_database_path("async-adapter");
    let store = AsyncStateStoreAdapter::new(open_store(&path));
    let snapshot = KernelSnapshot {
        total_steps: 23,
        ..KernelSnapshot::default()
    };

    assert!(store
        .load_snapshot()
        .await
        .expect("asynchronous empty-store read should succeed")
        .is_none());
    store
        .save_snapshot(&snapshot)
        .await
        .expect("asynchronous snapshot save should succeed");
    let loaded = store
        .load_snapshot()
        .await
        .expect("asynchronous snapshot read should succeed")
        .expect("saved snapshot should exist");
    assert_eq!(loaded.total_steps, 23);

    drop(store);
    remove_test_directory(&directory);
}
