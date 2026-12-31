//! Tamper-evident SHA-256 hash-chained Fleet & Control Plane Audit Ledger (`v9.0` Phase 3).
//!
//! Every entry links cryptographically to its predecessor via `prev_hash -> entry_hash`,
//! enabling fail-closed tamper detection (`verify_chain`) across restarts, CLI tools,
//! Python SDKs, Omega Studio, and the optional SQLite backend (`SqliteFleetAuditStore`).

use omega_core::safety::crypto::sha256;
use omega_core::{OmegaError, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static AUDIT_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Maximum audit entries retained in a single JSON [`FleetAuditLedger`] file.
pub const MAX_FLEET_AUDIT_ENTRIES: usize = 4_096;
/// Maximum serialized audit ledger file size (`4 MiB`).
pub const MAX_FLEET_AUDIT_BYTES: u64 = 4 * 1024 * 1024;
/// Genesis `prev_hash` for sequence number 1 (64 hex zeroes).
pub const FLEET_AUDIT_GENESIS_HASH: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

/// Category of an audited Fleet / Control Tower event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum FleetAuditEventKind {
    /// A new job was enqueued into a Fleet store.
    JobEnqueued,
    /// A worker claimed a queued job.
    JobClaimed,
    /// A job completed verification successfully.
    JobCompleted,
    /// A job failed or rolled back.
    JobFailed,
    /// A job was cancelled by an operator.
    JobCancelled,
    /// The global Fleet or Control Tower KillSwitch was tripped.
    KillSwitchTripped,
    /// A task was dispatched to a federated A2A peer.
    FederatedDispatched,
    /// A cross-repository memory graph lesson was recorded or transferred.
    MemoryGraphUpdated,
}

impl FleetAuditEventKind {
    /// Stable canonical string representation used in SHA-256 preimages and SQL rows.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::JobEnqueued => "job_enqueued",
            Self::JobClaimed => "job_claimed",
            Self::JobCompleted => "job_completed",
            Self::JobFailed => "job_failed",
            Self::JobCancelled => "job_cancelled",
            Self::KillSwitchTripped => "kill_switch_tripped",
            Self::FederatedDispatched => "federated_dispatched",
            Self::MemoryGraphUpdated => "memory_graph_updated",
        }
    }

    /// Parses a canonical event kind string (case-insensitive).
    pub fn parse_str(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "job_enqueued" => Ok(Self::JobEnqueued),
            "job_claimed" => Ok(Self::JobClaimed),
            "job_completed" => Ok(Self::JobCompleted),
            "job_failed" => Ok(Self::JobFailed),
            "job_cancelled" => Ok(Self::JobCancelled),
            "kill_switch_tripped" => Ok(Self::KillSwitchTripped),
            "federated_dispatched" => Ok(Self::FederatedDispatched),
            "memory_graph_updated" => Ok(Self::MemoryGraphUpdated),
            other => Err(OmegaError::Config(format!(
                "unknown FleetAuditEventKind '{other}'"
            ))),
        }
    }
}

/// Single SHA-256 hash-chained audit record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetAuditEntry {
    /// Strictly increasing 1-based sequence number.
    pub seq: u64,
    /// Unix epoch seconds when the event was recorded.
    pub timestamp_epoch_secs: u64,
    /// Event category.
    pub kind: FleetAuditEventKind,
    /// Optional associated Fleet job ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    /// Optional associated repository identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_id: Option<String>,
    /// Operator, daemon, or peer identity that initiated the event.
    pub actor: String,
    /// Human-readable non-secret event detail (bounded to 512 chars).
    pub detail: String,
    /// `entry_hash` of entry `seq - 1` (or [`FLEET_AUDIT_GENESIS_HASH`] for `seq == 1`).
    pub prev_hash: String,
    /// Lowercase hex SHA-256 digest committing to all fields above.
    pub entry_hash: String,
}

/// Computes the deterministic SHA-256 lowercase hex digest for a [`FleetAuditEntry`].
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn compute_fleet_audit_entry_hash(
    seq: u64,
    timestamp_epoch_secs: u64,
    kind: FleetAuditEventKind,
    job_id: Option<&str>,
    repo_id: Option<&str>,
    actor: &str,
    detail: &str,
    prev_hash: &str,
) -> String {
    let preimage = format!(
        "omega-fleet-audit-v9|{}|{}|{}|{}|{}|{}|{}|{}",
        seq,
        timestamp_epoch_secs,
        kind.as_str(),
        job_id.unwrap_or(""),
        repo_id.unwrap_or(""),
        actor,
        detail,
        prev_hash
    );
    let digest = sha256(preimage.as_bytes());
    let mut hex = String::with_capacity(64);
    for b in digest {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

/// Verifies a contiguous slice of [`FleetAuditEntry`] records from genesis (`seq == 1`) fail-closed.
/// Returns the verified entry count on success.
pub fn verify_fleet_audit_chain(entries: &[FleetAuditEntry]) -> Result<usize> {
    let mut expected_prev = FLEET_AUDIT_GENESIS_HASH.to_string();
    for (expected_seq, entry) in (1u64..).zip(entries.iter()) {
        if entry.seq != expected_seq {
            return Err(OmegaError::ConstraintViolation(format!(
                "fleet audit chain sequence gap/mismatch: expected seq {expected_seq}, found {}",
                entry.seq
            )));
        }
        if entry.prev_hash != expected_prev {
            return Err(OmegaError::ConstraintViolation(format!(
                "fleet audit chain broken at seq {}: prev_hash mismatch",
                entry.seq
            )));
        }
        let recomputed = compute_fleet_audit_entry_hash(
            entry.seq,
            entry.timestamp_epoch_secs,
            entry.kind,
            entry.job_id.as_deref(),
            entry.repo_id.as_deref(),
            &entry.actor,
            &entry.detail,
            &entry.prev_hash,
        );
        if entry.entry_hash != recomputed {
            return Err(OmegaError::ConstraintViolation(format!(
                "fleet audit tamper detected at seq {}: entry_hash mismatch",
                entry.seq
            )));
        }
        expected_prev = entry.entry_hash.clone();
    }
    Ok(entries.len())
}

/// Append-only, tamper-evident SHA-256 Fleet Audit Ledger with atomic `0o600` persistence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FleetAuditLedger {
    schema_version: u32,
    entries: Vec<FleetAuditEntry>,
}

impl Default for FleetAuditLedger {
    fn default() -> Self {
        Self::new()
    }
}

impl FleetAuditLedger {
    /// Creates an empty [`FleetAuditLedger`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            schema_version: 1,
            entries: Vec::new(),
        }
    }

    /// Loads an existing ledger from `path` and verifies its SHA-256 hash chain fail-closed.
    /// Returns an empty ledger if `path` does not exist yet.
    pub fn load_or_default(path: &Path) -> Result<Self> {
        match fs::metadata(path) {
            Ok(meta) => {
                if meta.len() > MAX_FLEET_AUDIT_BYTES {
                    return Err(OmegaError::ConstraintViolation(format!(
                        "fleet audit ledger '{}' exceeds MAX_FLEET_AUDIT_BYTES ({MAX_FLEET_AUDIT_BYTES})",
                        path.display()
                    )));
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::new()),
            Err(e) => {
                return Err(OmegaError::Persist(format!(
                    "failed inspecting fleet audit ledger '{}': {e}",
                    path.display()
                )))
            }
        }
        let f = File::open(path).map_err(|e| {
            OmegaError::Persist(format!(
                "failed opening fleet audit ledger '{}': {e}",
                path.display()
            ))
        })?;
        let mut raw = Vec::new();
        f.take(MAX_FLEET_AUDIT_BYTES + 1)
            .read_to_end(&mut raw)
            .map_err(|e| OmegaError::Persist(format!("failed reading fleet audit ledger: {e}")))?;
        if raw.len() as u64 > MAX_FLEET_AUDIT_BYTES {
            return Err(OmegaError::ConstraintViolation(
                "fleet audit ledger payload exceeded MAX_FLEET_AUDIT_BYTES".into(),
            ));
        }
        let ledger: Self = serde_json::from_slice(&raw)
            .map_err(|e| OmegaError::Persist(format!("corrupted fleet audit ledger JSON: {e}")))?;
        ledger.verify_chain()?;
        Ok(ledger)
    }

    /// Atomically persists the ledger via temp-file write + rename (`0o600` on Unix).
    pub fn save_to(&self, path: &Path) -> Result<()> {
        self.verify_chain()?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| {
                    OmegaError::Persist(format!(
                        "failed creating fleet audit ledger dir '{}': {e}",
                        parent.display()
                    ))
                })?;
            }
        }
        let encoded = serde_json::to_vec_pretty(self)
            .map_err(|e| OmegaError::Persist(format!("failed encoding fleet audit ledger: {e}")))?;
        if encoded.len() as u64 > MAX_FLEET_AUDIT_BYTES {
            return Err(OmegaError::ConstraintViolation(
                "serialized fleet audit ledger exceeds MAX_FLEET_AUDIT_BYTES".into(),
            ));
        }
        let seq = AUDIT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("audit.tmp.{}.{seq}", std::process::id()));
        let mut opts = OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&tmp)
            .map_err(|e| OmegaError::Persist(format!("failed creating temp audit file: {e}")))?;
        f.write_all(&encoded)
            .and_then(|()| f.sync_all())
            .map_err(|e| {
                let _ = fs::remove_file(&tmp);
                OmegaError::Persist(format!("failed writing temp audit file: {e}"))
            })?;
        drop(f);
        fs::rename(&tmp, path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            OmegaError::Persist(format!(
                "failed atomically renaming fleet audit ledger to '{}': {e}",
                path.display()
            ))
        })?;
        Ok(())
    }

    /// Appends a new hash-chained event to the ledger (enforcing [`MAX_FLEET_AUDIT_ENTRIES`]).
    pub fn append(
        &mut self,
        kind: FleetAuditEventKind,
        job_id: Option<String>,
        repo_id: Option<String>,
        actor: impl Into<String>,
        detail: impl Into<String>,
    ) -> Result<FleetAuditEntry> {
        if self.entries.len() >= MAX_FLEET_AUDIT_ENTRIES {
            return Err(OmegaError::ConstraintViolation(format!(
                "fleet audit ledger reached MAX_FLEET_AUDIT_ENTRIES ({MAX_FLEET_AUDIT_ENTRIES}); rotate ledger before appending"
            )));
        }
        let actor_str: String = actor.into().trim().chars().take(128).collect();
        if actor_str.is_empty() {
            return Err(OmegaError::Config(
                "fleet audit actor must not be empty".into(),
            ));
        }
        let detail_str: String = detail.into().trim().chars().take(512).collect();
        let (seq, prev_hash) = match self.entries.last() {
            Some(last) => (last.seq + 1, last.entry_hash.clone()),
            None => (1, FLEET_AUDIT_GENESIS_HASH.to_string()),
        };
        let timestamp_epoch_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let entry_hash = compute_fleet_audit_entry_hash(
            seq,
            timestamp_epoch_secs,
            kind,
            job_id.as_deref(),
            repo_id.as_deref(),
            &actor_str,
            &detail_str,
            &prev_hash,
        );
        let entry = FleetAuditEntry {
            seq,
            timestamp_epoch_secs,
            kind,
            job_id,
            repo_id,
            actor: actor_str,
            detail: detail_str,
            prev_hash,
            entry_hash,
        };
        self.entries.push(entry.clone());
        Ok(entry)
    }

    /// Returns all entries in sequence order.
    #[must_use]
    pub fn entries(&self) -> &[FleetAuditEntry] {
        &self.entries
    }

    /// Returns entries with `seq > since_seq`.
    #[must_use]
    pub fn entries_since(&self, since_seq: u64) -> Vec<FleetAuditEntry> {
        self.entries
            .iter()
            .filter(|e| e.seq > since_seq)
            .cloned()
            .collect()
    }

    /// Returns the latest `entry_hash` (or [`FLEET_AUDIT_GENESIS_HASH`] when empty).
    #[must_use]
    pub fn head_hash(&self) -> &str {
        self.entries
            .last()
            .map(|e| e.entry_hash.as_str())
            .unwrap_or(FLEET_AUDIT_GENESIS_HASH)
    }

    /// Verifies the full SHA-256 chain from genesis to head fail-closed.
    pub fn verify_chain(&self) -> Result<usize> {
        verify_fleet_audit_chain(&self.entries)
    }
}
