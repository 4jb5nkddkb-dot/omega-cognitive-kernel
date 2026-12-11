//! Durable SQLite-backed [`TaskQueue`] for crash-recoverable autonomous runtime execution.

use crate::error::{OmegaError, Result};
use crate::now_utc;
use crate::persist::DEFAULT_SQLITE_BUSY_TIMEOUT;
use crate::runtime::queue::TaskQueue;
use crate::runtime::types::{BudgetUsage, StepBudget, TaskRecord, TaskStatus};
use crate::types::UtcTimestamp;
use rusqlite::OptionalExtension;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;
use uuid::Uuid;

const MIN_SQLITE_VERSION_NUMBER: i32 = 3_054_000;

fn sqlite_queue_error(context: &str, error: impl std::fmt::Display) -> OmegaError {
    OmegaError::Persist(format!("SQLite task queue failed to {context}: {error}"))
}

fn ensure_supported_sqlite_version() -> Result<()> {
    let version_number = rusqlite::version_number();
    if version_number < MIN_SQLITE_VERSION_NUMBER {
        return Err(OmegaError::Persist(format!(
            "SqliteTaskQueue requires system SQLite 3.54.0 or newer; linked SQLite is {} ({version_number})",
            rusqlite::version()
        )));
    }
    Ok(())
}

/// Durable SQLite-backed [`TaskQueue`] using WAL mode, `FULL` synchronization,
/// and `IMMEDIATE` transactions for atomic task claiming.
#[derive(Debug)]
pub struct SqliteTaskQueue {
    connection: Mutex<rusqlite::Connection>,
}

impl SqliteTaskQueue {
    /// Open or create a file-backed SQLite runtime task queue.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_busy_timeout(path, DEFAULT_SQLITE_BUSY_TIMEOUT)
    }

    /// Open or create a file-backed SQLite runtime task queue with an explicit busy timeout.
    pub fn open_with_busy_timeout(path: impl AsRef<Path>, busy_timeout: Duration) -> Result<Self> {
        ensure_supported_sqlite_version()?;
        let path = path.as_ref();
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            crate::private_fs::create_dir_all(parent)
                .map_err(|error| sqlite_queue_error("create directory", error))?;
        }
        if !path.exists() {
            match crate::private_fs::open_options()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(file) => drop(file),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(sqlite_queue_error("create database file", error)),
            }
        }
        let connection = rusqlite::Connection::open(path)
            .map_err(|error| sqlite_queue_error("open database", error))?;
        Self::from_connection(connection, true, busy_timeout)
    }

    /// Create an ephemeral in-memory SQLite task queue.
    pub fn open_in_memory() -> Result<Self> {
        ensure_supported_sqlite_version()?;
        let connection = rusqlite::Connection::open_in_memory()
            .map_err(|error| sqlite_queue_error("open in-memory database", error))?;
        Self::from_connection(connection, false, DEFAULT_SQLITE_BUSY_TIMEOUT)
    }

    fn from_connection(
        connection: rusqlite::Connection,
        use_wal: bool,
        busy_timeout: Duration,
    ) -> Result<Self> {
        connection
            .busy_timeout(busy_timeout)
            .map_err(|error| sqlite_queue_error("configure busy timeout", error))?;

        if use_wal {
            let journal_mode: String = connection
                .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
                .map_err(|error| sqlite_queue_error("enable WAL mode", error))?;
            if !journal_mode.eq_ignore_ascii_case("wal") {
                return Err(OmegaError::Persist(format!(
                    "SQLite task queue refused WAL mode (reported {journal_mode})"
                )));
            }
        }

        connection
            .execute_batch(
                "PRAGMA synchronous = FULL;
                 CREATE TABLE IF NOT EXISTS omega_runtime_tasks (
                     seq INTEGER PRIMARY KEY AUTOINCREMENT,
                     task_id TEXT NOT NULL UNIQUE,
                     trace_id TEXT NOT NULL,
                     event_id TEXT NOT NULL,
                     topic TEXT NOT NULL,
                     priority INTEGER NOT NULL,
                     status TEXT NOT NULL,
                     budget_json TEXT NOT NULL,
                     usage_json TEXT NOT NULL,
                     payload_json TEXT NOT NULL,
                     last_error TEXT,
                     created_at TEXT NOT NULL,
                     updated_at TEXT NOT NULL,
                     attempts INTEGER NOT NULL DEFAULT 0,
                     resume_checkpoint_json TEXT
                 );
                 CREATE INDEX IF NOT EXISTS idx_omega_runtime_tasks_status_prio
                     ON omega_runtime_tasks (status, priority DESC, seq ASC);",
            )
            .map_err(|error| sqlite_queue_error("initialize schema", error))?;

        // Migrate older databases that predate `resume_checkpoint_json`.
        let mut has_checkpoint_col = false;
        {
            let mut stmt = connection
                .prepare("PRAGMA table_info(omega_runtime_tasks)")
                .map_err(|error| sqlite_queue_error("inspect schema columns", error))?;
            let cols = stmt
                .query_map([], |row| row.get::<_, String>(1))
                .map_err(|error| sqlite_queue_error("read schema columns", error))?;
            for col in cols {
                if col.map_err(|error| sqlite_queue_error("decode column name", error))?
                    == "resume_checkpoint_json"
                {
                    has_checkpoint_col = true;
                    break;
                }
            }
        }
        if !has_checkpoint_col {
            connection
                .execute(
                    "ALTER TABLE omega_runtime_tasks ADD COLUMN resume_checkpoint_json TEXT",
                    [],
                )
                .map_err(|error| sqlite_queue_error("migrate resume_checkpoint_json", error))?;
        }

        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    fn row_to_task(row: &rusqlite::Row<'_>) -> Result<TaskRecord> {
        let task_id_str: String = row
            .get(0)
            .map_err(|error| sqlite_queue_error("read task_id", error))?;
        let trace_id_str: String = row
            .get(1)
            .map_err(|error| sqlite_queue_error("read trace_id", error))?;
        let event_id_str: String = row
            .get(2)
            .map_err(|error| sqlite_queue_error("read event_id", error))?;
        let topic: String = row
            .get(3)
            .map_err(|error| sqlite_queue_error("read topic", error))?;
        let priority: i32 = row
            .get(4)
            .map_err(|error| sqlite_queue_error("read priority", error))?;
        let status_str: String = row
            .get(5)
            .map_err(|error| sqlite_queue_error("read status", error))?;
        let budget_json: String = row
            .get(6)
            .map_err(|error| sqlite_queue_error("read budget_json", error))?;
        let usage_json: String = row
            .get(7)
            .map_err(|error| sqlite_queue_error("read usage_json", error))?;
        let payload_json: String = row
            .get(8)
            .map_err(|error| sqlite_queue_error("read payload_json", error))?;
        let last_error: Option<String> = row
            .get(9)
            .map_err(|error| sqlite_queue_error("read last_error", error))?;
        let created_at_str: String = row
            .get(10)
            .map_err(|error| sqlite_queue_error("read created_at", error))?;
        let updated_at_str: String = row
            .get(11)
            .map_err(|error| sqlite_queue_error("read updated_at", error))?;
        let attempts_i64: i64 = row
            .get(12)
            .map_err(|error| sqlite_queue_error("read attempts", error))?;
        let resume_checkpoint_json: Option<String> = row
            .get(13)
            .map_err(|error| sqlite_queue_error("read resume_checkpoint_json", error))?;

        let task_id = Uuid::parse_str(&task_id_str)
            .map_err(|error| sqlite_queue_error("parse task_id", error))?;
        let trace_id = Uuid::parse_str(&trace_id_str)
            .map_err(|error| sqlite_queue_error("parse trace_id", error))?;
        let event_id = Uuid::parse_str(&event_id_str)
            .map_err(|error| sqlite_queue_error("parse event_id", error))?;
        let status = TaskStatus::parse_status(&status_str)?;
        let budget: StepBudget = serde_json::from_str(&budget_json)
            .map_err(|error| sqlite_queue_error("deserialize budget", error))?;
        let usage: BudgetUsage = serde_json::from_str(&usage_json)
            .map_err(|error| sqlite_queue_error("deserialize usage", error))?;
        let payload: serde_json::Value = serde_json::from_str(&payload_json)
            .map_err(|error| sqlite_queue_error("deserialize payload", error))?;
        let created_at = UtcTimestamp::from_rfc3339(&created_at_str)
            .map_err(|error| sqlite_queue_error("parse created_at", error))?;
        let updated_at = UtcTimestamp::from_rfc3339(&updated_at_str)
            .map_err(|error| sqlite_queue_error("parse updated_at", error))?;
        let attempts = u32::try_from(attempts_i64)
            .map_err(|error| sqlite_queue_error("convert attempts", error))?;

        let resume_checkpoint = match resume_checkpoint_json {
            Some(raw) => Some(
                serde_json::from_str(&raw)
                    .map_err(|error| sqlite_queue_error("deserialize resume_checkpoint", error))?,
            ),
            None => None,
        };

        Ok(TaskRecord {
            task_id,
            trace_id,
            event_id,
            topic,
            priority,
            status,
            budget,
            usage,
            payload,
            last_error,
            created_at,
            updated_at,
            attempts,
            resume_checkpoint,
        })
    }
}

impl TaskQueue for SqliteTaskQueue {
    fn enqueue(&self, task: TaskRecord) -> Result<()> {
        let budget_json = serde_json::to_string(&task.budget)
            .map_err(|error| sqlite_queue_error("serialize budget", error))?;
        let usage_json = serde_json::to_string(&task.usage)
            .map_err(|error| sqlite_queue_error("serialize usage", error))?;
        let payload_json = serde_json::to_string(&task.payload)
            .map_err(|error| sqlite_queue_error("serialize payload", error))?;
        let resume_checkpoint_json = task
            .resume_checkpoint
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|error| sqlite_queue_error("serialize resume_checkpoint", error))?;

        let conn = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist("SQLite task queue lock poisoned".into()))?;
        conn.execute(
            "INSERT INTO omega_runtime_tasks (
                 task_id, trace_id, event_id, topic, priority, status,
                 budget_json, usage_json, payload_json, last_error,
                 created_at, updated_at, attempts, resume_checkpoint_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            rusqlite::params![
                task.task_id.to_string(),
                task.trace_id.to_string(),
                task.event_id.to_string(),
                task.topic,
                task.priority,
                task.status.as_str(),
                budget_json,
                usage_json,
                payload_json,
                task.last_error,
                task.created_at.to_rfc3339(),
                task.updated_at.to_rfc3339(),
                i64::from(task.attempts),
                resume_checkpoint_json,
            ],
        )
        .map_err(|error| sqlite_queue_error("enqueue task", error))?;
        Ok(())
    }

    fn claim_next(&self) -> Result<Option<TaskRecord>> {
        let mut conn = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist("SQLite task queue lock poisoned".into()))?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| sqlite_queue_error("begin claim transaction", error))?;

        let candidate_id: Option<String> = tx
            .query_row(
                "SELECT task_id FROM omega_runtime_tasks
                 WHERE status = 'queued'
                 ORDER BY priority DESC, seq ASC
                 LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| sqlite_queue_error("select next queued task", error))?;

        let Some(task_id_str) = candidate_id else {
            tx.commit()
                .map_err(|error| sqlite_queue_error("commit empty claim", error))?;
            return Ok(None);
        };

        let updated_at = now_utc().to_rfc3339();
        tx.execute(
            "UPDATE omega_runtime_tasks
             SET status = 'running', attempts = attempts + 1, updated_at = ?1
             WHERE task_id = ?2 AND status = 'queued'",
            rusqlite::params![updated_at, task_id_str],
        )
        .map_err(|error| sqlite_queue_error("mark task running", error))?;

        let task = tx
            .query_row(
                "SELECT task_id, trace_id, event_id, topic, priority, status,
                        budget_json, usage_json, payload_json, last_error,
                        created_at, updated_at, attempts, resume_checkpoint_json
                 FROM omega_runtime_tasks
                 WHERE task_id = ?1",
                rusqlite::params![task_id_str],
                |row| Ok(Self::row_to_task(row)),
            )
            .map_err(|error| sqlite_queue_error("reload claimed task", error))??;

        tx.commit()
            .map_err(|error| sqlite_queue_error("commit claim transaction", error))?;
        Ok(Some(task))
    }

    fn get(&self, task_id: Uuid) -> Result<Option<TaskRecord>> {
        let conn = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist("SQLite task queue lock poisoned".into()))?;
        let row = conn
            .query_row(
                "SELECT task_id, trace_id, event_id, topic, priority, status,
                        budget_json, usage_json, payload_json, last_error,
                        created_at, updated_at, attempts, resume_checkpoint_json
                 FROM omega_runtime_tasks
                 WHERE task_id = ?1",
                rusqlite::params![task_id.to_string()],
                |row| Ok(Self::row_to_task(row)),
            )
            .optional()
            .map_err(|error| sqlite_queue_error("query task by id", error))?;
        row.transpose()
    }

    fn update_status(
        &self,
        task_id: Uuid,
        status: TaskStatus,
        usage: BudgetUsage,
        last_error: Option<String>,
    ) -> Result<()> {
        let usage_json = serde_json::to_string(&usage)
            .map_err(|error| sqlite_queue_error("serialize usage", error))?;
        let updated_at = now_utc().to_rfc3339();
        let conn = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist("SQLite task queue lock poisoned".into()))?;
        let rows = conn
            .execute(
                "UPDATE omega_runtime_tasks
                 SET status = ?1, usage_json = ?2, last_error = ?3, updated_at = ?4
                 WHERE task_id = ?5",
                rusqlite::params![
                    status.as_str(),
                    usage_json,
                    last_error,
                    updated_at,
                    task_id.to_string(),
                ],
            )
            .map_err(|error| sqlite_queue_error("update task status", error))?;
        if rows == 0 {
            return Err(OmegaError::Persist(format!(
                "runtime task {task_id} not found"
            )));
        }
        Ok(())
    }

    fn recover_interrupted(&self) -> Result<usize> {
        let updated_at = now_utc().to_rfc3339();
        let conn = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist("SQLite task queue lock poisoned".into()))?;
        let count = conn
            .execute(
                "UPDATE omega_runtime_tasks
                 SET status = 'queued', updated_at = ?1
                 WHERE status = 'running'",
                rusqlite::params![updated_at],
            )
            .map_err(|error| sqlite_queue_error("recover interrupted tasks", error))?;
        Ok(count)
    }

    fn list_by_status(&self, status: TaskStatus, limit: usize) -> Result<Vec<TaskRecord>> {
        let conn = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist("SQLite task queue lock poisoned".into()))?;
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut stmt = conn
            .prepare(
                "SELECT task_id, trace_id, event_id, topic, priority, status,
                        budget_json, usage_json, payload_json, last_error,
                        created_at, updated_at, attempts, resume_checkpoint_json
                 FROM omega_runtime_tasks
                 WHERE status = ?1
                 ORDER BY priority DESC, seq ASC
                 LIMIT ?2",
            )
            .map_err(|error| sqlite_queue_error("prepare list query", error))?;
        let rows = stmt
            .query_map(rusqlite::params![status.as_str(), limit_i64], |row| {
                Ok(Self::row_to_task(row))
            })
            .map_err(|error| sqlite_queue_error("execute list query", error))?;

        let mut tasks = Vec::new();
        for item in rows {
            let parsed = item.map_err(|error| sqlite_queue_error("read list row", error))??;
            tasks.push(parsed);
        }
        Ok(tasks)
    }

    fn count_by_status(&self, status: TaskStatus) -> Result<usize> {
        let conn = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist("SQLite task queue lock poisoned".into()))?;
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM omega_runtime_tasks WHERE status = ?1",
                rusqlite::params![status.as_str()],
                |row| row.get(0),
            )
            .map_err(|error| sqlite_queue_error("count tasks by status", error))?;
        usize::try_from(count).map_err(|error| sqlite_queue_error("convert task count", error))
    }

    fn save_resume_checkpoint(
        &self,
        task_id: Uuid,
        checkpoint: Option<serde_json::Value>,
    ) -> Result<()> {
        let checkpoint_json = checkpoint
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|error| sqlite_queue_error("serialize resume_checkpoint", error))?;
        let updated_at = now_utc().to_rfc3339();
        let conn = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist("SQLite task queue lock poisoned".into()))?;
        let rows = conn
            .execute(
                "UPDATE omega_runtime_tasks
                 SET resume_checkpoint_json = ?1, updated_at = ?2
                 WHERE task_id = ?3",
                rusqlite::params![checkpoint_json, updated_at, task_id.to_string()],
            )
            .map_err(|error| sqlite_queue_error("save resume_checkpoint", error))?;
        if rows == 0 {
            return Err(OmegaError::Persist(format!(
                "runtime task {task_id} not found"
            )));
        }
        Ok(())
    }

    fn prune_terminal_tasks(&self, retain_recent: usize) -> Result<usize> {
        let retain = i64::try_from(retain_recent).unwrap_or(i64::MAX);
        let conn = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist("SQLite task queue lock poisoned".into()))?;
        let deleted = conn
            .execute(
                "DELETE FROM omega_runtime_tasks
                 WHERE status IN ('completed', 'failed', 'tripped')
                   AND seq NOT IN (
                       SELECT seq FROM omega_runtime_tasks
                       WHERE status IN ('completed', 'failed', 'tripped')
                       ORDER BY seq DESC
                       LIMIT ?1
                   )",
                rusqlite::params![retain],
            )
            .map_err(|error| sqlite_queue_error("prune terminal tasks", error))?;
        Ok(deleted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::types::{TriggerEvent, TriggerSource};
    use serde_json::json;

    #[test]
    fn sqlite_queue_persists_and_recovers_after_reopen() {
        let unique = crate::new_uuid();
        let db_path = std::env::temp_dir().join(format!("omega_runtime_queue_{unique}.sqlite"));
        let _ = std::fs::remove_file(&db_path);

        let task_id = {
            let queue = SqliteTaskQueue::open(&db_path).expect("open sqlite queue");
            let event = TriggerEvent::new(
                "webhook.github",
                TriggerSource::Webhook {
                    endpoint: "/hooks/github".into(),
                },
                json!({"action": "opened"}),
            );
            let task = TaskRecord::from_event(&event, StepBudget::default(), 5);
            let id = task.task_id;
            queue.enqueue(task).expect("enqueue");
            let claimed = queue.claim_next().expect("claim").expect("claimed task");
            assert_eq!(claimed.task_id, id);
            assert_eq!(claimed.status, TaskStatus::Running);
            assert_eq!(claimed.attempts, 1);
            id
        };

        // Re-open database as a freshly restarted daemon process.
        let reopened = SqliteTaskQueue::open(&db_path).expect("reopen sqlite queue");
        assert_eq!(
            reopened
                .count_by_status(TaskStatus::Running)
                .expect("running count"),
            1
        );
        let recovered = reopened.recover_interrupted().expect("recover interrupted");
        assert_eq!(recovered, 1);

        let reclaimed = reopened
            .claim_next()
            .expect("reclaim")
            .expect("reclaimed task");
        assert_eq!(reclaimed.task_id, task_id);
        assert_eq!(reclaimed.attempts, 2);

        let mut usage = reclaimed.usage;
        usage.record_step(512, 120);
        reopened
            .update_status(task_id, TaskStatus::Completed, usage, None)
            .expect("complete task");
        let done = reopened.get(task_id).expect("get").expect("exists");
        assert_eq!(done.status, TaskStatus::Completed);
        assert_eq!(done.usage.steps, 1);
        assert_eq!(done.usage.tokens, 512);

        let _ = std::fs::remove_file(&db_path);
        let _ = std::fs::remove_file(db_path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(db_path.with_extension("sqlite-shm"));
    }

    #[test]
    fn sqlite_queue_persists_and_clears_resume_checkpoint_across_reopen() {
        let dir = std::env::temp_dir().join(format!("omega_sqlite_cp_{}", crate::new_uuid()));
        let _ = std::fs::remove_dir_all(&dir);
        let db_path = dir.join("tasks.sqlite");

        let ev = crate::runtime::types::TriggerEvent::new(
            "ops.cp",
            crate::runtime::types::TriggerSource::Heartbeat,
            serde_json::json!({}),
        );
        let task = TaskRecord::from_event(&ev, StepBudget::default(), 5);
        let task_id = task.task_id;

        {
            let q = SqliteTaskQueue::open(&db_path).expect("open 1");
            q.enqueue(task).expect("enqueue");
            q.save_resume_checkpoint(
                task_id,
                Some(serde_json::json!({"messages": [{"role": "user", "content": "hi"}], "pending_calls": []})),
            )
            .expect("save cp");
        }

        {
            let q = SqliteTaskQueue::open(&db_path).expect("open 2");
            let loaded = q.get(task_id).expect("get").expect("exists");
            assert!(loaded.resume_checkpoint.is_some());
            assert_eq!(
                loaded.resume_checkpoint.as_ref().unwrap()["messages"][0]["content"],
                "hi"
            );
            q.save_resume_checkpoint(task_id, None).expect("clear cp");
            let cleared = q.get(task_id).expect("get 2").expect("exists 2");
            assert!(cleared.resume_checkpoint.is_none());
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sqlite_queue_prunes_old_terminal_tasks_while_keeping_recent_and_queued() {
        let dir = std::env::temp_dir().join(format!("omega_sqlite_prune_{}", crate::new_uuid()));
        let _ = std::fs::remove_dir_all(&dir);
        let db_path = dir.join("tasks.sqlite");

        let q = SqliteTaskQueue::open(&db_path).expect("open");
        let mut completed_ids = Vec::new();
        for i in 0..4 {
            let ev = TriggerEvent::new(format!("hb.{i}"), TriggerSource::Heartbeat, json!({}));
            let task = TaskRecord::from_event(&ev, StepBudget::default(), 0);
            let id = task.task_id;
            q.enqueue(task).expect("enqueue");
            q.update_status(id, TaskStatus::Completed, BudgetUsage::default(), None)
                .expect("complete");
            completed_ids.push(id);
        }
        let active_ev = TriggerEvent::new("active", TriggerSource::Heartbeat, json!({}));
        let active = TaskRecord::from_event(&active_ev, StepBudget::default(), 1);
        let active_id = active.task_id;
        q.enqueue(active).expect("enqueue active");

        let pruned = q.prune_terminal_tasks(2).expect("prune");
        assert_eq!(pruned, 2);
        assert_eq!(
            q.count_by_status(TaskStatus::Completed).expect("completed"),
            2
        );
        assert_eq!(q.count_by_status(TaskStatus::Queued).expect("queued"), 1);
        assert!(q.get(completed_ids[0]).expect("get 0").is_none());
        assert!(q.get(completed_ids[1]).expect("get 1").is_none());
        assert!(q.get(completed_ids[2]).expect("get 2").is_some());
        assert!(q.get(completed_ids[3]).expect("get 3").is_some());
        assert!(q.get(active_id).expect("get active").is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
