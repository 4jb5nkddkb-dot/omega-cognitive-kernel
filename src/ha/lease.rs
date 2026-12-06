//! Leader lease manager (`LeaseManager`) with pluggable etcd, Consul, and in-memory backends.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

impl InMemoryLeaseBackend {
    /// Creates an in-memory lease backend backed by the system wall clock.
    pub fn new() -> Self {
        Self {
            slots: Mutex::new(BTreeMap::new()),
            clock: Arc::new(system_now_ms),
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

    fn now_ms(&self) -> u64 {
        (self.clock)()
    }
}

#[cfg(feature = "ureq")]
type LeaseHandleKey = (String, String, u64);
#[cfg(feature = "ureq")]
type LeaseHandleMap<T> = Arc<Mutex<BTreeMap<LeaseHandleKey, T>>>;

/// Minimal etcd v3 HTTP JSON gateway [`LeaseBackend`] (`/v3/lease/*` & `/v3/kv/*`).
#[cfg(feature = "ureq")]
#[cfg_attr(docsrs, doc(cfg(feature = "ureq")))]
#[derive(Debug, Clone)]
pub struct EtcdLeaseBackend {
    endpoint: String,
    ttl: Duration,
    lease_ids: LeaseHandleMap<i64>,
}

#[cfg(feature = "ureq")]
impl EtcdLeaseBackend {
    /// Creates an etcd v3 HTTP gateway lease backend (for example `http://127.0.0.1:2379`).
    pub fn new(endpoint: impl Into<String>) -> Result<Self, LeaseError> {
        Self::new_with_ttl(endpoint, DEFAULT_LEASE_TTL)
    }

    /// Creates an etcd backend with the configured lease TTL.
    pub fn new_with_ttl(endpoint: impl Into<String>, ttl: Duration) -> Result<Self, LeaseError> {
        let endpoint = endpoint.into().trim_end_matches('/').to_string();
        if endpoint.is_empty() {
            return Err(LeaseError::InvalidConfig(
                "etcd endpoint must not be empty".to_string(),
            ));
        }
        if ttl.is_zero() {
            return Err(LeaseError::InvalidConfig(
                "etcd lease TTL must be greater than zero".to_string(),
            ));
        }
        Ok(Self {
            endpoint,
            ttl,
            lease_ids: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    fn post_json(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, LeaseError> {
        let url = format!("{}{path}", self.endpoint);
        let payload = serde_json::to_string(body)
            .map_err(|e| LeaseError::Backend(format!("etcd JSON encode {path} failed: {e}")))?;
        let mut resp = ureq::post(&url)
            .header("Content-Type", "application/json")
            .send(payload)
            .map_err(|e| LeaseError::Backend(format!("etcd POST {path} failed: {e}")))?;
        let text = resp
            .body_mut()
            .read_to_string()
            .map_err(|e| LeaseError::Backend(format!("etcd response read {path} failed: {e}")))?;
        serde_json::from_str(&text)
            .map_err(|e| LeaseError::Backend(format!("etcd JSON decode {path} failed: {e}")))
    }
}

#[cfg(feature = "ureq")]
impl LeaseBackend for EtcdLeaseBackend {
    fn try_acquire(
        &self,
        key: &str,
        holder_id: &str,
        ttl: Duration,
    ) -> Result<Option<LeaseState>, LeaseError> {
        let ttl_secs = ttl.as_secs().max(1) as i64;
        let grant = self.post_json("/v3/lease/grant", &serde_json::json!({ "TTL": ttl_secs }))?;
        let lease_id: i64 = grant
            .get("ID")
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse().ok())
                    .or_else(|| v.as_i64())
            })
            .ok_or_else(|| LeaseError::Backend("etcd grant response missing ID".to_string()))?;

        let key_b64 = encode_base64(key.as_bytes());
        let val_b64 = encode_base64(holder_id.as_bytes());
        let txn = self.post_json(
            "/v3/kv/txn",
            &serde_json::json!({
                "compare": [{
                    "target": "CREATE",
                    "key": key_b64,
                    "create_revision": "0"
                }],
                "success": [{
                    "request_put": {
                        "key": key_b64,
                        "value": val_b64,
                        "lease": lease_id.to_string()
                    }
                }]
            }),
        )?;

        if !txn
            .get("succeeded")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            let _ = self.post_json(
                "/v3/lease/revoke",
                &serde_json::json!({ "ID": lease_id.to_string() }),
            );
            return Ok(None);
        }

        let epoch = txn
            .get("header")
            .and_then(|h| h.get("revision"))
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<u64>().ok())
                    .or_else(|| v.as_u64())
            })
            .ok_or_else(|| {
                LeaseError::Backend("etcd transaction response is missing revision".to_string())
            })?;
        if epoch == 0 {
            let _ = self.post_json(
                "/v3/lease/revoke",
                &serde_json::json!({ "ID": lease_id.to_string() }),
            );
            return Err(LeaseError::Backend(
                "etcd transaction returned an invalid zero revision".to_string(),
            ));
        }

        if let Ok(mut map) = self.lease_ids.lock() {
            map.insert((key.to_string(), holder_id.to_string(), epoch), lease_id);
        }
        Ok(Some(LeaseState {
            holder_id: holder_id.to_string(),
            epoch,
            expires_at_ms: system_now_ms().saturating_add(ttl.as_millis() as u64),
        }))
    }

    fn renew(
        &self,
        key: &str,
        holder_id: &str,
        epoch: u64,
        ttl: Duration,
    ) -> Result<Option<LeaseState>, LeaseError> {
        let lease_id = self.lease_ids.lock().ok().and_then(|m| {
            m.get(&(key.to_string(), holder_id.to_string(), epoch))
                .copied()
        });
        let Some(lease_id) = lease_id else {
            return Ok(None);
        };
        let resp = self.post_json(
            "/v3/lease/keepalive",
            &serde_json::json!({ "ID": lease_id.to_string() }),
        )?;
        let new_ttl = resp
            .get("result")
            .and_then(|r| r.get("TTL"))
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<i64>().ok())
                    .or_else(|| v.as_i64())
            })
            .unwrap_or(0);
        if new_ttl <= 0 {
            return Ok(None);
        }
        let Some(active) = self.current(key)? else {
            return Ok(None);
        };
        if active.holder_id != holder_id || active.epoch != epoch {
            return Ok(None);
        }
        Ok(Some(LeaseState {
            holder_id: holder_id.to_string(),
            epoch,
            expires_at_ms: system_now_ms().saturating_add(ttl.as_millis() as u64),
        }))
    }

    fn release(&self, key: &str, holder_id: &str, epoch: u64) -> Result<(), LeaseError> {
        let lease_id = self
            .lease_ids
            .lock()
            .ok()
            .and_then(|mut m| m.remove(&(key.to_string(), holder_id.to_string(), epoch)));
        if let Some(lease_id) = lease_id {
            let _ = self.post_json(
                "/v3/lease/revoke",
                &serde_json::json!({ "ID": lease_id.to_string() }),
            )?;
        }
        Ok(())
    }

    fn current(&self, key: &str) -> Result<Option<LeaseState>, LeaseError> {
        let resp = self.post_json(
            "/v3/kv/range",
            &serde_json::json!({ "key": encode_base64(key.as_bytes()) }),
        )?;
        let Some(kv) = resp
            .get("kvs")
            .and_then(serde_json::Value::as_array)
            .and_then(|arr| arr.first())
        else {
            return Ok(None);
        };
        let holder_b64 = kv
            .get("value")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let holder_bytes = decode_base64(holder_b64).unwrap_or_default();
        let holder_id = String::from_utf8_lossy(&holder_bytes).into_owned();
        let epoch = kv
            .get("mod_revision")
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<u64>().ok())
                    .or_else(|| v.as_u64())
            })
            .ok_or_else(|| {
                LeaseError::Backend("etcd KV entry is missing mod_revision".to_string())
            })?;
        if epoch == 0 {
            return Err(LeaseError::Backend(
                "etcd KV entry has an invalid zero mod_revision".to_string(),
            ));
        }
        Ok(Some(LeaseState {
            holder_id,
            epoch,
            expires_at_ms: system_now_ms().saturating_add(self.ttl.as_millis() as u64),
        }))
    }
}

/// Minimal Consul HTTP Session/KV [`LeaseBackend`] (`/v1/session/*` & `/v1/kv/*`).
#[cfg(feature = "ureq")]
#[cfg_attr(docsrs, doc(cfg(feature = "ureq")))]
#[derive(Debug, Clone)]
pub struct ConsulLeaseBackend {
    endpoint: String,
    ttl: Duration,
    sessions: LeaseHandleMap<String>,
}

#[cfg(feature = "ureq")]
impl ConsulLeaseBackend {
    /// Creates a Consul HTTP API lease backend (for example `http://127.0.0.1:8500`).
    pub fn new(endpoint: impl Into<String>) -> Result<Self, LeaseError> {
        Self::new_with_ttl(endpoint, DEFAULT_LEASE_TTL)
    }

    /// Creates a Consul backend with the configured lease TTL.
    pub fn new_with_ttl(endpoint: impl Into<String>, ttl: Duration) -> Result<Self, LeaseError> {
        let endpoint = endpoint.into().trim_end_matches('/').to_string();
        if endpoint.is_empty() {
            return Err(LeaseError::InvalidConfig(
                "Consul endpoint must not be empty".to_string(),
            ));
        }
        if ttl.is_zero() {
            return Err(LeaseError::InvalidConfig(
                "Consul lease TTL must be greater than zero".to_string(),
            ));
        }
        Ok(Self {
            endpoint,
            ttl,
            sessions: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }
}

#[cfg(feature = "ureq")]
impl LeaseBackend for ConsulLeaseBackend {
    fn try_acquire(
        &self,
        key: &str,
        holder_id: &str,
        ttl: Duration,
    ) -> Result<Option<LeaseState>, LeaseError> {
        let ttl_str = format!("{}s", ttl.as_secs().max(10));
        let create_url = format!("{}/v1/session/create", self.endpoint);
        let create_payload = serde_json::to_string(&serde_json::json!({
            "Name": format!("omega-lease-{holder_id}"),
            "TTL": ttl_str,
            "Behavior": "delete",
            "LockDelay": "0s"
        }))
        .map_err(|e| LeaseError::Backend(format!("Consul session JSON encode failed: {e}")))?;
        let mut create_resp = ureq::put(&create_url)
            .header("Content-Type", "application/json")
            .send(create_payload)
            .map_err(|e| LeaseError::Backend(format!("Consul session create failed: {e}")))?;
        let create_text = create_resp
            .body_mut()
            .read_to_string()
            .map_err(|e| LeaseError::Backend(format!("Consul session read failed: {e}")))?;
        let create_json: serde_json::Value = serde_json::from_str(&create_text)
            .map_err(|e| LeaseError::Backend(format!("Consul session JSON decode failed: {e}")))?;
        let session_id = create_json
            .get("ID")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| LeaseError::Backend("Consul session response missing ID".to_string()))?
            .to_string();

        let encoded_key = encode_consul_path(key);
        let acq_url = format!("{}/v1/kv/{encoded_key}?acquire={session_id}", self.endpoint);
        let mut acq_resp = ureq::put(&acq_url)
            .send(holder_id)
            .map_err(|e| LeaseError::Backend(format!("Consul KV acquire failed: {e}")))?;
        let acq_text = acq_resp
            .body_mut()
            .read_to_string()
            .map_err(|e| LeaseError::Backend(format!("Consul KV acquire read failed: {e}")))?;
        let acquired: bool = serde_json::from_str(acq_text.trim())
            .map_err(|e| LeaseError::Backend(format!("Consul KV acquire decode failed: {e}")))?;

        if !acquired {
            let destroy_url = format!("{}/v1/session/destroy/{session_id}", self.endpoint);
            let _ = ureq::put(&destroy_url).send_empty();
            return Ok(None);
        }

        // Consul's ModifyIndex is the fencing sequence for the KV key.  Do not
        // use a process-local counter here: `current()` also obtains the
        // epoch from ModifyIndex, and a local counter would diverge after
        // restart or whenever another Consul KV write advances the index.
        let current = self.current(key)?;
        let Some(current) = current else {
            let destroy_url = format!("{}/v1/session/destroy/{session_id}", self.endpoint);
            let _ = ureq::put(&destroy_url).send_empty();
            return Err(LeaseError::Backend(
                "Consul acquired a lease but the KV fencing index could not be read".to_string(),
            ));
        };
        if current.holder_id != holder_id {
            let destroy_url = format!("{}/v1/session/destroy/{session_id}", self.endpoint);
            let _ = ureq::put(&destroy_url).send_empty();
            return Err(LeaseError::Backend(
                "Consul KV lease holder changed during acquisition".to_string(),
            ));
        }
        let epoch = current.epoch;
        if epoch == 0 {
            let destroy_url = format!("{}/v1/session/destroy/{session_id}", self.endpoint);
            let _ = ureq::put(&destroy_url).send_empty();
            return Err(LeaseError::Backend(
                "Consul KV lease is missing a fencing ModifyIndex".to_string(),
            ));
        };
        if let Ok(mut map) = self.sessions.lock() {
            map.insert((key.to_string(), holder_id.to_string(), epoch), session_id);
        }
        Ok(Some(LeaseState {
            holder_id: holder_id.to_string(),
            epoch,
            expires_at_ms: system_now_ms().saturating_add(ttl.as_millis() as u64),
        }))
    }

    fn renew(
        &self,
        key: &str,
        holder_id: &str,
        epoch: u64,
        ttl: Duration,
    ) -> Result<Option<LeaseState>, LeaseError> {
        let session_id = self.sessions.lock().ok().and_then(|m| {
            m.get(&(key.to_string(), holder_id.to_string(), epoch))
                .cloned()
        });
        let Some(session_id) = session_id else {
            return Ok(None);
        };
        let url = format!("{}/v1/session/renew/{session_id}", self.endpoint);
        match ureq::put(&url).send_empty() {
            Ok(_) => {
                let Some(active) = self.current(key)? else {
                    return Ok(None);
                };
                if active.holder_id != holder_id || active.epoch != epoch {
                    return Ok(None);
                }
                Ok(Some(LeaseState {
                    holder_id: holder_id.to_string(),
                    epoch,
                    expires_at_ms: system_now_ms().saturating_add(ttl.as_millis() as u64),
                }))
            }
            Err(_) => Ok(None),
        }
    }

    fn release(&self, key: &str, holder_id: &str, epoch: u64) -> Result<(), LeaseError> {
        let session_id = self
            .sessions
            .lock()
            .ok()
            .and_then(|mut m| m.remove(&(key.to_string(), holder_id.to_string(), epoch)));
        if let Some(session_id) = session_id {
            let encoded_key = encode_consul_path(key);
            let rel_url = format!("{}/v1/kv/{encoded_key}?release={session_id}", self.endpoint);
            let _ = ureq::put(&rel_url).send_empty();
            let destroy_url = format!("{}/v1/session/destroy/{session_id}", self.endpoint);
            let _ = ureq::put(&destroy_url).send_empty();
        }
        Ok(())
    }

    fn current(&self, key: &str) -> Result<Option<LeaseState>, LeaseError> {
        let encoded_key = encode_consul_path(key);
        let url = format!("{}/v1/kv/{encoded_key}", self.endpoint);
        let mut resp = match ureq::get(&url).call() {
            Ok(r) => r,
            Err(ureq::Error::StatusCode(404)) => return Ok(None),
            Err(error) => {
                return Err(LeaseError::Backend(format!(
                    "Consul KV read failed: {error}"
                )))
            }
        };
        let arr_text = resp
            .body_mut()
            .read_to_string()
            .map_err(|e| LeaseError::Backend(format!("Consul KV read failed: {e}")))?;
        parse_consul_current_entry(&arr_text, self.ttl)
    }
}

#[cfg(feature = "ureq")]
fn parse_consul_current_entry(
    arr_text: &str,
    ttl: Duration,
) -> Result<Option<LeaseState>, LeaseError> {
    let arr: serde_json::Value = serde_json::from_str(arr_text)
        .map_err(|e| LeaseError::Backend(format!("Consul KV read decode failed: {e}")))?;
    let Some(entry) = arr.as_array().and_then(|a| a.first()) else {
        return Ok(None);
    };
    if entry
        .get("Session")
        .and_then(serde_json::Value::as_str)
        .is_none()
    {
        return Ok(None);
    }
    let val_b64 = entry
        .get("Value")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let bytes = decode_base64(val_b64).unwrap_or_default();
    let holder_id = String::from_utf8_lossy(&bytes).into_owned();
    let epoch = entry
        .get("ModifyIndex")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| LeaseError::Backend("Consul KV entry is missing ModifyIndex".to_string()))?;
    if epoch == 0 {
        return Err(LeaseError::Backend(
            "Consul KV entry has an invalid zero ModifyIndex".to_string(),
        ));
    }
    Ok(Some(LeaseState {
        holder_id,
        epoch,
        expires_at_ms: system_now_ms().saturating_add(ttl.as_millis() as u64),
    }))
}

#[cfg(feature = "ureq")]
fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(feature = "ureq")]
fn decode_base64(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if (bytes.len() & 3) != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let v0 = val(chunk[0])?;
        let v1 = val(chunk[1])?;
        let v2 = if chunk[2] == b'=' { 0 } else { val(chunk[2])? };
        let v3 = if chunk[3] == b'=' { 0 } else { val(chunk[3])? };
        let triple = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
        out.push(((triple >> 16) & 0xFF) as u8);
        if chunk[2] != b'=' {
            out.push(((triple >> 8) & 0xFF) as u8);
        }
        if chunk[3] != b'=' {
            out.push((triple & 0xFF) as u8);
        }
    }
    Some(out)
}

#[cfg(feature = "ureq")]
fn encode_consul_path(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    out
}

/// Coordinates single-active leader election, lease renewal, and fencing epochs.
#[derive(Clone)]
pub struct LeaseManager {
    backend: Arc<dyn LeaseBackend>,
    config: Arc<RwLock<LeaseConfig>>,
    local_lease: Arc<RwLock<Option<LeaseState>>>,
    operation_generation: Arc<AtomicU64>,
}

impl fmt::Debug for LeaseManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let cfg = self.config.read().ok().map(|c| c.clone());
        let local = self.local_lease.read().ok().and_then(|l| l.clone());
        f.debug_struct("LeaseManager")
            .field("config", &cfg)
            .field("local_lease", &local)
            .finish()
    }
}

impl LeaseManager {
    /// Creates a [`LeaseManager`] backed by any [`LeaseBackend`].
    pub fn new(backend: Arc<dyn LeaseBackend>, config: LeaseConfig) -> Self {
        Self {
            backend,
            config: Arc::new(RwLock::new(config)),
            local_lease: Arc::new(RwLock::new(None)),
            operation_generation: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Creates a [`LeaseManager`] backed by a fresh [`InMemoryLeaseBackend`].
    pub fn in_memory(
        lease_key: impl Into<String>,
        holder_id: impl Into<String>,
        ttl: Duration,
    ) -> Result<Self, LeaseError> {
        let config = LeaseConfig::new(lease_key, holder_id, ttl)?;
        Ok(Self::new(Arc::new(InMemoryLeaseBackend::new()), config))
    }

    /// Creates a [`LeaseManager`] backed by an [`EtcdLeaseBackend`].
    #[cfg(feature = "ureq")]
    #[cfg_attr(docsrs, doc(cfg(feature = "ureq")))]
    pub fn with_etcd(endpoint: impl Into<String>, config: LeaseConfig) -> Result<Self, LeaseError> {
        let backend = EtcdLeaseBackend::new_with_ttl(endpoint, config.ttl)?;
        Ok(Self::new(Arc::new(backend), config))
    }

    /// Creates a [`LeaseManager`] backed by a [`ConsulLeaseBackend`].
    #[cfg(feature = "ureq")]
    #[cfg_attr(docsrs, doc(cfg(feature = "ureq")))]
    pub fn with_consul(
        endpoint: impl Into<String>,
        config: LeaseConfig,
    ) -> Result<Self, LeaseError> {
        let backend = ConsulLeaseBackend::new_with_ttl(endpoint, config.ttl)?;
        Ok(Self::new(Arc::new(backend), config))
    }

    /// Returns a snapshot of the current [`LeaseConfig`].
    pub fn config(&self) -> Result<LeaseConfig, LeaseError> {
        self.config
            .read()
            .map(|c| c.clone())
            .map_err(|_| LeaseError::Backend("lease config lock poisoned".to_string()))
    }

    /// Hot-reloads the lease TTL and renewal interval from a TOML file.
    #[cfg(feature = "toml")]
    #[cfg_attr(docsrs, doc(cfg(feature = "toml")))]
    pub fn reload_ttl_from_toml<P: AsRef<std::path::Path>>(
        &self,
        path: P,
    ) -> Result<LeaseConfig, LeaseError> {
        let content = std::fs::read_to_string(path.as_ref())
            .map_err(|e| LeaseError::InvalidConfig(format!("failed to read lease config: {e}")))?;
        let parsed: LeaseTtlFileConfig = toml::from_str(&content)
            .map_err(|e| LeaseError::InvalidConfig(format!("failed to parse lease config: {e}")))?;
        if parsed.ttl_ms == 0 {
            return Err(LeaseError::InvalidConfig(
                "ttl_ms must be greater than zero".to_string(),
            ));
        }
        let ttl = Duration::from_millis(parsed.ttl_ms);
        let renew = parsed
            .renew_interval_ms
            .map(Duration::from_millis)
            .unwrap_or_else(|| Duration::from_millis((parsed.ttl_ms / 3).max(1)));
        if renew.is_zero() || renew >= ttl {
            return Err(LeaseError::InvalidConfig(
                "renew_interval_ms must be > 0 and < ttl_ms".to_string(),
            ));
        }
        let mut cfg = self
            .config
            .write()
            .map_err(|_| LeaseError::Backend("lease config lock poisoned".to_string()))?;
        cfg.ttl = ttl;
        cfg.renew_interval = renew;
        Ok(cfg.clone())
    }

    /// Attempts to acquire leadership for this node.
    pub fn try_acquire(&self) -> Result<Option<LeaseState>, LeaseError> {
        let generation = self.operation_generation.fetch_add(1, Ordering::AcqRel) + 1;
        let cfg = self.config()?;
        let acquired = self
            .backend
            .try_acquire(&cfg.lease_key, &cfg.holder_id, cfg.ttl)?;
        if self.operation_generation.load(Ordering::Acquire) != generation {
            if let Some(state) = acquired.as_ref() {
                let _ = self
                    .backend
                    .release(&cfg.lease_key, &cfg.holder_id, state.epoch);
            }
            return Ok(None);
        }
        let mut local = self
            .local_lease
            .write()
            .map_err(|_| LeaseError::Backend("local lease lock poisoned".to_string()))?;
        *local = acquired.clone();
        Ok(acquired)
    }

    /// Renews the currently held leader lease. Returns `Err(LeaseError::Expired)` if lost.
    pub fn renew(&self) -> Result<LeaseState, LeaseError> {
        let generation = self.operation_generation.load(Ordering::Acquire);
        let cfg = self.config()?;
        let cur = self.local_lease()?;
        let Some(cur) = cur else {
            return Err(LeaseError::Expired);
        };
        let renewed = self
            .backend
            .renew(&cfg.lease_key, &cfg.holder_id, cur.epoch, cfg.ttl)?;
        let mut local = self
            .local_lease
            .write()
            .map_err(|_| LeaseError::Backend("local lease lock poisoned".to_string()))?;
        if self.operation_generation.load(Ordering::Acquire) != generation
            || local.as_ref().map(|state| state.epoch) != Some(cur.epoch)
        {
            return Err(LeaseError::Expired);
        }
        match renewed {
            Some(state) => {
                *local = Some(state.clone());
                Ok(state)
            }
            None => {
                *local = None;
                Err(LeaseError::Expired)
            }
        }
    }

    /// Voluntarily releases this node's leader lease if currently held.
    pub fn release(&self) -> Result<(), LeaseError> {
        self.operation_generation.fetch_add(1, Ordering::AcqRel);
        let cfg = self.config()?;
        let cur = self
            .local_lease
            .write()
            .map_err(|_| LeaseError::Backend("local lease lock poisoned".to_string()))?
            .take();
        if let Some(cur) = cur {
            self.backend
                .release(&cfg.lease_key, &cfg.holder_id, cur.epoch)?;
        }
        Ok(())
    }

    /// Returns the locally cached lease snapshot (may be expired if not yet checked).
    pub fn local_lease(&self) -> Result<Option<LeaseState>, LeaseError> {
        self.local_lease
            .read()
            .map(|l| l.clone())
            .map_err(|_| LeaseError::Backend("local lease lock poisoned".to_string()))
    }

    /// Queries the backend for the currently active leader lease.
    pub fn current_leader(&self) -> Result<Option<LeaseState>, LeaseError> {
        let cfg = self.config()?;
        self.backend.current(&cfg.lease_key)
    }

    /// Returns `true` if this node currently holds an unexpired leader lease verified
    /// against the coordination backend.
    pub fn is_leader(&self) -> bool {
        let Ok(Some(local)) = self.local_lease() else {
            return false;
        };
        self.is_active_lease(&local, local.epoch)
    }

    /// Returns whether `expected_epoch` is the locally cached, backend-verified active lease.
    pub(crate) fn is_leader_at_epoch(&self, expected_epoch: u64) -> bool {
        let Ok(Some(local)) = self.local_lease() else {
            return false;
        };
        self.is_active_lease(&local, expected_epoch)
    }

    fn is_active_lease(&self, local: &LeaseState, expected_epoch: u64) -> bool {
        let Ok(cfg) = self.config() else {
            return false;
        };
        if local.epoch != expected_epoch || local.expires_at_ms <= self.backend.now_ms() {
            return false;
        }
        matches!(
            self.backend.current(&cfg.lease_key),
            Ok(Some(active)) if active.holder_id == cfg.holder_id && active.epoch == expected_epoch
        )
    }

    /// Verifies that this node is the active leader, returning the verified [`LeaseState`].
    ///
    /// If the local lease expired, clears it and attempts re-acquisition so a surviving
    /// node can cleanly reclaim leadership with a new fencing epoch (triggering
    /// reconciliation in [`crate::ScopedAdaptiveGuard`]).
    pub fn ensure_leader(&self) -> Result<LeaseState, LeaseError> {
        let cfg = self.config()?;
        let now = self.backend.now_ms();
        let local = self.local_lease()?;

        if let Some(cur) = local {
            if cur.expires_at_ms > now {
                if let Some(active) = self.backend.current(&cfg.lease_key)? {
                    if active.holder_id == cfg.holder_id && active.epoch == cur.epoch {
                        return Ok(active);
                    }
                }
            }
            // Local lease expired or superseded; clear cache before failing closed or re-acquiring.
            if let Ok(mut guard) = self.local_lease.write() {
                *guard = None;
            }
        }

        if let Some(acquired) = self.try_acquire()? {
            return Ok(acquired);
        }

        let current_holder = self.backend.current(&cfg.lease_key)?.map(|s| s.holder_id);
        Err(LeaseError::NotLeader { current_holder })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[cfg(feature = "ureq")]
    #[test]
    fn consul_epoch_is_read_from_kv_modify_index() {
        let payload = serde_json::json!([{
            "Session": "session-a",
            "Value": encode_base64(b"node-a"),
            "ModifyIndex": 42
        }]);
        let state = parse_consul_current_entry(&payload.to_string(), Duration::from_secs(9))
            .expect("valid Consul KV response")
            .expect("active Consul session");

        assert_eq!(state.holder_id, "node-a");
        assert_eq!(state.epoch, 42);
    }

    #[test]
    fn lease_manager_enforces_single_leader_and_epoch_monotonicity() {
        let now = Arc::new(AtomicU64::new(1_000));
        let clock_now = Arc::clone(&now);
        let backend: Arc<dyn LeaseBackend> =
            Arc::new(InMemoryLeaseBackend::with_clock(Arc::new(move || {
                clock_now.load(Ordering::SeqCst)
            })));

        let mgr_a = LeaseManager::new(
            Arc::clone(&backend),
            LeaseConfig::new("omega/leader", "node-a", Duration::from_secs(5)).expect("cfg a"),
        );
        let mgr_b = LeaseManager::new(
            Arc::clone(&backend),
            LeaseConfig::new("omega/leader", "node-b", Duration::from_secs(5)).expect("cfg b"),
        );

        let lease_a = mgr_a
            .try_acquire()
            .expect("acquire a")
            .expect("node-a becomes leader");
        assert_eq!(lease_a.epoch, 1);
        assert!(mgr_a.is_leader());
        assert!(mgr_a.is_leader_at_epoch(lease_a.epoch));
        assert!(!mgr_a.is_leader_at_epoch(lease_a.epoch + 1));

        assert!(mgr_b.try_acquire().expect("acquire b").is_none());
        assert!(!mgr_b.is_leader());
        assert!(matches!(
            mgr_b.ensure_leader(),
            Err(LeaseError::NotLeader {
                current_holder: Some(ref h)
            }) if h == "node-a"
        ));

        // Advance clock past TTL; node-b takes over with epoch 2.
        now.store(7_000, Ordering::SeqCst);
        assert!(!mgr_a.is_leader());
        let lease_b = mgr_b
            .ensure_leader()
            .expect("node-b acquires expired lease");
        assert_eq!(lease_b.epoch, 2);
        assert!(mgr_b.is_leader());
        assert!(mgr_b.is_leader_at_epoch(lease_b.epoch));
        assert!(!mgr_a.is_leader_at_epoch(lease_a.epoch));
        assert!(mgr_a.renew().is_err());
    }

    #[cfg(feature = "toml")]
    #[test]
    fn lease_manager_hot_reloads_ttl_from_toml() {
        let tmp = std::env::temp_dir().join(format!("omega-lease-ttl-{}", crate::new_uuid()));
        std::fs::create_dir_all(&tmp).expect("tmp dir");
        let path = tmp.join("lease.toml");
        std::fs::write(&path, "ttl_ms = 30000\nrenew_interval_ms = 5000\n").expect("write toml");

        let mgr = LeaseManager::in_memory("omega/leader", "node-a", Duration::from_secs(10))
            .expect("mgr");
        let updated = mgr.reload_ttl_from_toml(&path).expect("reload ttl");
        assert_eq!(updated.ttl, Duration::from_secs(30));
        assert_eq!(updated.renew_interval, Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
