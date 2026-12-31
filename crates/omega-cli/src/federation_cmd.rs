//! CLI subcommand argument structs & handlers for `v8.0` Federated A2A `v0.2.5` Router (`omega-agent federation`).

use anyhow::Result;
use omega_agent::{
    parse_autonomy_level, FederatedAgentRegistry, FederatedDispatchRequest,
    FederatedGovernancePolicy, FederatedPeerSpec,
};
use std::path::PathBuf;

/// Top-level `federation` subcommand wrapper (`v8.0` Phase 2).
#[derive(Debug, clap::Args)]
pub struct FederationCliArgs {
    /// Path to persisted federated peer registry JSON (stores env-var names only, never raw tokens).
    #[arg(long, default_value = ".omega-fleet/federation_peers.json")]
    pub peers_file: PathBuf,
    /// Require remote peers to advertise `governance.multiRoleAudit == true`.
    #[arg(long)]
    pub require_multi_role: bool,
    /// Require remote peers to advertise `governance.hardSandboxAvailable == true`.
    #[arg(long)]
    pub require_hard_sandbox: bool,
    /// Optional maximum remote peer autonomy level ceiling (e.g., `l2_bounded_reversible`).
    #[arg(long)]
    pub max_autonomy: Option<String>,
    /// Allow plaintext `http://` for non-loopback peers (default fail-closed `false`).
    #[arg(long)]
    pub allow_insecure_http: bool,
    /// Federation action to perform.
    #[command(subcommand)]
    pub action: FederationAction,
}

/// Supported `omega-agent federation` operations.
#[derive(Debug, clap::Subcommand)]
pub enum FederationAction {
    /// Register a remote A2A peer into the local peers registry (env-var token name only).
    AddPeer {
        /// Unique ASCII peer identifier (`[A-Za-z0-9._-]`).
        #[arg(long)]
        id: String,
        /// Remote peer base URL (`https://...` or loopback `http://127.0.0.1:<port>`).
        #[arg(long)]
        url: String,
        /// Optional UPPER_SNAKE_CASE environment variable name supplying the Bearer token.
        #[arg(long)]
        token_env: Option<String>,
        /// Routing priority (higher wins).
        #[arg(long, default_value_t = 100)]
        priority: u32,
        /// Per-request HTTP timeout in seconds (`2..=60`).
        #[arg(long, default_value_t = 15)]
        timeout_secs: u64,
    },
    /// List all registered federated peers from the registry file.
    List,
    /// Discover remote `/.well-known/agent.json` cards and evaluate governance policy fail-closed.
    Discover {
        /// Optional single peer ID to discover (discovers all registered peers when omitted).
        #[arg(long)]
        id: Option<String>,
        /// Optional one-shot peer URL to probe directly without registering.
        #[arg(long)]
        url: Option<String>,
    },
    /// Dispatch a skill-routed A2A `tasks/send` job across compliant peers with SHA-256 verification & failover.
    Dispatch {
        /// Unique ASCII task ID (`[A-Za-z0-9._-]`).
        #[arg(long)]
        task_id: String,
        /// Natural-language task prompt.
        #[arg(long)]
        prompt: String,
        /// Optional required A2A skill ID or tag (e.g. `multi_role_audit`, `repo_fix_react`).
        #[arg(long)]
        skill: Option<String>,
        /// Optional preferred peer ID tried first.
        #[arg(long)]
        peer: Option<String>,
        /// Optional logical session identifier.
        #[arg(long)]
        session_id: Option<String>,
        /// Disable automatic failover to backup compliant peers.
        #[arg(long)]
        no_failover: bool,
    },
}

/// Executes `omega-agent federation <action>` and prints structured JSON output.
pub fn handle_federation_cli(args: FederationCliArgs) -> Result<()> {
    let max_autonomy_level = match args.max_autonomy {
        Some(ref raw) => Some(parse_autonomy_level(raw).map_err(|e| anyhow::anyhow!("{e}"))?),
        None => None,
    };
    let policy = FederatedGovernancePolicy {
        require_multi_role_audit: args.require_multi_role,
        require_hard_sandbox: args.require_hard_sandbox,
        max_autonomy_level,
        allow_insecure_http: args.allow_insecure_http,
        ..FederatedGovernancePolicy::default()
    };
    let registry = FederatedAgentRegistry::new(policy);
    registry
        .load_peers_file(&args.peers_file)
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    match args.action {
        FederationAction::AddPeer {
            id,
            url,
            token_env,
            priority,
            timeout_secs,
        } => {
            let rec = registry
                .register_peer(FederatedPeerSpec {
                    peer_id: id,
                    base_url: url,
                    bearer_token_env: token_env,
                    timeout_secs,
                    allow_insecure_http: args.allow_insecure_http,
                    priority,
                })
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            registry
                .save_peers_file(&args.peers_file)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("{}", serde_json::to_string_pretty(&rec)?);
        }
        FederationAction::List => {
            println!("{}", serde_json::to_string_pretty(&registry.list_peers())?);
        }
        FederationAction::Discover { id, url } => {
            if let Some(one_shot_url) = url {
                registry
                    .register_peer(FederatedPeerSpec {
                        peer_id: "adhoc-peer".into(),
                        base_url: one_shot_url,
                        bearer_token_env: None,
                        timeout_secs: 15,
                        allow_insecure_http: args.allow_insecure_http,
                        priority: 100,
                    })
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                let rec = registry
                    .discover_peer("adhoc-peer")
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                println!("{}", serde_json::to_string_pretty(&rec)?);
            } else if let Some(peer_id) = id {
                let rec = registry
                    .discover_peer(&peer_id)
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                println!("{}", serde_json::to_string_pretty(&rec)?);
            } else {
                let all = registry
                    .discover_all()
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                println!("{}", serde_json::to_string_pretty(&all)?);
            }
        }
        FederationAction::Dispatch {
            task_id,
            prompt,
            skill,
            peer,
            session_id,
            no_failover,
        } => {
            // Always discover live cards & verify governance policy fail-closed before dispatch.
            let _ = registry
                .discover_all()
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            let report = registry
                .dispatch_task(&FederatedDispatchRequest {
                    task_id,
                    skill_id: skill,
                    prompt,
                    session_id,
                    preferred_peer_id: peer,
                    allow_failover: !no_failover,
                })
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
    }
    Ok(())
}
