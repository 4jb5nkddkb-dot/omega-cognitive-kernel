//! Minimal etcd v3 HTTP JSON gateway [`LeaseBackend`] implementation.

use super::*;
use crate::ha::lease::{duration_to_ms, system_now_ms, LeaseBackend, LeaseError};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Minimal etcd v3 HTTP JSON gateway [`LeaseBackend`] (`/v3/lease/*` & `/v3/kv/*`).
#[cfg(feature = "ureq")]
#[cfg_attr(docsrs, doc(cfg(feature = "ureq")))]
#[derive(Debug, Clone)]
pub struct EtcdLeaseBackend {
    pub(in crate::ha::lease) transport: LeaseTransport,
    ttl_ms: Arc<AtomicU64>,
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
        Self::new_with_transport(endpoint, ttl, LeaseTransportConfig::default())
    }

    /// Creates an etcd backend with an explicit timeout, TLS, auth, and retry policy.
    pub fn new_with_transport(
        endpoint: impl Into<String>,
        ttl: Duration,
        transport_config: LeaseTransportConfig,
    ) -> Result<Self, LeaseError> {
        if ttl.is_zero() {
            return Err(LeaseError::InvalidConfig(
                "etcd lease TTL must be greater than zero".to_string(),
            ));
        }
        Ok(Self {
            transport: LeaseTransport::new(endpoint, transport_config, LeaseBackendKind::Etcd)?,
            ttl_ms: Arc::new(AtomicU64::new(duration_to_ms(ttl))),
            lease_ids: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    /// Returns the backend's current effective TTL.
    pub fn effective_ttl(&self) -> Duration {
        Duration::from_millis(self.ttl_ms.load(Ordering::Acquire))
    }

    fn revoke_lease_id(&self, lease_id: i64) -> Result<(), LeaseError> {
        match self.post_json(
            "/v3/lease/revoke",
            &serde_json::json!({ "ID": lease_id.to_string() }),
            true,
        ) {
            Ok(_) => Ok(()),
            Err(LeaseError::Backend(msg))
                if msg.contains("lease not found") || msg.contains("HTTP 404") =>
            {
                Ok(())
            }
            Err(err) => Err(LeaseError::CleanupFailed {
                resource: format!("etcd lease {lease_id}"),
                detail: err.to_string(),
            }),
        }
    }

    fn post_json(
        &self,
        path: &str,
        body: &serde_json::Value,
        retry_safe: bool,
    ) -> Result<serde_json::Value, LeaseError> {
        let payload = serde_json::to_string(body)
            .map_err(|e| LeaseError::Backend(format!("etcd JSON encode {path} failed: {e}")))?;
        let response = self.transport.request(
            "POST",
            path,
            Some(&payload),
            Some("application/json"),
            retry_safe,
        )?;
        let text = response.require_success("etcd")?;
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
        let grant = self.post_json(
            "/v3/lease/grant",
            &serde_json::json!({ "TTL": ttl_secs }),
            false,
        )?;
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
            false,
        )?;

        if !txn
            .get("succeeded")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            if let Err(err) = self.revoke_lease_id(lease_id) {
                tracing::warn!(lease_id, error = %err, "etcd lease revoke failed after lost contention");
                return Err(err);
            }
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
            if let Err(err) = self.revoke_lease_id(lease_id) {
                tracing::warn!(lease_id, error = %err, "etcd lease revoke failed after invalid zero revision");
                return Err(err);
            }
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
            true,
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
        let map_key = (key.to_string(), holder_id.to_string(), epoch);
        let lease_id = self
            .lease_ids
            .lock()
            .map_err(|_| LeaseError::Backend("etcd lease handle map poisoned".to_string()))?
            .get(&map_key)
            .copied();
        let Some(lease_id) = lease_id else {
            return Ok(());
        };
        self.revoke_lease_id(lease_id)?;
        if let Ok(mut map) = self.lease_ids.lock() {
            map.remove(&map_key);
        }
        Ok(())
    }

    fn current(&self, key: &str) -> Result<Option<LeaseState>, LeaseError> {
        let resp = self.post_json(
            "/v3/kv/range",
            &serde_json::json!({ "key": encode_base64(key.as_bytes()) }),
            true,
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
            expires_at_ms: system_now_ms().saturating_add(self.ttl_ms.load(Ordering::Acquire)),
        }))
    }

    fn set_ttl(&self, ttl: Duration) {
        if !ttl.is_zero() {
            self.ttl_ms.store(duration_to_ms(ttl), Ordering::Release);
        }
    }

    fn backend_kind(&self) -> &'static str {
        "etcd"
    }
}
