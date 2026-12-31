//! Standard Agent-to-Agent (A2A) Agent Card exporter & validator (`v7.0` Route 3).
//!
//! Emits standard `/.well-known/agent.json` discovery documents aligned with the
//! Agentic AI Foundation A2A specification, advertising Omega's verifiable governance
//! guarantees, built-in capabilities, and repository-discovered `SKILL.md` skills
//! without ever exposing credentials or secrets.

use crate::mcp::MCP_PROTOCOL_VERSION;
use crate::repo_config::load_repo_ecosystem_config;
use crate::sandbox::probe_available_sandboxes;
use omega_core::{AutonomyLevel, OmegaError, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// A2A protocol specification version advertised in generated Agent Cards.
pub const A2A_PROTOCOL_VERSION: &str = "0.2.5";

/// Provider metadata for an A2A Agent Card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct A2aProvider {
    /// Organization or project publishing the agent.
    pub organization: String,
    /// Public documentation or repository URL.
    pub url: String,
}

/// Capabilities declared in an A2A Agent Card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2aCapabilities {
    /// Supports SSE token/event streaming.
    pub streaming: bool,
    /// Supports asynchronous push webhook notifications.
    pub push_notifications: bool,
    /// Maintains immutable auditable state transition history.
    pub state_transition_history: bool,
}

/// Authentication scheme advertised by an A2A Agent Card (never embeds raw credentials).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct A2aAuthentication {
    /// Supported auth schemes (e.g., `["Bearer"]`).
    pub schemes: Vec<String>,
    /// Optional human-readable hint (e.g., `"Scoped Bearer token via Authorization header"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credentials: Option<String>,
}

/// Individual skill advertised in an A2A Agent Card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2aSkill {
    /// Stable machine-readable skill identifier (`[A-Za-z0-9._-]`).
    pub id: String,
    /// Human-readable skill display name.
    pub name: String,
    /// Concise summary of what the skill accomplishes.
    pub description: String,
    /// Discovery tags (e.g., `["coding", "governance", "rollback"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Input MIME types accepted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_modes: Vec<String>,
    /// Output MIME types produced.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_modes: Vec<String>,
}

/// Omega-specific verifiable governance extension embedded under `governance`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2aGovernanceExtension {
    /// Effective autonomy posture (`l0_observe` .. `l4_sandbox_unattended`).
    pub autonomy_level: String,
    /// Whether an OS/container hard sandbox is available on this host.
    pub hard_sandbox_available: bool,
    /// Transactional LIFO rollback enabled for reversible writes.
    pub lifo_rollback: bool,
    /// Crate-wide `#![forbid(unsafe_code)]` safety guarantee.
    pub forbid_unsafe_code: bool,
    /// Supported MCP protocol version.
    pub mcp_protocol_version: String,
    /// Multi-role isolated review (`Coder` + `Independent Auditor` + `Verifier`) supported.
    pub multi_role_audit: bool,
}

/// Standard A2A Agent Card (`/.well-known/agent.json`) document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2aAgentCard {
    /// A2A protocol version.
    pub protocol_version: String,
    /// Agent display name.
    pub name: String,
    /// Concise description of agent scope and guarantees.
    pub description: String,
    /// Public or loopback base endpoint URL (`https://...` or loopback `http://`).
    pub url: String,
    /// Agent software version.
    pub version: String,
    /// Provider attribution.
    pub provider: A2aProvider,
    /// Supported runtime capabilities.
    pub capabilities: A2aCapabilities,
    /// Authentication scheme metadata (zero embedded secrets).
    pub authentication: A2aAuthentication,
    /// Default input MIME types.
    pub default_input_modes: Vec<String>,
    /// Default output MIME types.
    pub default_output_modes: Vec<String>,
    /// Built-in + repository-discovered skills.
    pub skills: Vec<A2aSkill>,
    /// Verifiable Omega governance posture metadata.
    pub governance: A2aGovernanceExtension,
}

/// Configuration options for [`build_omega_agent_card`].
#[derive(Debug, Clone)]
pub struct A2aCardOptions {
    /// Public or loopback base URL where this Omega agent is reachable.
    pub service_url: String,
    /// Optional agent display name override.
    pub name: Option<String>,
    /// Effective autonomy posture advertised in the card (defaults to `L2BoundedReversible`).
    pub autonomy_level: AutonomyLevel,
    /// Allow plaintext `http://` on non-loopback hosts (default `false`, fail-closed).
    pub allow_insecure_http: bool,
    /// Optional Git repository root to automatically include discovered `SKILL.md` skills.
    pub repo_root: Option<std::path::PathBuf>,
}

impl Default for A2aCardOptions {
    fn default() -> Self {
        Self {
            service_url: "http://127.0.0.1:8787".into(),
            name: None,
            autonomy_level: AutonomyLevel::L2BoundedReversible,
            allow_insecure_http: false,
            repo_root: None,
        }
    }
}

/// Builds and fail-closed validates an A2A Agent Card for this Omega runtime.
pub fn build_omega_agent_card(opts: &A2aCardOptions) -> Result<A2aAgentCard> {
    let url = opts.service_url.trim().to_string();
    validate_a2a_service_url(&url, opts.allow_insecure_http)?;

    let sandbox_probe = probe_available_sandboxes();
    let hard_sandbox_available = sandbox_probe.hard_sandbox_ready;

    let mut skills = vec![
        A2aSkill {
            id: "repo_fix_react".into(),
            name: "Controlled Multi-Turn ReAct Fix".into(),
            description: "Bounded multi-turn repository bug fixing with Dual-Model Cascade, AutonomyPolicy gates, and transactional LIFO rollback.".into(),
            tags: vec!["coding".into(), "react".into(), "rollback".into(), "governance".into()],
            input_modes: vec!["application/json".into(), "text/plain".into()],
            output_modes: vec!["application/json".into()],
        },
        A2aSkill {
            id: "repo_map".into(),
            name: "Multi-Language Repository Map".into(),
            description: "Zero-dependency symbol indexing and relevance-ranked compact repository map.".into(),
            tags: vec!["context".into(), "indexing".into()],
            input_modes: vec!["application/json".into()],
            output_modes: vec!["application/json".into(), "text/plain".into()],
        },
        A2aSkill {
            id: "eval_benchmark".into(),
            name: "Verifiable Eval & Safety Benchmark".into(),
            description: "Isolated Git benchmark runner measuring Coding Pass@1, Safety Interception Rate, and Rollback Hygiene.".into(),
            tags: vec!["evaluation".into(), "benchmark".into(), "safety".into()],
            input_modes: vec!["application/json".into()],
            output_modes: vec!["application/json".into(), "text/markdown".into()],
        },
        A2aSkill {
            id: "multi_role_audit".into(),
            name: "Deterministic Multi-Role Orchestration".into(),
            description: "Context-isolated Coder + L0 Independent Auditor + Sandboxed Verifier with SHA-256 audit chain and automatic rollback.".into(),
            tags: vec!["multi-agent".into(), "audit".into(), "security".into()],
            input_modes: vec!["application/json".into()],
            output_modes: vec!["application/json".into(), "text/markdown".into()],
        },
        A2aSkill {
            id: "ci_autofix".into(),
            name: "Headless CI / Issue Auto-Fix".into(),
            description: "Event-driven isolated-branch bug fixing with audit evidence generation and fail-closed dry-run PR preview.".into(),
            tags: vec!["ci".into(), "automation".into(), "pr".into()],
            input_modes: vec!["application/json".into()],
            output_modes: vec!["application/json".into(), "text/markdown".into()],
        },
    ];

    if let Some(ref root) = opts.repo_root {
        if let Ok(eco) = load_repo_ecosystem_config(root) {
            for skill in eco.skills {
                let sanitized_id: String = skill
                    .name
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                            c
                        } else {
                            '_'
                        }
                    })
                    .take(64)
                    .collect();
                let id = format!("repo_skill_{sanitized_id}");
                if !skills.iter().any(|s| s.id == id) {
                    skills.push(A2aSkill {
                        id,
                        name: skill.name,
                        description: skill.description,
                        tags: vec!["repo-skill".into(), "skill-md".into()],
                        input_modes: vec!["text/plain".into()],
                        output_modes: vec!["application/json".into()],
                    });
                }
            }
        }
    }

    let card = A2aAgentCard {
        protocol_version: A2A_PROTOCOL_VERSION.into(),
        name: opts
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Omega Cognitive Kernel Agent")
            .to_string(),
        description: "Fail-closed, zero-unsafe, verifiable autonomous coding and governance kernel with L0-L4 autonomy leases, LIFO rollback, and hard sandboxing.".into(),
        url,
        version: env!("CARGO_PKG_VERSION").into(),
        provider: A2aProvider {
            organization: "Omega Cognitive Kernel".into(),
            url: "https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel".into(),
        },
        capabilities: A2aCapabilities {
            streaming: true,
            push_notifications: false,
            state_transition_history: true,
        },
        authentication: A2aAuthentication {
            schemes: vec!["Bearer".into()],
            credentials: Some("Scoped operator Bearer token via Authorization header".into()),
        },
        default_input_modes: vec!["application/json".into(), "text/plain".into()],
        default_output_modes: vec!["application/json".into(), "text/markdown".into()],
        skills,
        governance: A2aGovernanceExtension {
            autonomy_level: opts.autonomy_level.as_str().into(),
            hard_sandbox_available,
            lifo_rollback: true,
            forbid_unsafe_code: true,
            mcp_protocol_version: MCP_PROTOCOL_VERSION.into(),
            multi_role_audit: true,
        },
    };
    validate_agent_card(&card, opts.allow_insecure_http)?;
    Ok(card)
}

/// Validates an [`A2aAgentCard`] fail-closed (URL scheme, non-empty metadata, and no embedded secrets).
pub fn validate_agent_card(card: &A2aAgentCard, allow_insecure_http: bool) -> Result<()> {
    validate_a2a_service_url(&card.url, allow_insecure_http)?;
    if card.name.trim().is_empty() || card.version.trim().is_empty() {
        return Err(OmegaError::Config(
            "A2A Agent Card name and version must not be empty".into(),
        ));
    }
    if card.skills.is_empty() {
        return Err(OmegaError::Config(
            "A2A Agent Card must advertise at least one skill".into(),
        ));
    }
    // Fail-closed secret hygiene check: reject accidentally embedded tokens/private keys.
    let serialized = serde_json::to_string(card)
        .map_err(|e| OmegaError::Persist(format!("serialize A2aAgentCard: {e}")))?;
    for forbidden in ["BEGIN PRIVATE KEY", "sk-", "ghp_", "AKIA"] {
        if serialized.contains(forbidden) {
            return Err(OmegaError::SandboxRejection(format!(
                "A2A Agent Card rejected fail-closed: contains forbidden secret pattern '{forbidden}'"
            )));
        }
    }
    Ok(())
}

/// Renders an [`A2aAgentCard`] as pretty JSON for `/.well-known/agent.json`.
pub fn render_omega_agent_card_json(opts: &A2aCardOptions) -> Result<String> {
    let card = build_omega_agent_card(opts)?;
    serde_json::to_string_pretty(&card)
        .map_err(|e| OmegaError::Persist(format!("serialize A2aAgentCard JSON: {e}")))
}

fn validate_a2a_service_url(url: &str, allow_insecure_http: bool) -> Result<()> {
    if url.contains('@') || url.contains('?') {
        return Err(OmegaError::SandboxRejection(
            "A2A service URL must not contain userinfo '@' or query string '?'".into(),
        ));
    }
    if url.starts_with("https://") {
        return Ok(());
    }
    if let Some(rest) = url.strip_prefix("http://") {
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
            "plaintext http:// A2A URL '{url}' rejected fail-closed for non-loopback host"
        )));
    }
    Err(OmegaError::Config(format!(
        "A2A service URL '{url}' must start with https:// or http://"
    )))
}

/// Convenience helper for loading an optional repository path from `&Path`.
pub fn build_omega_agent_card_for_repo(
    service_url: &str,
    autonomy_level: AutonomyLevel,
    repo_root: Option<&Path>,
) -> Result<A2aAgentCard> {
    build_omega_agent_card(&A2aCardOptions {
        service_url: service_url.to_string(),
        autonomy_level,
        repo_root: repo_root.map(Path::to_path_buf),
        ..A2aCardOptions::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_a2a_agent_card_and_blocks_insecure_or_secret_cards() {
        let card = build_omega_agent_card(&A2aCardOptions {
            service_url: "https://agent.omega.example.com".into(),
            autonomy_level: AutonomyLevel::L2BoundedReversible,
            ..A2aCardOptions::default()
        })
        .expect("valid https card");
        assert_eq!(card.protocol_version, A2A_PROTOCOL_VERSION);
        assert!(card.governance.forbid_unsafe_code);
        assert!(card.governance.lifo_rollback);
        assert!(card.skills.len() >= 5);

        // Plaintext non-loopback HTTP fails closed.
        assert!(build_omega_agent_card(&A2aCardOptions {
            service_url: "http://remote.example.com".into(),
            ..A2aCardOptions::default()
        })
        .is_err());

        // URL with credentials fails closed.
        assert!(build_omega_agent_card(&A2aCardOptions {
            service_url: "https://user:pass@agent.example.com".into(),
            ..A2aCardOptions::default()
        })
        .is_err());

        // Embedded secret in description fails closed on validation.
        let mut leaky = card;
        leaky.description = "token ghp_1234567890abcdef".into();
        assert!(validate_agent_card(&leaky, false).is_err());
    }
}
