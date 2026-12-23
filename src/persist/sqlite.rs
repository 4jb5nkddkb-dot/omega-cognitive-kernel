//! SQLite-backed [`StateStore`] implementation (`sqlite` feature).

#[allow(unused_imports)]
use crate::prelude::*;

use super::{KernelSnapshot, StateStore, CURRENT_SCHEMA_VERSION, MAX_SNAPSHOT_BYTES};
use crate::error::{OmegaError, Result};
use std::path::Path;

/// SQLite-backed [`StateStore`] for applications that enable the `sqlite` feature.
///
/// The feature links to system SQLite (not a bundled copy) and requires SQLite
/// 3.54.0 or newer. Both constructors reject older linked versions before opening
/// or creating a database. File-backed stores use WAL mode, a configurable busy
/// timeout (five seconds by default), and transactional snapshot replacement.
#[cfg(feature = "sqlite")]
#[derive(Debug)]
pub struct SqliteStateStore {
    pub(super) connection: std::sync::Mutex<rusqlite::Connection>,
}

#[cfg(feature = "sqlite")]
const MIN_SQLITE_VERSION_NUMBER: i32 = 3_054_000;

/// Default SQLite lock wait before a busy operation returns an error.
#[cfg(feature = "sqlite")]
pub const DEFAULT_SQLITE_BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

#[cfg(feature = "sqlite")]
fn validate_sqlite_version_number(version_number: i32, version: &str) -> Result<()> {
    if version_number < MIN_SQLITE_VERSION_NUMBER {
        return Err(OmegaError::Persist(format!(
            "SqliteStateStore requires system SQLite 3.54.0 or newer; linked SQLite is {version} ({version_number})"
        )));
    }
    Ok(())
}

#[cfg(feature = "sqlite")]
fn ensure_supported_sqlite_version() -> Result<()> {
    validate_sqlite_version_number(rusqlite::version_number(), rusqlite::version())
}

#[cfg(all(test, feature = "sqlite"))]
mod sqlite_version_tests {
    use super::validate_sqlite_version_number;

    #[test]
    fn rejects_vulnerable_sqlite_versions() {
        let error = validate_sqlite_version_number(3_053_999, "3.53.999")
            .expect_err("SQLite before 3.54.0 must be rejected");
        assert!(error.to_string().contains("SQLite 3.54.0 or newer"));
        assert!(error.to_string().contains("3.53.999"));
    }

    #[test]
    fn accepts_the_minimum_patched_sqlite_version() {
        validate_sqlite_version_number(3_054_000, "3.54.0")
            .expect("SQLite 3.54.0 is the minimum supported version");
    }
}

#[cfg(feature = "sqlite")]
impl SqliteStateStore {
    /// Open or create a file-backed SQLite state database.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_busy_timeout(path, DEFAULT_SQLITE_BUSY_TIMEOUT)
    }

    /// Open a file-backed database with an explicit SQLite lock wait duration.
    ///
    /// Pass [`std::time::Duration::ZERO`] to fail immediately on lock
    /// contention. WAL mode remains enabled for file-backed databases.
    pub fn open_with_busy_timeout(
        path: impl AsRef<Path>,
        busy_timeout: std::time::Duration,
    ) -> Result<Self> {
        ensure_supported_sqlite_version()?;
        let path = path.as_ref();
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            crate::private_fs::create_dir_all(parent)
                .map_err(|error| sqlite_persist_error("create SQLite state directory", error))?;
        }
        if !path.exists() {
            match crate::private_fs::open_options()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(file) => drop(file),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => {
                    return Err(sqlite_persist_error("create SQLite state database", error));
                }
            }
        }
        let connection = rusqlite::Connection::open(path)
            .map_err(|error| sqlite_persist_error("open SQLite state database", error))?;
        Self::from_connection(connection, true, busy_timeout)
    }

    /// Create an ephemeral, in-memory SQLite state database.
    pub fn open_in_memory() -> Result<Self> {
        Self::open_in_memory_with_busy_timeout(DEFAULT_SQLITE_BUSY_TIMEOUT)
    }

    /// Create an in-memory database with an explicit SQLite lock wait duration.
    pub fn open_in_memory_with_busy_timeout(busy_timeout: std::time::Duration) -> Result<Self> {
        ensure_supported_sqlite_version()?;
        let connection = rusqlite::Connection::open_in_memory()
            .map_err(|error| sqlite_persist_error("open in-memory SQLite state database", error))?;
        Self::from_connection(connection, false, busy_timeout)
    }

    fn from_connection(
        connection: rusqlite::Connection,
        use_wal: bool,
        busy_timeout: std::time::Duration,
    ) -> Result<Self> {
        connection
            .busy_timeout(busy_timeout)
            .map_err(|error| sqlite_persist_error("configure SQLite busy timeout", error))?;

        if use_wal {
            let journal_mode: String = connection
                .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
                .map_err(|error| sqlite_persist_error("enable SQLite WAL mode", error))?;
            if !journal_mode.eq_ignore_ascii_case("wal") {
                return Err(OmegaError::Persist(format!(
                    "SQLite refused WAL mode (reported {journal_mode})"
                )));
            }
        }

        connection
            .execute_batch(
                "PRAGMA synchronous = FULL;
                 CREATE TABLE IF NOT EXISTS omega_state (
                     singleton_id INTEGER PRIMARY KEY CHECK (singleton_id = 1),
                     schema_version INTEGER NOT NULL,
                     updated_at TEXT NOT NULL,
                     payload TEXT NOT NULL,
                     fencing_epoch INTEGER NOT NULL DEFAULT 0,
                     fenced INTEGER NOT NULL DEFAULT 0
                 );",
            )
            .map_err(|error| sqlite_persist_error("initialize SQLite state schema", error))?;
        let has_fencing_epoch: bool = connection
            .prepare("PRAGMA table_info(omega_state)")
            .and_then(|mut statement| {
                let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
                Ok(rows.flatten().any(|name| name == "fencing_epoch"))
            })
            .map_err(|error| sqlite_persist_error("inspect SQLite state schema", error))?;
        if !has_fencing_epoch {
            connection
                .execute(
                    "ALTER TABLE omega_state ADD COLUMN fencing_epoch INTEGER NOT NULL DEFAULT 0",
                    [],
                )
                .map_err(|error| sqlite_persist_error("migrate SQLite fencing schema", error))?;
        }
        let has_fenced_marker: bool = connection
            .prepare("PRAGMA table_info(omega_state)")
            .and_then(|mut statement| {
                let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
                Ok(rows.flatten().any(|name| name == "fenced"))
            })
            .map_err(|error| sqlite_persist_error("inspect SQLite fenced-state schema", error))?;
        if !has_fenced_marker {
            connection
                .execute(
                    "ALTER TABLE omega_state ADD COLUMN fenced INTEGER NOT NULL DEFAULT 0",
                    [],
                )
                .map_err(|error| {
                    sqlite_persist_error("migrate SQLite fenced-state schema", error)
                })?;
            connection
                .execute(
                    "UPDATE omega_state SET fenced = 1 WHERE fencing_epoch > 0",
                    [],
                )
                .map_err(|error| {
                    sqlite_persist_error("restore SQLite fenced-state markers", error)
                })?;
        }

        Ok(Self {
            connection: std::sync::Mutex::new(connection),
        })
    }
}

#[cfg(feature = "sqlite")]
impl StateStore for SqliteStateStore {
    fn load_snapshot(&self) -> Result<Option<KernelSnapshot>> {
        use rusqlite::OptionalExtension;

        let connection = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist(String::from("SQLite state store lock poisoned")))?;
        let record = connection
            .query_row(
                "SELECT schema_version, updated_at, payload
                 FROM omega_state WHERE singleton_id = 1",
                [],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(|error| sqlite_persist_error("read SQLite state snapshot", error))?;

        let Some((schema_version, updated_at, payload)) = record else {
            return Ok(None);
        };
        if schema_version < 0 {
            return Err(OmegaError::Persist(format!(
                "invalid negative SQLite state schema version {schema_version}"
            )));
        }
        if schema_version > i64::from(CURRENT_SCHEMA_VERSION) {
            return Err(OmegaError::Persist(format!(
                "SQLite state schema version {schema_version} is newer than supported {CURRENT_SCHEMA_VERSION}"
            )));
        }
        crate::types::UtcTimestamp::from_rfc3339(&updated_at).map_err(|error| {
            OmegaError::Persist(format!(
                "invalid SQLite state updated_at timestamp: {error}"
            ))
        })?;

        if payload.len() as u64 > MAX_SNAPSHOT_BYTES {
            return Err(OmegaError::Persist(format!(
                "SQLite snapshot byte limit exceeded: maximum {MAX_SNAPSHOT_BYTES} bytes"
            )));
        }

        let payload_value: serde_json::Value = serde_json::from_str(&payload)
            .map_err(|error| sqlite_persist_error("decode SQLite snapshot schema", error))?;
        let payload_version = match payload_value.get("version") {
            None => 0,
            Some(version) => {
                let version = version.as_u64().ok_or_else(|| {
                    OmegaError::Persist(String::from(
                        "SQLite snapshot schema version is not a non-negative integer",
                    ))
                })?;
                u32::try_from(version).map_err(|_| {
                    OmegaError::Persist(String::from(
                        "SQLite snapshot schema version exceeds the supported integer range",
                    ))
                })?
            }
        };
        if i64::from(payload_version) != schema_version {
            return Err(OmegaError::Persist(format!(
                "SQLite state schema metadata ({schema_version}) does not match snapshot payload ({payload_version})"
            )));
        }

        KernelSnapshot::from_json(&payload).map(Some)
    }

    fn save_snapshot(&self, snapshot: &KernelSnapshot) -> Result<()> {
        use rusqlite::OptionalExtension;

        let mut persisted_snapshot = snapshot.clone();
        persisted_snapshot.version = CURRENT_SCHEMA_VERSION;
        let payload = serde_json::to_string(&persisted_snapshot)
            .map_err(|error| sqlite_persist_error("serialize SQLite state snapshot", error))?;
        if payload.len() as u64 > MAX_SNAPSHOT_BYTES {
            return Err(OmegaError::Persist(format!(
                "SQLite snapshot byte limit exceeded: maximum {MAX_SNAPSHOT_BYTES} bytes"
            )));
        }
        let updated_at = crate::types::UtcTimestamp::now().to_rfc3339();

        let mut connection = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist(String::from("SQLite state store lock poisoned")))?;
        let transaction = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| sqlite_persist_error("begin SQLite snapshot transaction", error))?;
        let current_fenced: i64 = transaction
            .query_row(
                "SELECT fenced FROM omega_state WHERE singleton_id = 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| sqlite_persist_error("read SQLite fenced-state marker", error))?
            .unwrap_or(0);
        if current_fenced != 0 {
            return Err(OmegaError::Persist(
                "unconditional save is disabled for a fenced SQLite store".to_string(),
            ));
        }
        transaction
            .execute(
                "INSERT INTO omega_state (singleton_id, schema_version, updated_at, payload)
                 VALUES (1, ?1, ?2, ?3)
                 ON CONFLICT(singleton_id) DO UPDATE SET
                     schema_version = excluded.schema_version,
                     updated_at = excluded.updated_at,
                     payload = excluded.payload",
                rusqlite::params![i64::from(CURRENT_SCHEMA_VERSION), updated_at, payload],
            )
            .map_err(|error| sqlite_persist_error("write SQLite state snapshot", error))?;
        transaction
            .commit()
            .map_err(|error| sqlite_persist_error("commit SQLite snapshot transaction", error))
    }

    fn supports_fenced_persistence(&self) -> bool {
        true
    }

    fn save_snapshot_fenced(
        &self,
        snapshot: &KernelSnapshot,
        expected_revision: u64,
        fencing_epoch: u64,
    ) -> Result<()> {
        use rusqlite::OptionalExtension;

        let mut persisted_snapshot = snapshot.clone();
        persisted_snapshot.version = CURRENT_SCHEMA_VERSION;
        let payload = serde_json::to_string(&persisted_snapshot)
            .map_err(|error| sqlite_persist_error("serialize SQLite fenced snapshot", error))?;
        if payload.len() as u64 > MAX_SNAPSHOT_BYTES {
            return Err(OmegaError::Persist(format!(
                "SQLite snapshot byte limit exceeded: maximum {MAX_SNAPSHOT_BYTES} bytes"
            )));
        }
        let updated_at = crate::types::UtcTimestamp::now().to_rfc3339();
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist(String::from("SQLite state store lock poisoned")))?;
        let transaction = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| sqlite_persist_error("begin SQLite fenced transaction", error))?;
        let existing: Option<(String, i64)> = transaction
            .query_row(
                "SELECT payload, fencing_epoch FROM omega_state WHERE singleton_id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|error| sqlite_persist_error("read SQLite fencing state", error))?;
        if let Some((current_payload, current_epoch)) = existing {
            let current = KernelSnapshot::from_json(&current_payload)?;
            let current_revision = current
                .adaptive_state
                .as_ref()
                .map(|state| state.revision)
                .unwrap_or(0);
            if current_revision != expected_revision {
                return Err(OmegaError::Persist(format!(
                    "state revision conflict: expected {expected_revision}, found {current_revision}"
                )));
            }
            if current_epoch < 0 || current_epoch as u64 > fencing_epoch {
                return Err(OmegaError::Persist(format!(
                    "state fencing conflict: requested epoch {fencing_epoch}, current epoch {current_epoch}"
                )));
            }
            transaction
                .execute(
                    "UPDATE omega_state SET schema_version = ?1, updated_at = ?2, payload = ?3, fencing_epoch = ?4, fenced = 1 WHERE singleton_id = 1 AND fencing_epoch <= ?4",
                    rusqlite::params![i64::from(CURRENT_SCHEMA_VERSION), updated_at, payload, fencing_epoch as i64],
                )
                .map_err(|error| sqlite_persist_error("write SQLite fenced snapshot", error))?;
        } else {
            if expected_revision != 0 {
                return Err(OmegaError::Persist(format!(
                    "state revision conflict: expected {expected_revision}, found 0"
                )));
            }
            transaction
                .execute(
                    "INSERT INTO omega_state (singleton_id, schema_version, updated_at, payload, fencing_epoch, fenced) VALUES (1, ?1, ?2, ?3, ?4, 1)",
                    rusqlite::params![i64::from(CURRENT_SCHEMA_VERSION), updated_at, payload, fencing_epoch as i64],
                )
                .map_err(|error| sqlite_persist_error("insert SQLite fenced snapshot", error))?;
        }
        transaction
            .commit()
            .map_err(|error| sqlite_persist_error("commit SQLite fenced transaction", error))
    }
}

#[cfg(feature = "sqlite")]
fn sqlite_persist_error(context: &str, error: impl core::fmt::Display) -> OmegaError {
    OmegaError::Persist(format!("{context}: {error}"))
}
