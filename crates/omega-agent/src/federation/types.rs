//! Federated A2A `v0.2.5` policy, peer specification, and dispatch data types (`v8.0` Phase 2).

use crate::a2a::{validate_agent_card, A2aAgentCard, A2A_PROTOCOL_VERSION};
use crate::a2a_server::A2aTask;
use omega_core::{AutonomyLevel, OmegaError, Result};
use serde::{Deserialize, Serialize};

/// Hard DoS bound on peers tracked inside a single [`super::FederatedAgentRegistry`].
pub const MAX_FEDERATED_PEERS: usize = 64;
/// Hard DoS bound on HTTP response payloads read from remote A2A peers (`256 KiB`).
pub const MAX_FEDERATION_RESPONSE_BYTES: usize = 256 * 1024;
/// Hard DoS bound on persisted federation peer registry file size (`1 MiB`).
pub const MAX_FEDERATION_STORE_BYTES: u64 = 1024 * 1024;

/// Minimum governance guarantees required before admitting a remote A2A peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederatedGovernancePolicy {
    /// Require remote peer to advertise `governance.forbidUnsafeCode == true`.
    #[serde(default = "default_true")]
    pub require_forbid_unsafe_code: bool,
    /// Require remote peer to advertise `governance.lifoRollback == true`.
    #[serde(default = "default_true")]
    pub require_lifo_rollback: bool,
    /// Require remote peer to advertise `governance.multiRoleAudit == true`.
    #[serde(default)]
    pub require_multi_role_audit: bool,
    /// Require remote peer to advertise `governance.hardSandboxAvailable == true`.
    #[serde(default)]
    pub require_hard_sandbox: bool,
    /// Required A2A protocol version string (defaults to `"0.2.5"`).
    #[serde(default = "default_protocol_version")]
    pub required_protocol_version: String,
    /// Optional maximum autonomy rank permitted on remote peers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_autonomy_level: Option<AutonomyLevel>,
    /// Allow plaintext `http://` for non-loopback peer URLs (default `false`, fail-closed).
    #[serde(default)]
    pub allow_insecure_http: bool,
}

fn default_true() -> bool {
    true
}

fn default_protocol_version() -> String {
    A2A_PROTOCOL_VERSION.to_string()
}

impl Default for FederatedGovernancePolicy {
    fn default() -> Self {
        Self {
            require_forbid_unsafe_code: true,
            require_lifo_rollback: true,
            require_multi_role_audit: false,
            require_hard_sandbox: false,
            required_protocol_version: A2A_PROTOCOL_VERSION.to_string(),
            max_autonomy_level: None,
            allow_insecure_http: false,
        }
    }
}

impl FederatedGovernancePolicy {
    /// Validates a discovered remote [`A2aAgentCard`] against this governance policy fail-closed.
    pub fn evaluate_card(&self, card: &A2aAgentCard) -> Result<()> {
        validate_agent_card(card, self.allow_insecure_http)?;
        if !self.required_protocol_version.is_empty()
            && card.protocol_version != self.required_protocol_version
        {
            return Err(OmegaError::SandboxRejection(format!(
                "remote A2A protocol version '{}' does not match required '{}'",
                card.protocol_version, self.required_protocol_version
            )));
        }
        if self.require_forbid_unsafe_code && !card.governance.forbid_unsafe_code {
            return Err(OmegaError::SandboxRejection(
                "remote peer rejected fail-closed: governance.forbidUnsafeCode is false".into(),
            ));
        }
        if self.require_lifo_rollback && !card.governance.lifo_rollback {
            return Err(OmegaError::SandboxRejection(
                "remote peer rejected fail-closed: governance.lifoRollback is false".into(),
            ));
        }
        if self.require_multi_role_audit && !card.governance.multi_role_audit {
            return Err(OmegaError::SandboxRejection(
                "remote peer rejected fail-closed: governance.multiRoleAudit is false".into(),
            ));
        }
        if self.require_hard_sandbox && !card.governance.hard_sandbox_available {
            return Err(OmegaError::SandboxRejection(
                "remote peer rejected fail-closed: governance.hardSandboxAvailable is false".into(),
            ));
        }
        if let Some(max_level) = self.max_autonomy_level {
            let peer_level = parse_autonomy_level_strict(&card.governance.autonomy_level)?;
            if autonomy_rank(peer_level) > autonomy_rank(max_level) {
                return Err(OmegaError::SandboxRejection(format!(
                    "remote peer autonomy '{}' exceeds federated ceiling '{}'",
                    peer_level.as_str(),
                    max_level.as_str()
                )));
            }
        }
        Ok(())
    }
}

fn parse_autonomy_level_strict(raw: &str) -> Result<AutonomyLevel> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "l0_observe" => Ok(AutonomyLevel::L0Observe),
        "l1_suggest" => Ok(AutonomyLevel::L1Suggest),
        "l2_bounded_reversible" => Ok(AutonomyLevel::L2BoundedReversible),
        "l3_scoped_autonomous" => Ok(AutonomyLevel::L3ScopedAutonomous),
        "l4_sandbox_unattended" => Ok(AutonomyLevel::L4SandboxUnattended),
        other => Err(OmegaError::SandboxRejection(format!(
            "remote peer advertised unrecognized autonomy level '{other}'"
        ))),
    }
}

const fn autonomy_rank(level: AutonomyLevel) -> u8 {
    match level {
        AutonomyLevel::L0Observe => 0,
        AutonomyLevel::L1Suggest => 1,
        AutonomyLevel::L2BoundedReversible => 2,
        AutonomyLevel::L3ScopedAutonomous => 3,
        AutonomyLevel::L4SandboxUnattended => 4,
        _ => u8::MAX,
    }
}

/// Static configuration for one federated A2A peer (never stores raw Bearer tokens).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederatedPeerSpec {
    /// Unique ASCII peer identifier (`1..=64` `[A-Za-z0-9._-]`).
    pub peer_id: String,
    /// Peer base URL (`https://...` or loopback `http://127.0.0.1:<port>`).
    pub base_url: String,
    /// Optional environment variable name supplying the Bearer token (never a raw token).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_token_env: Option<String>,
    /// Per-request HTTP timeout in seconds (`2..=60`, default `15`).
    #[serde(default = "default_peer_timeout")]
    pub timeout_secs: u64,
    /// Allow plaintext `http://` on non-loopback hosts (default `false`).
    #[serde(default)]
    pub allow_insecure_http: bool,
    /// Routing preference priority (higher wins, default `100`).
    #[serde(default = "default_peer_priority")]
    pub priority: u32,
}

fn default_peer_timeout() -> u64 {
    15
}

fn default_peer_priority() -> u32 {
    100
}

impl FederatedPeerSpec {
    /// Validates peer ID, URL scheme/safety, and env-var-only token hygiene fail-closed.
    pub fn validate(&self) -> Result<()> {
        validate_ascii_id(&self.peer_id, "peer_id")?;
        validate_peer_base_url(&self.base_url, self.allow_insecure_http)?;
        if let Some(ref env_name) = self.bearer_token_env {
            validate_env_var_name(env_name)?;
        }
        Ok(())
    }

    /// Returns `base_url` with any trailing slash removed.
    pub fn normalized_base_url(&self) -> String {
        self.base_url.trim().trim_end_matches('/').to_string()
    }

    /// Reads the Bearer token from the configured environment variable at runtime.
    pub fn resolve_bearer_token(&self) -> Result<Option<String>> {
        let Some(ref env_name) = self.bearer_token_env else {
            return Ok(None);
        };
        validate_env_var_name(env_name)?;
        let val = std::env::var(env_name).map_err(|_| {
            OmegaError::Config(format!(
                "federated peer '{}' requires env var '{env_name}' to be set",
                self.peer_id
            ))
        })?;
        let trimmed = val.trim();
        if trimmed.is_empty() {
            return Err(OmegaError::Config(format!(
                "federated peer '{}' env var '{env_name}' is empty",
                self.peer_id
            )));
        }
        Ok(Some(trimmed.to_string()))
    }
}

/// Health and governance admission status for a registered federated peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FederatedPeerHealth {
    /// Registered, not yet discovered via `/.well-known/agent.json`.
    Unknown,
    /// Discovered and verified compliant with [`FederatedGovernancePolicy`].
    Healthy,
    /// Rejected fail-closed due to Agent Card or governance policy mismatch.
    RejectedPolicy,
    /// Unreachable or returned transport/protocol failure.
    Unreachable,
    /// Peer reported active KillSwitch (`-32003`) during dispatch.
    KillSwitched,
}

/// Runtime registry entry for a federated peer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FederatedPeerRecord {
    /// Validated peer specification.
    pub spec: FederatedPeerSpec,
    /// Latest health / admission status.
    pub health: FederatedPeerHealth,
    /// Last discovered and validated Agent Card (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<A2aAgentCard>,
    /// Unix epoch seconds of last discovery or dispatch probe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_checked_secs: Option<u64>,
    /// Last diagnostic or rejection error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Total verified tasks completed on this peer.
    pub successful_dispatches: u64,
    /// Total failed/rejected dispatches on this peer.
    pub failed_dispatches: u64,
}

impl FederatedPeerRecord {
    /// Returns `true` when the peer is [`FederatedPeerHealth::Healthy`] and advertises `skill_id`
    /// (by exact skill `id` or tag) when `skill_id` is `Some`.
    pub fn supports_skill(&self, skill_id: Option<&str>) -> bool {
        if self.health != FederatedPeerHealth::Healthy {
            return false;
        }
        let Some(wanted) = skill_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return true;
        };
        let Some(ref card) = self.card else {
            return false;
        };
        card.skills.iter().any(|s| {
            s.id.eq_ignore_ascii_case(wanted)
                || s.tags.iter().any(|t| t.eq_ignore_ascii_case(wanted))
        })
    }
}

/// Request dispatched across federated peers via A2A `v0.2.5` `tasks/send`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FederatedDispatchRequest {
    /// Unique ASCII task identifier (`1..=64` `[A-Za-z0-9._-]`).
    pub task_id: String,
    /// Optional skill ID or tag required on the target peer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_id: Option<String>,
    /// Natural-language task prompt (`1..=32768` bytes).
    pub prompt: String,
    /// Optional logical session identifier forwarded to A2A `tasks/send`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Optional preferred peer ID tried first before failover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_peer_id: Option<String>,
    /// Automatically fail over to the next compliant peer on transport/KillSwitch/tamper error.
    #[serde(default = "default_true")]
    pub allow_failover: bool,
}

/// Audit entry for one peer attempt during federated dispatch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FederatedDispatchAttempt {
    /// Candidate peer ID attempted.
    pub peer_id: String,
    /// Candidate peer base URL.
    pub base_url: String,
    /// Whether this attempt succeeded and passed SHA-256 chain verification.
    pub succeeded: bool,
    /// Error reason when `succeeded == false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Verified outcome of a federated A2A `tasks/send` dispatch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FederatedDispatchReport {
    /// Peer ID that fulfilled the task.
    pub selected_peer_id: String,
    /// Base URL of the selected peer.
    pub selected_peer_url: String,
    /// Returned A2A Task object.
    pub task: A2aTask,
    /// Always `true` on success (verified via [`crate::a2a_server::verify_a2a_task_chain`]).
    pub audit_chain_verified: bool,
    /// Ordered history of candidate attempts (including failovers).
    pub attempts: Vec<FederatedDispatchAttempt>,
}

pub(super) fn validate_ascii_id(raw: &str, field: &str) -> Result<()> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(OmegaError::Config(format!(
            "invalid {field} '{raw}' (expected 1..=64 ASCII [A-Za-z0-9._-])"
        )));
    }
    Ok(())
}

fn validate_env_var_name(name: &str) -> Result<()> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || trimmed.starts_with("sk-")
        || trimmed.starts_with("ghp_")
        || trimmed.contains(' ')
    {
        return Err(OmegaError::SandboxRejection(format!(
            "invalid bearer_token_env '{name}': must be an environment variable name, never a raw secret"
        )));
    }
    let mut chars = trimmed.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_uppercase() || c == '_');
    let rest_ok = chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    if !first_ok || !rest_ok {
        return Err(OmegaError::SandboxRejection(format!(
            "invalid bearer_token_env '{name}': expected UPPER_SNAKE_CASE env var name"
        )));
    }
    Ok(())
}

pub(super) fn validate_peer_base_url(url: &str, allow_insecure_http: bool) -> Result<()> {
    let trimmed = url.trim();
    if trimmed.contains('@') || trimmed.contains('?') || trimmed.contains('#') {
        return Err(OmegaError::SandboxRejection(
            "federated peer URL must not contain userinfo '@', query '?', or fragment '#'".into(),
        ));
    }
    if trimmed.starts_with("https://") {
        return Ok(());
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        let host_port = rest.split('/').next().unwrap_or("");
        let host = if host_port.starts_with('[') {
            host_port
                .split(']')
                .next()
                .unwrap_or("")
                .trim_start_matches('[')
        } else {
            host_port.split(':').next().unwrap_or("")
        };
        if matches!(host, "127.0.0.1" | "localhost" | "::1") || allow_insecure_http {
            return Ok(());
        }
        return Err(OmegaError::ExecutionBlocked(format!(
            "plaintext http:// federated peer URL '{trimmed}' rejected fail-closed for non-loopback host"
        )));
    }
    Err(OmegaError::Config(format!(
        "federated peer URL '{trimmed}' must start with https:// or http://"
    )))
}
