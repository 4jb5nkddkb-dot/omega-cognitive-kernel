//! Durable SQLite Fleet Job, SHA-256 Cryptographic Audit Ledger, and Cross-Repo Memory Graph store (`v9.0`).
//!
//! Enabled under the existing `sqlite` / `sqlite-bundled` feature flags (zero new dependencies).
//! Enforces SQLite `>= 3.54.0`, WAL journaling, `0o600` Unix permissions via [`crate::private_fs`],
//! `IMMEDIATE` write transactions for gap-free SHA-256 hash chaining, and fail-closed tamper detection.

#![cfg(feature = "sqlite")]

use crate::agent::{
    compute_federated_audit_root, compute_fleet_audit_entry_hash, validate_node_token,
    verify_fleet_audit_chain, CrossRepoMemoryGraph, FederatedAuditSummary, FederatedNodeStatus,
    FleetAuditEntry, FleetAuditEventKind, FleetJobRecord, FLEET_AUDIT_GENESIS_HASH,
};
use crate::error::{OmegaError, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MIN_SQLITE_VERSION_NUMBER: i32 = 3_054_000;
const DEFAULT_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Durable SQLite persistence backend uniting `v8.0` Fleet jobs, `v9.0` SHA-256 hash-chained
/// Fleet audit events, and `v9.0` [`CrossRepoMemoryGraph`] snapshots in a single WAL database.
#[derive(Debug)]
pub struct SqliteFleetAuditStore {
    connection: Mutex<Connection>,
}

fn ensure_supported_sqlite() -> Result<()> {
    let ver_num = rusqlite::version_number();
    if ver_num < MIN_SQLITE_VERSION_NUMBER {
        return Err(OmegaError::Persist(format!(
            "SqliteFleetAuditStore requires SQLite 3.54.0 or newer; linked SQLite is {} ({ver_num})",
            rusqlite::version()
        )));
    }
    Ok(())
}

fn map_sql_err(context: &str, err: impl std::fmt::Display) -> OmegaError {
    OmegaError::Persist(format!("SqliteFleetAuditStore {context}: {err}"))
}

fn now_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl SqliteFleetAuditStore {
    /// Opens or creates a file-backed WAL SQLite Fleet & Audit database (`0o600` on Unix).
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        ensure_supported_sqlite()?;
        let path = path.as_ref();
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            crate::private_fs::create_dir_all(parent)
                .map_err(|e| map_sql_err("create parent dir", e))?;
        }
        if !path.exists() {
            match crate::private_fs::open_options()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(file) => drop(file),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(map_sql_err("create sqlite db file", error)),
            }
        }
        let conn = Connection::open(path).map_err(|e| map_sql_err("open db", e))?;
        Self::from_connection(conn, true)
    }

    /// Opens an ephemeral in-memory SQLite Fleet & Audit database (ideal for tests and sandboxes).
    pub fn open_in_memory() -> Result<Self> {
        ensure_supported_sqlite()?;
        let conn = Connection::open_in_memory().map_err(|e| map_sql_err("open in-memory db", e))?;
        Self::from_connection(conn, false)
    }

    fn from_connection(conn: Connection, enable_wal: bool) -> Result<Self> {
        conn.busy_timeout(DEFAULT_BUSY_TIMEOUT)
            .map_err(|e| map_sql_err("set busy_timeout", e))?;
        if enable_wal {
            conn.pragma_update(None, "journal_mode", "WAL")
                .map_err(|e| map_sql_err("enable WAL", e))?;
        }
        conn.pragma_update(None, "synchronous", "FULL")
            .map_err(|e| map_sql_err("set synchronous=FULL", e))?;
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS fleet_jobs (
                job_id TEXT PRIMARY KEY,
                status TEXT NOT NULL,
                priority TEXT NOT NULL,
                repo_root TEXT NOT NULL,
                updated_at INTEGER NOT NULL,
                payload_json TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_fleet_jobs_status_updated
                ON fleet_jobs(status, updated_at DESC);

            CREATE TABLE IF NOT EXISTS fleet_audit_log (
                seq INTEGER PRIMARY KEY,
                timestamp_epoch_secs INTEGER NOT NULL,
                kind TEXT NOT NULL,
                job_id TEXT,
                repo_id TEXT,
                actor TEXT NOT NULL,
                detail TEXT NOT NULL,
                prev_hash TEXT NOT NULL,
                entry_hash TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS memory_graph_snapshots (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                updated_at INTEGER NOT NULL,
                payload_json TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS federated_node_audits (
                node_id TEXT NOT NULL,
                seq INTEGER NOT NULL,
                timestamp_epoch_secs INTEGER NOT NULL,
                kind TEXT NOT NULL,
                job_id TEXT,
                repo_id TEXT,
                actor TEXT NOT NULL,
                detail TEXT NOT NULL,
                prev_hash TEXT NOT NULL,
                entry_hash TEXT NOT NULL,
                PRIMARY KEY (node_id, seq)
            );
            "#,
        )
        .map_err(|e| map_sql_err("initialize schema", e))?;
        Ok(Self {
            connection: Mutex::new(conn),
        })
    }

    /// Inserts or replaces a [`FleetJobRecord`] inside an `IMMEDIATE` transaction.
    pub fn upsert_job(&self, record: &FleetJobRecord) -> Result<()> {
        let payload = serde_json::to_string(record)
            .map_err(|e| map_sql_err("serialize FleetJobRecord", e))?;
        let status_str = serde_json::to_value(record.status)
            .ok()
            .and_then(|v| v.as_str().map(ToString::to_string))
            .unwrap_or_else(|| format!("{:?}", record.status));
        let prio_str = serde_json::to_value(record.spec.priority)
            .ok()
            .and_then(|v| v.as_str().map(ToString::to_string))
            .unwrap_or_else(|| format!("{:?}", record.spec.priority));
        let mut guard = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist("SqliteFleetAuditStore mutex poisoned".into()))?;
        let tx = guard
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| map_sql_err("begin upsert_job tx", e))?;
        tx.execute(
            r#"
            INSERT INTO fleet_jobs (job_id, status, priority, repo_root, updated_at, payload_json)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(job_id) DO UPDATE SET
                status = excluded.status,
                priority = excluded.priority,
                repo_root = excluded.repo_root,
                updated_at = excluded.updated_at,
                payload_json = excluded.payload_json
            "#,
            params![
                record.spec.job_id,
                status_str,
                prio_str,
                record.spec.repo_root.to_string_lossy().to_string(),
                now_epoch_secs(),
                payload
            ],
        )
        .map_err(|e| map_sql_err("upsert_job execute", e))?;
        tx.commit()
            .map_err(|e| map_sql_err("upsert_job commit", e))?;
        Ok(())
    }

    /// Fetches a single [`FleetJobRecord`] by `job_id`.
    pub fn get_job(&self, job_id: &str) -> Result<Option<FleetJobRecord>> {
        let guard = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist("SqliteFleetAuditStore mutex poisoned".into()))?;
        let raw: Option<String> = guard
            .query_row(
                "SELECT payload_json FROM fleet_jobs WHERE job_id = ?1",
                params![job_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| map_sql_err("get_job query", e))?;
        match raw {
            Some(json_str) => serde_json::from_str(&json_str)
                .map(Some)
                .map_err(|e| map_sql_err("deserialize FleetJobRecord", e)),
            None => Ok(None),
        }
    }

    /// Lists stored [`FleetJobRecord`] items with optional status filter and bounded `limit`.
    pub fn list_jobs(
        &self,
        status_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<FleetJobRecord>> {
        let cap = limit.clamp(1, 512) as i64;
        let guard = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist("SqliteFleetAuditStore mutex poisoned".into()))?;
        let mut out = Vec::new();
        if let Some(st) = status_filter {
            let mut stmt = guard
                .prepare(
                    "SELECT payload_json FROM fleet_jobs WHERE status = ?1 ORDER BY updated_at DESC LIMIT ?2",
                )
                .map_err(|e| map_sql_err("prepare filtered list_jobs", e))?;
            let rows = stmt
                .query_map(params![st, cap], |row| row.get::<_, String>(0))
                .map_err(|e| map_sql_err("query filtered list_jobs", e))?;
            for r in rows {
                let s = r.map_err(|e| map_sql_err("read list_jobs row", e))?;
                let rec: FleetJobRecord = serde_json::from_str(&s)
                    .map_err(|e| map_sql_err("decode FleetJobRecord", e))?;
                out.push(rec);
            }
        } else {
            let mut stmt = guard
                .prepare("SELECT payload_json FROM fleet_jobs ORDER BY updated_at DESC LIMIT ?1")
                .map_err(|e| map_sql_err("prepare list_jobs", e))?;
            let rows = stmt
                .query_map(params![cap], |row| row.get::<_, String>(0))
                .map_err(|e| map_sql_err("query list_jobs", e))?;
            for r in rows {
                let s = r.map_err(|e| map_sql_err("read list_jobs row", e))?;
                let rec: FleetJobRecord = serde_json::from_str(&s)
                    .map_err(|e| map_sql_err("decode FleetJobRecord", e))?;
                out.push(rec);
            }
        }
        Ok(out)
    }

    /// Atomically appends a SHA-256 hash-chained [`FleetAuditEntry`] inside an `IMMEDIATE` transaction.
    pub fn append_audit_event(
        &self,
        kind: FleetAuditEventKind,
        job_id: Option<String>,
        repo_id: Option<String>,
        actor: impl Into<String>,
        detail: impl Into<String>,
    ) -> Result<FleetAuditEntry> {
        let actor_str: String = actor.into().trim().chars().take(128).collect();
        if actor_str.is_empty() {
            return Err(OmegaError::Config("audit actor must not be empty".into()));
        }
        let detail_str: String = detail.into().trim().chars().take(512).collect();
        let mut guard = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist("SqliteFleetAuditStore mutex poisoned".into()))?;
        let tx = guard
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| map_sql_err("begin append_audit_event tx", e))?;
        let tail: Option<(i64, String)> = tx
            .query_row(
                "SELECT seq, entry_hash FROM fleet_audit_log ORDER BY seq DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| map_sql_err("query audit tail", e))?;
        let (seq, prev_hash) = match tail {
            Some((last_seq, last_hash)) => ((last_seq as u64) + 1, last_hash),
            None => (1, FLEET_AUDIT_GENESIS_HASH.to_string()),
        };
        let ts = now_epoch_secs().max(0) as u64;
        let entry_hash = compute_fleet_audit_entry_hash(
            seq,
            ts,
            kind,
            job_id.as_deref(),
            repo_id.as_deref(),
            &actor_str,
            &detail_str,
            &prev_hash,
        );
        tx.execute(
            r#"
            INSERT INTO fleet_audit_log
                (seq, timestamp_epoch_secs, kind, job_id, repo_id, actor, detail, prev_hash, entry_hash)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            "#,
            params![
                seq as i64,
                ts as i64,
                kind.as_str(),
                job_id,
                repo_id,
                actor_str,
                detail_str,
                prev_hash,
                entry_hash,
            ],
        )
        .map_err(|e| map_sql_err("insert fleet_audit_log", e))?;
        tx.commit()
            .map_err(|e| map_sql_err("commit append_audit_event", e))?;
        Ok(FleetAuditEntry {
            seq,
            timestamp_epoch_secs: ts,
            kind,
            job_id,
            repo_id,
            actor: actor_str,
            detail: detail_str,
            prev_hash,
            entry_hash,
        })
    }

    /// Lists [`FleetAuditEntry`] records with `seq > since_seq` in ascending order.
    pub fn list_audit_events(&self, since_seq: u64, limit: usize) -> Result<Vec<FleetAuditEntry>> {
        let cap = limit.clamp(1, 4_096) as i64;
        let guard = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist("SqliteFleetAuditStore mutex poisoned".into()))?;
        let mut stmt = guard
            .prepare(
                r#"
                SELECT seq, timestamp_epoch_secs, kind, job_id, repo_id, actor, detail, prev_hash, entry_hash
                FROM fleet_audit_log
                WHERE seq > ?1
                ORDER BY seq ASC
                LIMIT ?2
                "#,
            )
            .map_err(|e| map_sql_err("prepare list_audit_events", e))?;
        let rows = stmt
            .query_map(params![since_seq as i64, cap], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                ))
            })
            .map_err(|e| map_sql_err("query list_audit_events", e))?;
        let mut out = Vec::new();
        for r in rows {
            let (seq, ts, kind_s, job_id, repo_id, actor, detail, prev_hash, entry_hash) =
                r.map_err(|e| map_sql_err("read audit row", e))?;
            out.push(FleetAuditEntry {
                seq: seq.max(0) as u64,
                timestamp_epoch_secs: ts.max(0) as u64,
                kind: FleetAuditEventKind::parse_str(&kind_s)?,
                job_id,
                repo_id,
                actor,
                detail,
                prev_hash,
                entry_hash,
            });
        }
        Ok(out)
    }

    /// Recomputes and verifies the entire SQLite `fleet_audit_log` SHA-256 chain fail-closed.
    pub fn verify_audit_chain(&self) -> Result<usize> {
        let all = self.list_audit_events(0, 4_096)?;
        verify_fleet_audit_chain(&all)
    }

    /// Saves a [`CrossRepoMemoryGraph`] snapshot transactionally into SQLite.
    pub fn save_memory_graph(&self, graph: &CrossRepoMemoryGraph) -> Result<()> {
        let payload = serde_json::to_string(graph)
            .map_err(|e| map_sql_err("serialize CrossRepoMemoryGraph", e))?;
        let mut guard = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist("SqliteFleetAuditStore mutex poisoned".into()))?;
        let tx = guard
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| map_sql_err("begin save_memory_graph tx", e))?;
        tx.execute(
            r#"
            INSERT INTO memory_graph_snapshots (id, updated_at, payload_json)
            VALUES (1, ?1, ?2)
            ON CONFLICT(id) DO UPDATE SET
                updated_at = excluded.updated_at,
                payload_json = excluded.payload_json
            "#,
            params![now_epoch_secs(), payload],
        )
        .map_err(|e| map_sql_err("save_memory_graph execute", e))?;
        tx.commit()
            .map_err(|e| map_sql_err("save_memory_graph commit", e))?;
        Ok(())
    }

    /// Loads the persisted [`CrossRepoMemoryGraph`] snapshot from SQLite, or returns an empty graph.
    pub fn load_memory_graph(&self) -> Result<CrossRepoMemoryGraph> {
        let guard = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist("SqliteFleetAuditStore mutex poisoned".into()))?;
        let raw: Option<String> = guard
            .query_row(
                "SELECT payload_json FROM memory_graph_snapshots WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| map_sql_err("load_memory_graph query", e))?;
        match raw {
            Some(s) => serde_json::from_str(&s)
                .map_err(|e| map_sql_err("deserialize CrossRepoMemoryGraph", e)),
            None => Ok(CrossRepoMemoryGraph::new()),
        }
    }

    /// Transactionally verifies and ingests a remote Fleet node's SHA-256 audit chain into SQLite.
    ///
    /// Rejects fail-closed on broken hash chains, sequence gaps, rollback/truncation, or
    /// split-brain equivocation (conflicting `entry_hash` for an already-committed `(node_id, seq)`).
    pub fn ingest_federated_node_audit(
        &self,
        node_id: &str,
        entries: &[FleetAuditEntry],
    ) -> Result<FederatedNodeStatus> {
        validate_node_token("node_id", node_id)?;
        verify_fleet_audit_chain(entries)?;
        let mut guard = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist("SqliteFleetAuditStore mutex poisoned".into()))?;
        let tx = guard
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| map_sql_err("begin ingest_federated_node_audit tx", e))?;

        let existing: Vec<(u64, String)> = {
            let mut stmt = tx
                .prepare(
                    "SELECT seq, entry_hash FROM federated_node_audits WHERE node_id = ?1 ORDER BY seq ASC",
                )
                .map_err(|e| map_sql_err("prepare existing federated audit query", e))?;
            let rows = stmt
                .query_map(params![node_id], |row| {
                    Ok((
                        row.get::<_, i64>(0)?.max(0) as u64,
                        row.get::<_, String>(1)?,
                    ))
                })
                .map_err(|e| map_sql_err("query existing federated audit", e))?;
            let mut acc = Vec::new();
            for row in rows {
                acc.push(row.map_err(|e| map_sql_err("read existing federated row", e))?);
            }
            acc
        };

        if entries.len() < existing.len() {
            return Err(OmegaError::ConstraintViolation(format!(
                "SQLite federated audit rollback detected for node '{node_id}': stored {} entries, received {}",
                existing.len(),
                entries.len()
            )));
        }
        for ((old_seq, old_hash), incoming) in existing.iter().zip(entries.iter()) {
            if *old_seq != incoming.seq || *old_hash != incoming.entry_hash {
                return Err(OmegaError::ConstraintViolation(format!(
                    "SQLite federated audit equivocation on node '{node_id}' at seq {}: stored {} != incoming {}",
                    old_seq, old_hash, incoming.entry_hash
                )));
            }
        }

        for entry in &entries[existing.len()..] {
            tx.execute(
                r#"
                INSERT INTO federated_node_audits
                    (node_id, seq, timestamp_epoch_secs, kind, job_id, repo_id, actor, detail, prev_hash, entry_hash)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                "#,
                params![
                    node_id,
                    entry.seq as i64,
                    entry.timestamp_epoch_secs as i64,
                    entry.kind.as_str(),
                    entry.job_id.as_deref(),
                    entry.repo_id.as_deref(),
                    entry.actor,
                    entry.detail,
                    entry.prev_hash,
                    entry.entry_hash,
                ],
            )
            .map_err(|e| map_sql_err("insert federated_node_audits row", e))?;
        }
        tx.commit()
            .map_err(|e| map_sql_err("commit ingest_federated_node_audit tx", e))?;

        let (tip_seq, tip_hash) = match entries.last() {
            Some(tip) => (tip.seq, tip.entry_hash.clone()),
            None => (0, FLEET_AUDIT_GENESIS_HASH.to_string()),
        };
        Ok(FederatedNodeStatus {
            node_id: node_id.to_string(),
            entry_count: entries.len(),
            tip_seq,
            tip_hash,
        })
    }

    /// Re-verifies every node's stored federated SHA-256 chain in SQLite and returns [`FederatedAuditSummary`].
    pub fn federated_audit_summary(&self) -> Result<FederatedAuditSummary> {
        let guard = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Persist("SqliteFleetAuditStore mutex poisoned".into()))?;
        let mut stmt = guard
            .prepare(
                r#"
                SELECT node_id, seq, timestamp_epoch_secs, kind, job_id, repo_id, actor, detail, prev_hash, entry_hash
                FROM federated_node_audits
                ORDER BY node_id ASC, seq ASC
                "#,
            )
            .map_err(|e| map_sql_err("prepare federated_audit_summary", e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, String>(9)?,
                ))
            })
            .map_err(|e| map_sql_err("query federated_audit_summary", e))?;

        let mut grouped: std::collections::BTreeMap<String, Vec<FleetAuditEntry>> =
            std::collections::BTreeMap::new();
        for row in rows {
            let (node_id, seq, ts, kind_s, job_id, repo_id, actor, detail, prev_hash, entry_hash) =
                row.map_err(|e| map_sql_err("read federated summary row", e))?;
            grouped.entry(node_id).or_default().push(FleetAuditEntry {
                seq: seq.max(0) as u64,
                timestamp_epoch_secs: ts.max(0) as u64,
                kind: FleetAuditEventKind::parse_str(&kind_s)?,
                job_id,
                repo_id,
                actor,
                detail,
                prev_hash,
                entry_hash,
            });
        }

        let mut nodes = Vec::with_capacity(grouped.len());
        let mut total_entries = 0usize;
        for (node_id, entries) in &grouped {
            verify_fleet_audit_chain(entries)?;
            total_entries += entries.len();
            let (tip_seq, tip_hash) = match entries.last() {
                Some(tip) => (tip.seq, tip.entry_hash.clone()),
                None => (0, FLEET_AUDIT_GENESIS_HASH.to_string()),
            };
            nodes.push(FederatedNodeStatus {
                node_id: node_id.clone(),
                entry_count: entries.len(),
                tip_seq,
                tip_hash,
            });
        }
        let federated_root_sha256 = compute_federated_audit_root(&nodes);
        Ok(FederatedAuditSummary {
            node_count: nodes.len(),
            total_entries,
            federated_root_sha256,
            nodes,
        })
    }
}
