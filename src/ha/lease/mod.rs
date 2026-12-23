//! Leader lease manager (`LeaseManager`) with pluggable etcd, Consul, and in-memory backends.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Default distributed lease key used for single-active Omega leader election.
pub const DEFAULT_LEASE_KEY: &str = "omega/adaptive/leader";
/// Default leader lease TTL (15 seconds).
pub const DEFAULT_LEASE_TTL: Duration = Duration::from_secs(15);

/// Configuration for [`LeaseManager`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseConfig {
    /// Logical lease key / lock path in the coordination backend.
    pub lease_key: String,
    /// Unique identifier for this process / node (for example pod name or UUID).
    pub holder_id: String,
    /// Lease time-to-live before automatic expiration and failover.
    pub ttl: Duration,
    /// Recommended heartbeat renewal interval (must be shorter than `ttl`).
    pub renew_interval: Duration,
}

impl LeaseConfig {
    /// Creates a new [`LeaseConfig`] with a sensible default renewal interval (`ttl / 3`).
    pub fn new(
        lease_key: impl Into<String>,
        holder_id: impl Into<String>,
        ttl: Duration,
    ) -> Result<Self, LeaseError> {
        let lease_key = lease_key.into();
        let holder_id = holder_id.into();
        if lease_key.trim().is_empty() {
            return Err(LeaseError::InvalidConfig(
                "lease_key must not be empty".to_string(),
            ));
        }
        if holder_id.trim().is_empty() {
            return Err(LeaseError::InvalidConfig(
                "holder_id must not be empty".to_string(),
            ));
        }
        if ttl.is_zero() {
            return Err(LeaseError::InvalidConfig(
                "ttl must be greater than zero".to_string(),
            ));
        }
        let renew_interval = Duration::from_millis((ttl.as_millis() as u64 / 3).max(1));
        Ok(Self {
            lease_key,
            holder_id,
            ttl,
            renew_interval,
        })
    }

    /// Overrides the heartbeat renewal interval.
    pub fn with_renew_interval(mut self, renew_interval: Duration) -> Result<Self, LeaseError> {
        if renew_interval.is_zero() || renew_interval >= self.ttl {
            return Err(LeaseError::InvalidConfig(
                "renew_interval must be > 0 and < ttl".to_string(),
            ));
        }
        self.renew_interval = renew_interval;
        Ok(self)
    }
}

/// Serializable TOML configuration for hot-reloading lease TTL settings (integrates with M1-2).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LeaseTtlFileConfig {
    /// Lease TTL in milliseconds.
    pub ttl_ms: u64,
    /// Optional heartbeat renewal interval in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renew_interval_ms: Option<u64>,
}

/// Snapshot of an active leader lease with a monotonic fencing epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseState {
    /// Node identifier that currently holds the lease.
    pub holder_id: String,
    /// Strictly increasing fencing epoch incremented on every new acquisition.
    pub epoch: u64,
    /// Lease expiration timestamp in milliseconds since Unix epoch.
    pub expires_at_ms: u64,
}

/// Errors produced by [`LeaseManager`] and [`LeaseBackend`] implementations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseError {
    /// Invalid lease configuration or hot-reload file contents.
    InvalidConfig(String),
    /// Current node does not hold the leader lease.
    NotLeader {
        /// Current leader identifier if known.
        current_holder: Option<String>,
    },
    /// Previously held lease expired before renewal.
    Expired,
    /// Coordination backend I/O, HTTP, or serialization failure.
    Backend(String),
    /// Local lease is invalidated, but remote release/revoke/destroy cleanup failed.
    CleanupFailed {
        /// Remote resource or cleanup operation that failed.
        resource: String,
        /// Underlying backend or transport error message.
        detail: String,
    },
}

impl LeaseError {
    /// Returns `true` when this error indicates the lease is expired or held by another node.
    pub fn is_lease_invalidated(&self) -> bool {
        matches!(self, Self::Expired | Self::NotLeader { .. })
    }

    /// Returns `true` when local leadership ended but remote resource cleanup failed.
    pub fn is_cleanup_failed(&self) -> bool {
        matches!(self, Self::CleanupFailed { .. })
    }
}

impl fmt::Display for LeaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid lease config: {msg}"),
            Self::NotLeader {
                current_holder: Some(holder),
            } => write!(f, "node is not leader (current leader: {holder})"),
            Self::NotLeader {
                current_holder: None,
            } => write!(f, "node is not leader"),
            Self::Expired => write!(f, "leader lease expired"),
            Self::Backend(msg) => write!(f, "lease backend error: {msg}"),
            Self::CleanupFailed { resource, detail } => {
                write!(f, "lease cleanup failed for {resource}: {detail}")
            }
        }
    }
}

impl std::error::Error for LeaseError {}

/// Pluggable distributed coordination backend for [`LeaseManager`].
pub trait LeaseBackend: Send + Sync {
    /// Attempts to acquire `key` for `holder_id` for `ttl`.
    ///
    /// Returns `Ok(Some(state))` on acquisition (or re-entrant renewal by the same holder),
    /// or `Ok(None)` if another live holder owns the lease.
    fn try_acquire(
        &self,
        key: &str,
        holder_id: &str,
        ttl: Duration,
    ) -> Result<Option<LeaseState>, LeaseError>;

    /// Renews an existing lease matching `(key, holder_id, epoch)`.
    ///
    /// Returns `Ok(Some(updated))` if still held, or `Ok(None)` if expired/lost.
    fn renew(
        &self,
        key: &str,
        holder_id: &str,
        epoch: u64,
        ttl: Duration,
    ) -> Result<Option<LeaseState>, LeaseError>;

    /// Voluntarily releases a lease matching `(key, holder_id, epoch)`.
    fn release(&self, key: &str, holder_id: &str, epoch: u64) -> Result<(), LeaseError>;

    /// Returns the currently active (unexpired) lease for `key`, if any.
    fn current(&self, key: &str) -> Result<Option<LeaseState>, LeaseError>;

    /// Updates the backend's configured TTL when [`LeaseManager`] hot-reloads TTL settings.
    fn set_ttl(&self, _ttl: Duration) {}

    /// Low-cardinality backend kind label used in operational metrics (`in_memory`, `etcd`, `consul`, `custom`).
    fn backend_kind(&self) -> &'static str {
        "custom"
    }

    /// Returns the backend's current clock time in Unix milliseconds.
    fn now_ms(&self) -> u64 {
        system_now_ms()
    }
}

fn system_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn duration_to_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis())
        .unwrap_or(u64::MAX)
        .max(1)
}

#[derive(Debug, Default)]
struct InMemorySlot {
    epoch: u64,
    active: Option<LeaseState>,
}

/// Deterministic, thread-safe in-memory [`LeaseBackend`] with an injectable clock.
///
/// Ideal for local single-host coordination and deterministic failover unit tests.
pub struct InMemoryLeaseBackend {
    slots: Mutex<BTreeMap<String, InMemorySlot>>,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl fmt::Debug for InMemoryLeaseBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InMemoryLeaseBackend").finish()
    }
}

impl Default for InMemoryLeaseBackend {
    fn default() -> Self {
        Self::new()
    }
}

fn monotonic_wall_clock() -> Arc<dyn Fn() -> u64 + Send + Sync> {
    let base_wall_ms = system_now_ms();
    let base_instant = Instant::now();
    Arc::new(move || {
        let elapsed_ms = u64::try_from(base_instant.elapsed().as_millis()).unwrap_or(u64::MAX);
        base_wall_ms.saturating_add(elapsed_ms)
    })
}

impl InMemoryLeaseBackend {
    /// Creates an in-memory lease backend backed by a monotonic clock anchored to Unix wall time.
    pub fn new() -> Self {
        Self {
            slots: Mutex::new(BTreeMap::new()),
            clock: monotonic_wall_clock(),
        }
    }

    /// Creates an in-memory lease backend backed by a custom millisecond clock.
    pub fn with_clock(clock: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        Self {
            slots: Mutex::new(BTreeMap::new()),
            clock,
        }
    }

    fn lock_slots(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, BTreeMap<String, InMemorySlot>>, LeaseError> {
        self.slots
            .lock()
            .map_err(|_| LeaseError::Backend("in-memory lease mutex poisoned".to_string()))
    }
}

impl LeaseBackend for InMemoryLeaseBackend {
    fn try_acquire(
        &self,
        key: &str,
        holder_id: &str,
        ttl: Duration,
    ) -> Result<Option<LeaseState>, LeaseError> {
        let now = (self.clock)();
        let ttl_ms = ttl.as_millis() as u64;
        let mut slots = self.lock_slots()?;
        let slot = slots.entry(key.to_string()).or_default();

        if let Some(ref cur) = slot.active {
            if cur.expires_at_ms > now {
                if cur.holder_id == holder_id {
                    let renewed = LeaseState {
                        holder_id: cur.holder_id.clone(),
                        epoch: cur.epoch,
                        expires_at_ms: now.saturating_add(ttl_ms),
                    };
                    slot.active = Some(renewed.clone());
                    return Ok(Some(renewed));
                }
                return Ok(None);
            }
        }

        slot.epoch = slot.epoch.saturating_add(1);
        let acquired = LeaseState {
            holder_id: holder_id.to_string(),
            epoch: slot.epoch,
            expires_at_ms: now.saturating_add(ttl_ms),
        };
        slot.active = Some(acquired.clone());
        Ok(Some(acquired))
    }

    fn renew(
        &self,
        key: &str,
        holder_id: &str,
        epoch: u64,
        ttl: Duration,
    ) -> Result<Option<LeaseState>, LeaseError> {
        let now = (self.clock)();
        let ttl_ms = ttl.as_millis() as u64;
        let mut slots = self.lock_slots()?;
        let Some(slot) = slots.get_mut(key) else {
            return Ok(None);
        };
        let Some(ref cur) = slot.active else {
            return Ok(None);
        };
        if cur.expires_at_ms <= now || cur.holder_id != holder_id || cur.epoch != epoch {
            return Ok(None);
        }
        let renewed = LeaseState {
            holder_id: cur.holder_id.clone(),
            epoch: cur.epoch,
            expires_at_ms: now.saturating_add(ttl_ms),
        };
        slot.active = Some(renewed.clone());
        Ok(Some(renewed))
    }

    fn release(&self, key: &str, holder_id: &str, epoch: u64) -> Result<(), LeaseError> {
        let mut slots = self.lock_slots()?;
        if let Some(slot) = slots.get_mut(key) {
            if let Some(ref cur) = slot.active {
                if cur.holder_id == holder_id && cur.epoch == epoch {
                    slot.active = None;
                }
            }
        }
        Ok(())
    }

    fn current(&self, key: &str) -> Result<Option<LeaseState>, LeaseError> {
        let now = (self.clock)();
        let slots = self.lock_slots()?;
        Ok(slots
            .get(key)
            .and_then(|s| s.active.as_ref())
            .filter(|lease| lease.expires_at_ms > now)
            .cloned())
    }

    fn backend_kind(&self) -> &'static str {
        "in_memory"
    }

    fn now_ms(&self) -> u64 {
        (self.clock)()
    }
}

mod manager;
#[cfg(feature = "ureq")]
mod remote;
#[cfg(test)]
mod tests;

pub use manager::{LeaseCleanupMetrics, LeaseManager, LeaseOperationalMetrics};
#[cfg(feature = "ureq")]
pub use remote::{ConsulLeaseBackend, EtcdLeaseBackend, LeaseTransportConfig};
