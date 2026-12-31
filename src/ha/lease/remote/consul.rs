//! Minimal Consul HTTP Session/KV [`LeaseBackend`] implementation.

use super::*;
use crate::ha::lease::{duration_to_ms, system_now_ms, LeaseBackend, LeaseError};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Minimal Consul HTTP Session/KV [`LeaseBackend`] (`/v1/session/*` & `/v1/kv/*`).
#[cfg(feature = "ureq")]
#[cfg_attr(docsrs, doc(cfg(feature = "ureq")))]
#[derive(Debug, Clone)]
pub struct ConsulLeaseBackend {
    pub(in crate::ha::lease) transport: LeaseTransport,
    ttl_ms: Arc<AtomicU64>,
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
        Self::new_with_transport(endpoint, ttl, LeaseTransportConfig::default())
    }

    /// Creates a Consul backend with an explicit timeout, TLS, auth, and retry policy.
    pub fn new_with_transport(
        endpoint: impl Into<String>,
        ttl: Duration,
        transport_config: LeaseTransportConfig,
    ) -> Result<Self, LeaseError> {
        if ttl.is_zero() {
            return Err(LeaseError::InvalidConfig(
                "Consul lease TTL must be greater than zero".to_string(),
            ));
        }
        Ok(Self {
            transport: LeaseTransport::new(endpoint, transport_config, LeaseBackendKind::Consul)?,
            ttl_ms: Arc::new(AtomicU64::new(duration_to_ms(ttl))),
            sessions: Arc::new(Mutex::new(BTreeMap::new())),
        })
    }

    /// Returns the backend's current effective TTL.
    pub fn effective_ttl(&self) -> Duration {
        Duration::from_millis(self.ttl_ms.load(Ordering::Acquire))
    }

    fn destroy_session(&self, session_id: &str) -> Result<(), LeaseError> {
        let destroy_path = format!("/v1/session/destroy/{session_id}");
        let resp = self
            .transport
            .request("PUT", &destroy_path, None, None, true)
            .map_err(|err| LeaseError::CleanupFailed {
                resource: "consul session destroy".to_string(),
                detail: err.to_string(),
            })?;
        if resp.status == 404 {
            return Ok(());
        }
        resp.require_success("Consul")
            .map(|_| ())
            .map_err(|err| LeaseError::CleanupFailed {
                resource: "consul session destroy".to_string(),
                detail: err.to_string(),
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
        let create_payload = serde_json::to_string(&serde_json::json!({
            "Name": format!("omega-lease-{holder_id}"),
            "TTL": ttl_str,
            "Behavior": "delete",
            "LockDelay": "0s"
        }))
        .map_err(|e| LeaseError::Backend(format!("Consul session JSON encode failed: {e}")))?;
        let create_text = self
            .transport
            .request(
                "PUT",
                "/v1/session/create",
                Some(&create_payload),
                Some("application/json"),
                false,
            )?
            .require_success("Consul")?;
        let create_json: serde_json::Value = serde_json::from_str(&create_text)
            .map_err(|e| LeaseError::Backend(format!("Consul session JSON decode failed: {e}")))?;
        let session_id = create_json
            .get("ID")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| LeaseError::Backend("Consul session response missing ID".to_string()))?
            .to_string();

        let encoded_key = encode_consul_path(key);
        let acq_path = format!("/v1/kv/{encoded_key}?acquire={session_id}");
        let acq_text = self
            .transport
            .request("PUT", &acq_path, Some(holder_id), None, true)?
            .require_success("Consul")?;
        let acquired: bool = serde_json::from_str(acq_text.trim())
            .map_err(|e| LeaseError::Backend(format!("Consul KV acquire decode failed: {e}")))?;

        if !acquired {
            if let Err(err) = self.destroy_session(&session_id) {
                tracing::warn!(error = %err, "Consul session destroy failed after lost contention");
                return Err(err);
            }
            return Ok(None);
        }

        // Consul's ModifyIndex is the fencing sequence for the KV key.  Do not
        // use a process-local counter here: `current()` also obtains the
        // epoch from ModifyIndex, and a local counter would diverge after
        // restart or whenever another Consul KV write advances the index.
        let current = self.current(key)?;
        let Some(current) = current else {
            let destroy_path = format!("/v1/session/destroy/{session_id}");
            let _ = self
                .transport
                .request("PUT", &destroy_path, None, None, true);
            return Err(LeaseError::Backend(
                "Consul acquired a lease but the KV fencing index could not be read".to_string(),
            ));
        };
        if current.holder_id != holder_id {
            let destroy_path = format!("/v1/session/destroy/{session_id}");
            let _ = self
                .transport
                .request("PUT", &destroy_path, None, None, true);
            return Err(LeaseError::Backend(
                "Consul KV lease holder changed during acquisition".to_string(),
            ));
        }
        let epoch = current.epoch;
        if epoch == 0 {
            let destroy_path = format!("/v1/session/destroy/{session_id}");
            let _ = self
                .transport
                .request("PUT", &destroy_path, None, None, true);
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
        let renew_path = format!("/v1/session/renew/{session_id}");
        let response = self
            .transport
            .request("PUT", &renew_path, None, None, true)?;
        if response.status == 404 {
            return Ok(None);
        }
        response.require_success("Consul")?;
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
        let session_id = self
            .sessions
            .lock()
            .map_err(|_| LeaseError::Backend("Consul session map poisoned".to_string()))?
            .get(&map_key)
            .cloned();
        let Some(session_id) = session_id else {
            return Ok(());
        };
        let encoded_key = encode_consul_path(key);
        let release_path = format!("/v1/kv/{encoded_key}?release={session_id}");
        let rel_res = self
            .transport
            .request("PUT", &release_path, None, None, true)
            .and_then(|resp| {
                if resp.status == 404 {
                    Ok(())
                } else {
                    resp.require_success("Consul").map(|_| ())
                }
            })
            .map_err(|err| LeaseError::CleanupFailed {
                resource: "consul kv release".to_string(),
                detail: err.to_string(),
            });
        let destroy_res = self.destroy_session(&session_id);
        match (rel_res, destroy_res) {
            (Ok(()), Ok(())) => {
                if let Ok(mut map) = self.sessions.lock() {
                    map.remove(&map_key);
                }
                Ok(())
            }
            (Err(rel_err), Ok(())) => {
                // Session destroyed cleanly, so the lock is released; remove handle and surface release error.
                if let Ok(mut map) = self.sessions.lock() {
                    map.remove(&map_key);
                }
                Err(rel_err)
            }
            (_, Err(destroy_err)) => {
                // Keep session handle so idempotent cleanup retries can destroy it later.
                Err(destroy_err)
            }
        }
    }

    fn current(&self, key: &str) -> Result<Option<LeaseState>, LeaseError> {
        let encoded_key = encode_consul_path(key);
        let path = format!("/v1/kv/{encoded_key}");
        let response = self.transport.request("GET", &path, None, None, true)?;
        if response.status == 404 {
            return Ok(None);
        }
        let arr_text = response.require_success("Consul")?;
        parse_consul_current_entry(&arr_text, self.effective_ttl())
    }

    fn set_ttl(&self, ttl: Duration) {
        if !ttl.is_zero() {
            self.ttl_ms.store(duration_to_ms(ttl), Ordering::Release);
        }
    }

    fn backend_kind(&self) -> &'static str {
        "consul"
    }
}

#[cfg(feature = "ureq")]
pub(in crate::ha::lease) fn parse_consul_current_entry(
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
pub(in crate::ha::lease) fn encode_base64(input: &[u8]) -> String {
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
pub(in crate::ha::lease) fn decode_base64(input: &str) -> Option<Vec<u8>> {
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
pub(super) fn encode_consul_path(input: &str) -> String {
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
