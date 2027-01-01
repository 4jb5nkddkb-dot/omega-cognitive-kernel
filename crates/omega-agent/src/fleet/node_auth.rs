//! Mutual Node Authentication, mTLS Fingerprint Pinning & Replay-Protected Envelopes (`v10.0` Route C).
//!
//! Zero-dependency pure-Rust cryptographic protocol built on [`omega_core::safety::crypto`]
//! (`sha256`, `hmac_sha256`, `ct_eq`, `hex_encode`).
//!
//! Security invariants:
//! - Secret key material is NEVER serialized into registry files or envelopes.
//! - Every envelope commits to `protocol_version`, `cluster_id`, `sender_node_id`,
//!   `target_node_id`, `key_id`, `cert_fingerprint_sha256`, `timestamp_epoch_secs`,
//!   `nonce`, and `payload_sha256`.
//! - Constant-time verification (`ct_eq`) on HMAC signatures, payload hashes, and mTLS pins.
//! - Bounded [`NonceReplayWindow`] rejects replayed envelopes within the clock-skew window.

use omega_core::safety::crypto::{ct_eq, hex_encode, hmac_sha256, sha256};
use omega_core::{OmegaError, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

/// Canonical protocol version tag for `v10.0` distributed Fleet envelopes.
pub const FLEET_PROTOCOL_VERSION: &str = "omega-fleet-v10";
/// Default allowed clock skew between distributed Fleet nodes (`300 seconds`).
pub const MAX_NODE_CLOCK_SKEW_SECS: u64 = 300;
/// Maximum registered peer nodes in a single [`FleetNodeRegistry`].
pub const MAX_FLEET_NODES: usize = 128;
/// Maximum recent nonces cached in [`NonceReplayWindow`].
pub const MAX_REPLAY_NONCES: usize = 4_096;

/// Role held by a distributed Fleet node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetNodeRole {
    /// Control plane coordinator authorized to dispatch jobs and aggregate audits.
    ControlPlane,
    /// Remote execution worker authorized to accept signed jobs and emit audit bundles.
    Worker,
    /// Read-only auditor authorized to query and verify federated audit roots.
    Auditor,
}

/// Transport security posture enforced between Fleet nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetTransportSecurityMode {
    /// Mutual HMAC-SHA256 signed envelopes over trusted loopback/mesh network.
    MutualHmac,
    /// Mutual HMAC-SHA256 PLUS mandatory mTLS leaf certificate SHA-256 fingerprint pinning.
    MutualTlsAndHmac,
}

/// Public identity metadata for one registered distributed Fleet node (never holds raw secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetNodeIdentity {
    /// Stable node identifier (`[a-z0-9][a-z0-9._-]{0,63}`).
    pub node_id: String,
    /// Logical cluster identifier isolating staging/prod trust domains.
    pub cluster_id: String,
    /// Active signing key identifier (`key_id`) resolved from an external key ring/env/KMS.
    pub key_id: String,
    /// Optional 64-hex SHA-256 leaf certificate fingerprint for mTLS termination pinning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cert_fingerprint_sha256: Option<String>,
    /// Authorized roles for this node.
    pub roles: Vec<FleetNodeRole>,
    /// Optional base endpoint URL (e.g. `http://127.0.0.1:8788` or `https://worker-a.internal:8443`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// Whether this node has been revoked fail-closed.
    #[serde(default)]
    pub revoked: bool,
}

impl FleetNodeIdentity {
    /// Validates node identifier, cluster identifier, key identifier, and optional SHA-256 pin.
    pub fn validate(&self) -> Result<()> {
        validate_node_token("node_id", &self.node_id)?;
        validate_node_token("cluster_id", &self.cluster_id)?;
        validate_node_token("key_id", &self.key_id)?;
        if self.roles.is_empty() {
            return Err(OmegaError::Config(format!(
                "FleetNodeIdentity '{}' must hold at least one role",
                self.node_id
            )));
        }
        if let Some(pin) = &self.cert_fingerprint_sha256 {
            validate_sha256_hex("cert_fingerprint_sha256", pin)?;
        }
        Ok(())
    }

    /// Returns `true` if this node holds `role` and is not revoked.
    #[must_use]
    pub fn has_active_role(&self, role: FleetNodeRole) -> bool {
        !self.revoked && self.roles.contains(&role)
    }
}

/// Validates a node/cluster/key identifier token (`1..=64` lowercase ASCII alnum/`.`/`_`/`-`).
pub fn validate_node_token(field: &str, value: &str) -> Result<()> {
    if value.is_empty() || value.len() > 64 {
        return Err(OmegaError::Config(format!(
            "{field} must be 1..=64 characters"
        )));
    }
    let bytes = value.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() {
        return Err(OmegaError::Config(format!(
            "{field} '{value}' must start with an ASCII alphanumeric character"
        )));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(OmegaError::Config(format!(
            "{field} '{value}' contains invalid characters (allowed: a-z, 0-9, '.', '_', '-')"
        )));
    }
    Ok(())
}

/// Validates a 64-character lowercase hexadecimal SHA-256 digest string.
pub fn validate_sha256_hex(field: &str, value: &str) -> Result<()> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(OmegaError::ConstraintViolation(format!(
            "{field} must be a 64-character lowercase hex SHA-256 digest"
        )));
    }
    Ok(())
}

/// Trust policy enforced by a node when authenticating peer envelopes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetNodeTrustPolicy {
    /// Expected cluster ID for all inbound and outbound envelopes.
    pub cluster_id: String,
    /// Local node ID expected in `envelope.target_node_id`.
    pub local_node_id: String,
    /// Required transport security posture.
    pub transport_mode: FleetTransportSecurityMode,
    /// Maximum allowed absolute timestamp skew in seconds.
    pub max_clock_skew_secs: u64,
}

impl FleetNodeTrustPolicy {
    /// Builds a strict default policy for `(cluster_id, local_node_id)`.
    pub fn new(
        cluster_id: impl Into<String>,
        local_node_id: impl Into<String>,
        transport_mode: FleetTransportSecurityMode,
    ) -> Result<Self> {
        let cluster_id = cluster_id.into();
        let local_node_id = local_node_id.into();
        validate_node_token("cluster_id", &cluster_id)?;
        validate_node_token("local_node_id", &local_node_id)?;
        Ok(Self {
            cluster_id,
            local_node_id,
            transport_mode,
            max_clock_skew_secs: MAX_NODE_CLOCK_SKEW_SECS,
        })
    }
}

/// Registry of trusted peer nodes for a Fleet cluster (public metadata only; zero raw secrets).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FleetNodeRegistry {
    nodes: BTreeMap<String, FleetNodeIdentity>,
}

impl FleetNodeRegistry {
    /// Creates an empty node trust registry.
    #[must_use]
    pub fn new() -> Self {
        Self {
            nodes: BTreeMap::new(),
        }
    }

    /// Registers or updates a validated [`FleetNodeIdentity`].
    pub fn register(&mut self, identity: FleetNodeIdentity) -> Result<()> {
        identity.validate()?;
        if !self.nodes.contains_key(&identity.node_id) && self.nodes.len() >= MAX_FLEET_NODES {
            return Err(OmegaError::ConstraintViolation(format!(
                "FleetNodeRegistry exceeds MAX_FLEET_NODES ({MAX_FLEET_NODES})"
            )));
        }
        self.nodes.insert(identity.node_id.clone(), identity);
        Ok(())
    }

    /// Immediately revokes a node fail-closed so all subsequent envelopes are denied.
    pub fn revoke(&mut self, node_id: &str) -> Result<()> {
        let node = self
            .nodes
            .get_mut(node_id)
            .ok_or_else(|| OmegaError::Config(format!("unknown fleet node '{node_id}'")))?;
        node.revoked = true;
        Ok(())
    }

    /// Looks up a registered node by ID.
    #[must_use]
    pub fn get(&self, node_id: &str) -> Option<&FleetNodeIdentity> {
        self.nodes.get(node_id)
    }

    /// Lists all registered nodes in deterministic ID order.
    #[must_use]
    pub fn list(&self) -> Vec<&FleetNodeIdentity> {
        self.nodes.values().collect()
    }
}

/// Bounded in-memory replay protection window keyed by `(sender_node_id, nonce)`.
#[derive(Debug, Default)]
pub struct NonceReplayWindow {
    order: VecDeque<(String, u64)>,
    seen: BTreeMap<String, u64>,
}

impl NonceReplayWindow {
    /// Creates an empty replay protection window.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records `(sender_node_id, nonce)` and returns `Err` fail-closed if already seen.
    pub fn check_and_record(
        &mut self,
        sender_node_id: &str,
        nonce: &str,
        now_secs: u64,
        ttl_secs: u64,
    ) -> Result<()> {
        let cutoff = now_secs.saturating_sub(ttl_secs.saturating_mul(2).max(60));
        while let Some((_, ts)) = self.order.front() {
            if *ts < cutoff || self.order.len() >= MAX_REPLAY_NONCES {
                if let Some((old_key, old_ts)) = self.order.pop_front() {
                    if self.seen.get(&old_key).copied() == Some(old_ts) {
                        self.seen.remove(&old_key);
                    }
                }
            } else {
                break;
            }
        }
        let composite = format!("{sender_node_id}:{nonce}");
        if self.seen.contains_key(&composite) {
            return Err(OmegaError::SandboxRejection(format!(
                "replayed fleet envelope nonce detected from node '{sender_node_id}'"
            )));
        }
        self.seen.insert(composite.clone(), now_secs);
        self.order.push_back((composite, now_secs));
        Ok(())
    }
}

/// Cryptographically signed JSON envelope exchanged between distributed Fleet nodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedNodeEnvelope {
    /// Protocol identifier (must equal [`FLEET_PROTOCOL_VERSION`]).
    pub protocol_version: String,
    /// Cluster trust domain binding.
    pub cluster_id: String,
    /// Authenticated sender node ID.
    pub sender_node_id: String,
    /// Intended recipient node ID (prevents cross-node forwarding).
    pub target_node_id: String,
    /// Signing key identifier (supports seamless key rotation).
    pub key_id: String,
    /// Optional 64-hex SHA-256 leaf certificate fingerprint claimed by the sender.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cert_fingerprint_sha256: Option<String>,
    /// Unix epoch timestamp when signed.
    pub timestamp_epoch_secs: u64,
    /// Single-use cryptographic nonce (16..=64 ASCII hex/alnum characters).
    pub nonce: String,
    /// Lowercase hex SHA-256 digest of `payload_json`.
    pub payload_sha256: String,
    /// Serialized UTF-8 JSON payload.
    pub payload_json: String,
    /// Lowercase hex HMAC-SHA256 signature over the canonical envelope preimage.
    pub signature_hmac_sha256: String,
}

/// Receipt emitted after authenticating a [`SignedNodeEnvelope`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeAuthVerificationReceipt {
    /// Verified sender node ID.
    pub sender_node_id: String,
    /// Verified cluster ID.
    pub cluster_id: String,
    /// Verified signing key ID.
    pub key_id: String,
    /// Whether mTLS certificate fingerprint pinning was verified.
    pub mtls_pin_verified: bool,
    /// Verified payload SHA-256 digest.
    pub payload_sha256: String,
}

#[allow(clippy::too_many_arguments)]
fn envelope_preimage(
    protocol_version: &str,
    cluster_id: &str,
    sender_node_id: &str,
    target_node_id: &str,
    key_id: &str,
    cert_fp: &str,
    timestamp_epoch_secs: u64,
    nonce: &str,
    payload_sha256: &str,
) -> String {
    format!(
        "{protocol_version}|{}|{cluster_id}|{}|{sender_node_id}|{}|{target_node_id}|{}|{key_id}|{}|{cert_fp}|{timestamp_epoch_secs}|{}|{nonce}|{payload_sha256}",
        cluster_id.len(),
        sender_node_id.len(),
        target_node_id.len(),
        key_id.len(),
        cert_fp.len(),
        nonce.len()
    )
}

/// Returns current Unix epoch seconds.
#[must_use]
pub fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Signs a serialized JSON payload into a [`SignedNodeEnvelope`] using `shared_key` (never persisted).
#[allow(clippy::too_many_arguments)]
pub fn sign_node_envelope(
    sender: &FleetNodeIdentity,
    target_node_id: &str,
    nonce: &str,
    timestamp_epoch_secs: u64,
    payload_json: String,
    shared_key: &[u8],
) -> Result<SignedNodeEnvelope> {
    sender.validate()?;
    validate_node_token("target_node_id", target_node_id)?;
    if shared_key.len() < 16 {
        return Err(OmegaError::Config(
            "fleet node signing key must be at least 16 bytes".into(),
        ));
    }
    validate_nonce(nonce)?;
    let payload_sha256 = hex_encode(&sha256(payload_json.as_bytes()));
    let cert_fp = sender.cert_fingerprint_sha256.as_deref().unwrap_or("");
    let preimage = envelope_preimage(
        FLEET_PROTOCOL_VERSION,
        &sender.cluster_id,
        &sender.node_id,
        target_node_id,
        &sender.key_id,
        cert_fp,
        timestamp_epoch_secs,
        nonce,
        &payload_sha256,
    );
    let mac = hmac_sha256(shared_key, preimage.as_bytes());
    Ok(SignedNodeEnvelope {
        protocol_version: FLEET_PROTOCOL_VERSION.into(),
        cluster_id: sender.cluster_id.clone(),
        sender_node_id: sender.node_id.clone(),
        target_node_id: target_node_id.to_string(),
        key_id: sender.key_id.clone(),
        cert_fingerprint_sha256: sender.cert_fingerprint_sha256.clone(),
        timestamp_epoch_secs,
        nonce: nonce.to_string(),
        payload_sha256,
        payload_json,
        signature_hmac_sha256: hex_encode(&mac),
    })
}

fn validate_nonce(nonce: &str) -> Result<()> {
    if nonce.len() < 16 || nonce.len() > 64 {
        return Err(OmegaError::ConstraintViolation(
            "fleet envelope nonce must be 16..=64 ASCII characters".into(),
        ));
    }
    if !nonce
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(OmegaError::ConstraintViolation(
            "fleet envelope nonce contains invalid characters".into(),
        ));
    }
    Ok(())
}

/// Verifies a [`SignedNodeEnvelope`] fail-closed against `policy`, `registry`, `required_role`,
/// optional transport-layer mTLS peer certificate fingerprint, `replay_window`, and `key_lookup`.
#[allow(clippy::too_many_arguments)]
pub fn verify_signed_node_envelope<F>(
    envelope: &SignedNodeEnvelope,
    policy: &FleetNodeTrustPolicy,
    registry: &FleetNodeRegistry,
    required_role: FleetNodeRole,
    observed_transport_cert_fp: Option<&str>,
    now_epoch_secs: u64,
    replay_window: Option<&mut NonceReplayWindow>,
    key_lookup: F,
) -> Result<NodeAuthVerificationReceipt>
where
    F: Fn(&str, &str) -> Option<Vec<u8>>,
{
    if envelope.protocol_version != FLEET_PROTOCOL_VERSION {
        return Err(OmegaError::SandboxRejection(format!(
            "unsupported fleet protocol version '{}'",
            envelope.protocol_version
        )));
    }
    if envelope.cluster_id != policy.cluster_id {
        return Err(OmegaError::SandboxRejection(format!(
            "cluster_id mismatch: expected '{}', got '{}'",
            policy.cluster_id, envelope.cluster_id
        )));
    }
    if envelope.target_node_id != policy.local_node_id {
        return Err(OmegaError::SandboxRejection(format!(
            "target_node_id mismatch: expected '{}', got '{}'",
            policy.local_node_id, envelope.target_node_id
        )));
    }
    validate_nonce(&envelope.nonce)?;

    let skew = now_epoch_secs.abs_diff(envelope.timestamp_epoch_secs);
    if skew > policy.max_clock_skew_secs {
        return Err(OmegaError::SandboxRejection(format!(
            "fleet envelope timestamp skew {skew}s exceeds max {}s",
            policy.max_clock_skew_secs
        )));
    }

    let sender = registry.get(&envelope.sender_node_id).ok_or_else(|| {
        OmegaError::SandboxRejection(format!(
            "unregistered fleet node '{}'",
            envelope.sender_node_id
        ))
    })?;
    if sender.cluster_id != policy.cluster_id {
        return Err(OmegaError::SandboxRejection(format!(
            "registered node '{}' belongs to different cluster '{}'",
            sender.node_id, sender.cluster_id
        )));
    }
    if sender.revoked {
        return Err(OmegaError::SandboxRejection(format!(
            "fleet node '{}' is revoked",
            sender.node_id
        )));
    }
    if !sender.has_active_role(required_role) {
        return Err(OmegaError::SandboxRejection(format!(
            "fleet node '{}' lacks required role '{:?}'",
            sender.node_id, required_role
        )));
    }
    if sender.key_id != envelope.key_id {
        return Err(OmegaError::SandboxRejection(format!(
            "key_id mismatch for node '{}': expected '{}', got '{}'",
            sender.node_id, sender.key_id, envelope.key_id
        )));
    }

    let mut mtls_pin_verified = false;
    if policy.transport_mode == FleetTransportSecurityMode::MutualTlsAndHmac {
        let registered_pin = sender.cert_fingerprint_sha256.as_deref().ok_or_else(|| {
            OmegaError::SandboxRejection(format!(
                "mTLS policy requires registered cert_fingerprint_sha256 for node '{}'",
                sender.node_id
            ))
        })?;
        let env_pin = envelope.cert_fingerprint_sha256.as_deref().ok_or_else(|| {
            OmegaError::SandboxRejection(
                "mTLS policy requires cert_fingerprint_sha256 in signed envelope".into(),
            )
        })?;
        let transport_pin = observed_transport_cert_fp.ok_or_else(|| {
            OmegaError::SandboxRejection(
                "mTLS policy requires transport-verified peer certificate SHA-256 fingerprint"
                    .into(),
            )
        })?;
        if !ct_eq(registered_pin.as_bytes(), env_pin.as_bytes())
            || !ct_eq(registered_pin.as_bytes(), transport_pin.as_bytes())
        {
            return Err(OmegaError::SandboxRejection(format!(
                "mTLS certificate fingerprint pin mismatch for node '{}'",
                sender.node_id
            )));
        }
        mtls_pin_verified = true;
    }

    // Verify payload SHA-256 in constant time.
    let computed_payload_hash = hex_encode(&sha256(envelope.payload_json.as_bytes()));
    if !ct_eq(
        computed_payload_hash.as_bytes(),
        envelope.payload_sha256.as_bytes(),
    ) {
        return Err(OmegaError::SandboxRejection(
            "fleet envelope payload_sha256 tamper detected".into(),
        ));
    }

    // Verify HMAC-SHA256 in constant time BEFORE recording nonce so forged frames cannot pollute cache.
    let key = key_lookup(&sender.node_id, &sender.key_id).ok_or_else(|| {
        OmegaError::SandboxRejection(format!(
            "signing key missing for node '{}' (key_id='{}')",
            sender.node_id, sender.key_id
        ))
    })?;
    let cert_fp = envelope.cert_fingerprint_sha256.as_deref().unwrap_or("");
    let preimage = envelope_preimage(
        &envelope.protocol_version,
        &envelope.cluster_id,
        &envelope.sender_node_id,
        &envelope.target_node_id,
        &envelope.key_id,
        cert_fp,
        envelope.timestamp_epoch_secs,
        &envelope.nonce,
        &envelope.payload_sha256,
    );
    let expected_mac = hex_encode(&hmac_sha256(&key, preimage.as_bytes()));
    if !ct_eq(
        expected_mac.as_bytes(),
        envelope.signature_hmac_sha256.as_bytes(),
    ) {
        return Err(OmegaError::SandboxRejection(format!(
            "invalid HMAC-SHA256 signature from fleet node '{}'",
            sender.node_id
        )));
    }

    if let Some(window) = replay_window {
        window.check_and_record(
            &sender.node_id,
            &envelope.nonce,
            now_epoch_secs,
            policy.max_clock_skew_secs,
        )?;
    }

    Ok(NodeAuthVerificationReceipt {
        sender_node_id: sender.node_id.clone(),
        cluster_id: sender.cluster_id.clone(),
        key_id: sender.key_id.clone(),
        mtls_pin_verified,
        payload_sha256: computed_payload_hash,
    })
}
