//! Federated Multi-Node SHA-256 Audit Ledger Aggregator (`v10.0` Route C).
//!
//! Aggregates hash-chained [`FleetAuditEntry`] logs from multiple distributed Fleet nodes,
//! verifies every node's cryptographic chain from genesis, detects split-brain equivocation
//! (conflicting `entry_hash` for an already-committed `(node_id, seq)`), and computes a
//! deterministic cluster-wide SHA-256 federated root digest.

use super::audit::{verify_fleet_audit_chain, FleetAuditEntry, FLEET_AUDIT_GENESIS_HASH};
use super::node_auth::{
    validate_node_token, verify_signed_node_envelope, FleetNodeRegistry, FleetNodeRole,
    FleetNodeTrustPolicy, NonceReplayWindow, SignedNodeEnvelope,
};
use omega_core::safety::crypto::{hex_encode, sha256};
use omega_core::{OmegaError, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static FED_AUDIT_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Maximum serialized federated audit aggregator file size (`8 MiB`).
pub const MAX_FEDERATED_AUDIT_BYTES: u64 = 8 * 1024 * 1024;
/// Maximum distinct nodes retained in one [`FederatedAuditAggregator`].
pub const MAX_FEDERATED_AUDIT_NODES: usize = 128;

/// Bundle of SHA-256 hash-chained audit entries exported by one distributed Fleet node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeAuditBundle {
    /// Exporting node ID.
    pub node_id: String,
    /// Cluster identifier.
    pub cluster_id: String,
    /// Contiguous audit entries starting at genesis (`seq == 1`).
    pub entries: Vec<FleetAuditEntry>,
}

/// Verified status snapshot for a single node inside a [`FederatedAuditAggregator`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederatedNodeStatus {
    /// Node identifier.
    pub node_id: String,
    /// Total verified audit entries ingested from this node.
    pub entry_count: usize,
    /// Highest verified sequence number (`0` when empty).
    pub tip_seq: u64,
    /// SHA-256 `entry_hash` at `tip_seq` (or [`FLEET_AUDIT_GENESIS_HASH`] when empty).
    pub tip_hash: String,
}

/// Cluster-wide summary and cryptographic root over all verified federated node ledgers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederatedAuditSummary {
    /// Total distinct verified nodes.
    pub node_count: usize,
    /// Total verified audit entries across all nodes.
    pub total_entries: usize,
    /// Deterministic SHA-256 root committing to every node's `(node_id, tip_seq, tip_hash)`.
    pub federated_root_sha256: String,
    /// Per-node verified status in deterministic `node_id` order.
    pub nodes: Vec<FederatedNodeStatus>,
}

/// Computes the deterministic federated SHA-256 root digest over sorted [`FederatedNodeStatus`] entries.
#[must_use]
pub fn compute_federated_audit_root(nodes: &[FederatedNodeStatus]) -> String {
    let mut sorted: Vec<&FederatedNodeStatus> = nodes.iter().collect();
    sorted.sort_by(|a, b| a.node_id.cmp(&b.node_id));
    let mut preimage = String::from("omega-federated-audit-root-v10|");
    for n in sorted {
        preimage.push_str(&format!("{}:{}={}|", n.node_id, n.tip_seq, n.tip_hash));
    }
    hex_encode(&sha256(preimage.as_bytes()))
}

/// Fail-closed multi-node SHA-256 audit ledger aggregator with atomic `0o600` persistence.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FederatedAuditAggregator {
    schema_version: u32,
    node_entries: BTreeMap<String, Vec<FleetAuditEntry>>,
}

impl FederatedAuditAggregator {
    /// Creates an empty [`FederatedAuditAggregator`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            schema_version: 1,
            node_entries: BTreeMap::new(),
        }
    }

    /// Verifies and ingests a [`NodeAuditBundle`] directly (checks full genesis SHA-256 chain
    /// and rejects split-brain equivocation against previously committed prefixes fail-closed).
    pub fn ingest_bundle(&mut self, bundle: NodeAuditBundle) -> Result<FederatedNodeStatus> {
        validate_node_token("node_id", &bundle.node_id)?;
        if !self.node_entries.contains_key(&bundle.node_id)
            && self.node_entries.len() >= MAX_FEDERATED_AUDIT_NODES
        {
            return Err(OmegaError::ConstraintViolation(format!(
                "FederatedAuditAggregator exceeds MAX_FEDERATED_AUDIT_NODES ({MAX_FEDERATED_AUDIT_NODES})"
            )));
        }
        verify_fleet_audit_chain(&bundle.entries)?;

        if let Some(existing) = self.node_entries.get(&bundle.node_id) {
            if bundle.entries.len() < existing.len() {
                return Err(OmegaError::ConstraintViolation(format!(
                    "audit rollback/truncation detected for node '{}': committed {} entries, received {}",
                    bundle.node_id,
                    existing.len(),
                    bundle.entries.len()
                )));
            }
            for (prev, incoming) in existing.iter().zip(bundle.entries.iter()) {
                if prev.entry_hash != incoming.entry_hash {
                    return Err(OmegaError::ConstraintViolation(format!(
                        "federated audit equivocation detected on node '{}' at seq {}: existing hash {} != incoming {}",
                        bundle.node_id, prev.seq, prev.entry_hash, incoming.entry_hash
                    )));
                }
            }
        }

        let status = build_node_status(&bundle.node_id, &bundle.entries);
        self.node_entries.insert(bundle.node_id, bundle.entries);
        Ok(status)
    }

    /// Authenticates a [`SignedNodeEnvelope`] carrying a [`NodeAuditBundle`] and ingests it fail-closed.
    #[allow(clippy::too_many_arguments)]
    pub fn ingest_signed_bundle<F>(
        &mut self,
        envelope: &SignedNodeEnvelope,
        policy: &FleetNodeTrustPolicy,
        registry: &FleetNodeRegistry,
        observed_transport_cert_fp: Option<&str>,
        now_epoch_secs: u64,
        replay_window: Option<&mut NonceReplayWindow>,
        key_lookup: F,
    ) -> Result<FederatedNodeStatus>
    where
        F: Fn(&str, &str) -> Option<Vec<u8>>,
    {
        let receipt = verify_signed_node_envelope(
            envelope,
            policy,
            registry,
            FleetNodeRole::Worker,
            observed_transport_cert_fp,
            now_epoch_secs,
            replay_window,
            key_lookup,
        )?;
        let bundle: NodeAuditBundle =
            serde_json::from_str(&envelope.payload_json).map_err(|e| {
                OmegaError::ConstraintViolation(format!("invalid NodeAuditBundle JSON: {e}"))
            })?;
        if bundle.node_id != receipt.sender_node_id {
            return Err(OmegaError::SandboxRejection(format!(
                "NodeAuditBundle node_id '{}' does not match authenticated sender '{}'",
                bundle.node_id, receipt.sender_node_id
            )));
        }
        if bundle.cluster_id != receipt.cluster_id {
            return Err(OmegaError::SandboxRejection(format!(
                "NodeAuditBundle cluster_id '{}' does not match authenticated cluster '{}'",
                bundle.cluster_id, receipt.cluster_id
            )));
        }
        self.ingest_bundle(bundle)
    }

    /// Re-verifies every node's SHA-256 chain from genesis and returns [`FederatedAuditSummary`].
    pub fn verify_all(&self) -> Result<FederatedAuditSummary> {
        let mut nodes = Vec::with_capacity(self.node_entries.len());
        let mut total_entries = 0usize;
        for (node_id, entries) in &self.node_entries {
            verify_fleet_audit_chain(entries)?;
            total_entries += entries.len();
            nodes.push(build_node_status(node_id, entries));
        }
        let federated_root_sha256 = compute_federated_audit_root(&nodes);
        Ok(FederatedAuditSummary {
            node_count: nodes.len(),
            total_entries,
            federated_root_sha256,
            nodes,
        })
    }

    /// Returns verified entries for a specific node ID.
    #[must_use]
    pub fn entries_for_node(&self, node_id: &str) -> Option<&[FleetAuditEntry]> {
        self.node_entries.get(node_id).map(Vec::as_slice)
    }

    /// Loads and cryptographically verifies an existing aggregator JSON file, or returns an empty one.
    pub fn load_or_default(path: &Path) -> Result<Self> {
        let file = match File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::new()),
            Err(e) => {
                return Err(OmegaError::Persist(format!(
                    "failed opening federated audit store '{}': {e}",
                    path.display()
                )));
            }
        };
        let mut raw = Vec::new();
        file.take(MAX_FEDERATED_AUDIT_BYTES + 1)
            .read_to_end(&mut raw)
            .map_err(|e| {
                OmegaError::Persist(format!("failed reading federated audit store: {e}"))
            })?;
        if raw.len() as u64 > MAX_FEDERATED_AUDIT_BYTES {
            return Err(OmegaError::ConstraintViolation(format!(
                "federated audit store exceeds MAX_FEDERATED_AUDIT_BYTES ({MAX_FEDERATED_AUDIT_BYTES})"
            )));
        }
        let agg: Self = serde_json::from_slice(&raw).map_err(|e| {
            OmegaError::Persist(format!("failed parsing federated audit store JSON: {e}"))
        })?;
        agg.verify_all()?;
        Ok(agg)
    }

    /// Persists the verified aggregator atomically with `0o600` Unix permissions.
    pub fn save_to(&self, path: &Path) -> Result<()> {
        self.verify_all()?;
        let encoded = serde_json::to_vec_pretty(self).map_err(|e| {
            OmegaError::Persist(format!("failed serializing federated audit store: {e}"))
        })?;
        if encoded.len() as u64 > MAX_FEDERATED_AUDIT_BYTES {
            return Err(OmegaError::ConstraintViolation(format!(
                "serialized federated audit store exceeds MAX_FEDERATED_AUDIT_BYTES ({MAX_FEDERATED_AUDIT_BYTES})"
            )));
        }
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|e| {
                OmegaError::Persist(format!("failed creating federated audit dir: {e}"))
            })?;
        }
        let seq = FED_AUDIT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(
            ".{}.tmp.{}.{}",
            path.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("federated_audit"),
            std::process::id(),
            seq
        );
        let tmp_path = path.with_file_name(tmp_name);
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp_path).map_err(|e| {
            OmegaError::Persist(format!("failed creating federated audit temp file: {e}"))
        })?;
        if let Err(e) = f.write_all(&encoded).and_then(|()| f.sync_all()) {
            let _ = fs::remove_file(&tmp_path);
            return Err(OmegaError::Persist(format!(
                "failed writing federated audit temp file: {e}"
            )));
        }
        drop(f);
        if let Err(e) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(OmegaError::Persist(format!(
                "failed renaming federated audit temp file: {e}"
            )));
        }
        Ok(())
    }
}

fn build_node_status(node_id: &str, entries: &[FleetAuditEntry]) -> FederatedNodeStatus {
    match entries.last() {
        Some(tip) => FederatedNodeStatus {
            node_id: node_id.to_string(),
            entry_count: entries.len(),
            tip_seq: tip.seq,
            tip_hash: tip.entry_hash.clone(),
        },
        None => FederatedNodeStatus {
            node_id: node_id.to_string(),
            entry_count: 0,
            tip_seq: 0,
            tip_hash: FLEET_AUDIT_GENESIS_HASH.to_string(),
        },
    }
}
