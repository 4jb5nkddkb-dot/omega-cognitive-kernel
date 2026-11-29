#![cfg(all(feature = "std", feature = "sqlite"))]

use omega_cognitive_kernel::persist::{
    KernelSnapshot, SqliteStateStore, StateStore, CURRENT_SCHEMA_VERSION,
};
use omega_cognitive_kernel::Kernel;
use rusqlite::Connection;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn test_database_path(label: &str) -> (PathBuf, PathBuf) {
    let directory = std::env::temp_dir().join(format!(
        "omega-sqlite-{label}-{}-{}",
        std::process::id(),
        omega_cognitive_kernel::new_uuid()
    ));
    fs::create_dir_all(&directory).expect("create temporary test directory");
    (directory.clone(), directory.join("state.sqlite"))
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
    let mut kernel = Kernel::open_with_store(Box::new(
        SqliteStateStore::open(&path).expect("open file-backed store"),
    ))
    .expect("open kernel with SQLite store");
    kernel.set_autosave(false);
    kernel
        .run("persist this kernel state", 3)
        .expect("run kernel");
    kernel.save().expect("save SQLite snapshot");
    let persisted_before_failure = kernel.snapshot();

    let connection = Connection::open(&path).expect("open database to verify metadata");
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

    let connection = Connection::open(&path).expect("open database to install failure trigger");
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

    let reopened = Kernel::open_with_store(Box::new(
        SqliteStateStore::open(&path).expect("reopen file-backed store"),
    ))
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
    let store = Arc::new(SqliteStateStore::open_in_memory().expect("open in-memory SQLite"));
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
fn corrupted_payload_and_invalid_schema_versions_fail_closed() {
    let (directory, path) = test_database_path("invalid-state");
    let store = SqliteStateStore::open(&path).expect("open file-backed store");
    store
        .save_snapshot(&KernelSnapshot::default())
        .expect("seed database");
    let connection = Connection::open(&path).expect("open database for corruption cases");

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
