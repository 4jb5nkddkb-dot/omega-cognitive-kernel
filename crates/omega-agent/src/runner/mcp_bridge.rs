//! External MCP server attachment, fail-closed bridge construction, and discovery reporting.

use super::current_epoch_secs;
use crate::autonomy::{ActionRiskTier, AutonomyContext, AutonomyDecision, AutonomyPolicy};
use omega_core::{AutonomyLevel, OmegaError, Result};
use std::sync::Arc;

/// Configuration for attaching an external MCP server (`stdio` or Streamable HTTP)
/// fail-closed to a `--goal` repository fix run or discovery probe.
#[derive(Clone)]
pub struct McpServerAttachment {
    /// Logical MCP server namespace (`mcp::<server_name>::<tool>`).
    pub server_name: String,
    /// Optional local `stdio` MCP server executable (mutually exclusive with `http_url`).
    pub stdio_command: Option<String>,
    /// Arguments passed to `stdio_command`.
    pub stdio_args: Vec<String>,
    /// Optional Streamable HTTP / JSON-RPC MCP endpoint URL (`https://...` or loopback `http://`).
    pub http_url: Option<String>,
    /// Optional direct Bearer token (e.g., from OS Keyring or session RAM; never logged).
    pub bearer_token: Option<String>,
    /// Optional environment variable name supplying a fallback Bearer token for HTTP MCP requests.
    pub bearer_token_env: Option<String>,
    /// Allow plaintext `http://` to non-loopback hosts (default `false`).
    pub allow_insecure_http: bool,
    /// Per-RPC timeout in seconds.
    pub timeout_secs: u64,
    /// Explicit tool names promoted to `ActionRiskTier::Read` (all other tools remain `Destructive`).
    pub allow_read_tools: Vec<String>,
    /// Explicit tool names denied fail-closed.
    pub deny_tools: Vec<String>,
    /// Opt into promoting tools carrying `readOnlyHint: true` (and not `destructiveHint: true`) to `Read`.
    pub trust_read_only_hint: bool,
}

impl std::fmt::Debug for McpServerAttachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServerAttachment")
            .field("server_name", &self.server_name)
            .field("stdio_command", &self.stdio_command)
            .field("stdio_args", &self.stdio_args)
            .field("http_url", &self.http_url)
            .field(
                "bearer_token",
                &self.bearer_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("bearer_token_env", &self.bearer_token_env)
            .field("allow_insecure_http", &self.allow_insecure_http)
            .field("timeout_secs", &self.timeout_secs)
            .field("allow_read_tools", &self.allow_read_tools)
            .field("deny_tools", &self.deny_tools)
            .field("trust_read_only_hint", &self.trust_read_only_hint)
            .finish()
    }
}

impl Default for McpServerAttachment {
    fn default() -> Self {
        Self {
            server_name: "mcp-server".into(),
            stdio_command: None,
            stdio_args: Vec::new(),
            http_url: None,
            bearer_token: None,
            bearer_token_env: None,
            allow_insecure_http: false,
            timeout_secs: crate::mcp::DEFAULT_MCP_TIMEOUT_SECS,
            allow_read_tools: Vec::new(),
            deny_tools: Vec::new(),
            trust_read_only_hint: false,
        }
    }
}

/// Options for discovering and fail-closed classifying tools from an external MCP server.
#[derive(Clone)]
pub struct McpDiscoverOptions {
    /// Logical MCP server namespace (e.g., `"github"` or `"ops-local"`).
    pub server_name: String,
    /// Optional local `stdio` MCP server command executable.
    pub stdio_command: Option<String>,
    /// Arguments passed to `stdio_command`.
    pub stdio_args: Vec<String>,
    /// Optional Streamable HTTP / JSON-RPC MCP endpoint URL (`https://...` or loopback `http://`).
    pub http_url: Option<String>,
    /// Optional direct Bearer token (overrides `bearer_token_env`; never logged).
    pub bearer_token: Option<String>,
    /// Optional environment variable name supplying a Bearer token for HTTP MCP requests.
    pub bearer_token_env: Option<String>,
    /// Allow plaintext `http://` to non-loopback hosts (default `false`).
    pub allow_insecure_http: bool,
    /// Per-RPC timeout in seconds.
    pub timeout_secs: u64,
    /// Explicit tool names promoted to `ActionRiskTier::Read`.
    pub allow_read_tools: Vec<String>,
    /// Explicit tool names denied fail-closed.
    pub deny_tools: Vec<String>,
    /// Opt into promoting tools carrying `readOnlyHint: true` (and not `destructiveHint: true`) to `Read`.
    pub trust_read_only_hint: bool,
    /// Autonomy level used to preview per-tool decisions (defaults to `L2BoundedReversible`).
    pub level: AutonomyLevel,
}

impl std::fmt::Debug for McpDiscoverOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpDiscoverOptions")
            .field("server_name", &self.server_name)
            .field("stdio_command", &self.stdio_command)
            .field("stdio_args", &self.stdio_args)
            .field("http_url", &self.http_url)
            .field(
                "bearer_token",
                &self.bearer_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("bearer_token_env", &self.bearer_token_env)
            .field("allow_insecure_http", &self.allow_insecure_http)
            .field("timeout_secs", &self.timeout_secs)
            .field("allow_read_tools", &self.allow_read_tools)
            .field("deny_tools", &self.deny_tools)
            .field("trust_read_only_hint", &self.trust_read_only_hint)
            .field("level", &self.level)
            .finish()
    }
}

impl Default for McpDiscoverOptions {
    fn default() -> Self {
        Self {
            server_name: "mcp-server".into(),
            stdio_command: None,
            stdio_args: Vec::new(),
            http_url: None,
            bearer_token: None,
            bearer_token_env: None,
            allow_insecure_http: false,
            timeout_secs: crate::mcp::DEFAULT_MCP_TIMEOUT_SECS,
            allow_read_tools: Vec::new(),
            deny_tools: Vec::new(),
            trust_read_only_hint: false,
            level: AutonomyLevel::L2BoundedReversible,
        }
    }
}

impl McpDiscoverOptions {
    /// Converts discovery options into an [`McpServerAttachment`] for bridge construction.
    pub fn to_attachment(&self) -> McpServerAttachment {
        McpServerAttachment {
            server_name: self.server_name.clone(),
            stdio_command: self.stdio_command.clone(),
            stdio_args: self.stdio_args.clone(),
            http_url: self.http_url.clone(),
            bearer_token: self.bearer_token.clone(),
            bearer_token_env: self.bearer_token_env.clone(),
            allow_insecure_http: self.allow_insecure_http,
            timeout_secs: self.timeout_secs,
            allow_read_tools: self.allow_read_tools.clone(),
            deny_tools: self.deny_tools.clone(),
            trust_read_only_hint: self.trust_read_only_hint,
        }
    }
}

/// Structured governance summary for a single discovered MCP tool.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct McpDiscoveredToolReport {
    /// Canonical tool ID (`mcp::<server>::<name>`).
    pub tool_id: String,
    /// Raw MCP tool name reported by `tools/list`.
    pub name: String,
    /// Tool description from the MCP server.
    pub description: String,
    /// Effective risk tier assigned by [`crate::mcp::McpToolPolicy`].
    pub risk_tier: String,
    /// Effective autonomy evaluation decision at the requested [`AutonomyLevel`].
    pub autonomy_decision: String,
}

/// Typed discovery & governance report returned by [`discover_mcp_tools`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct McpDiscoveryReport {
    /// Logical MCP server namespace.
    pub server: String,
    /// Autonomy level used to preview per-tool decisions.
    pub autonomy_level: String,
    /// Total tools registered after policy classification (excluding denied tools).
    pub registered_count: usize,
    /// Detailed per-tool governance records.
    pub tools: Vec<McpDiscoveredToolReport>,
}

/// Builds a fail-closed [`crate::mcp::McpToolBridge`] from an [`McpServerAttachment`].
pub fn build_mcp_bridge(spec: &McpServerAttachment) -> Result<crate::mcp::McpToolBridge> {
    let transport: Arc<dyn crate::mcp::McpTransport> = match (
        spec.stdio_command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        spec.http_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        (Some(cmd), None) => Arc::new(crate::mcp::StdioMcpTransport::new(
            &spec.server_name,
            cmd,
            spec.stdio_args.clone(),
        )?),
        (None, Some(url)) => {
            #[cfg(feature = "http-llm")]
            {
                let token = spec
                    .bearer_token
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .or_else(|| {
                        spec.bearer_token_env
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .and_then(|env_name| std::env::var(env_name).ok())
                            .filter(|v| !v.trim().is_empty())
                    });
                Arc::new(crate::mcp::HttpMcpTransport::new(
                    &spec.server_name,
                    url,
                    token,
                    spec.timeout_secs.max(1),
                    spec.allow_insecure_http,
                )?)
            }
            #[cfg(not(feature = "http-llm"))]
            {
                let _ = url;
                return Err(OmegaError::Config(
                    "HTTP MCP transport requires building with the `http-llm` (or `ureq`) feature enabled"
                        .into(),
                ));
            }
        }
        (Some(_), Some(_)) => {
            return Err(OmegaError::Config(
                "--mcp-stdio-cmd and --mcp-http-url are mutually exclusive".into(),
            ));
        }
        (None, None) => {
            return Err(OmegaError::Config(
                "either --mcp-stdio-cmd or --mcp-http-url must be specified for MCP server".into(),
            ));
        }
    };

    let mut policy = crate::mcp::McpToolPolicy::fail_closed()
        .with_trust_read_only_hint(spec.trust_read_only_hint);
    for name in &spec.allow_read_tools {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            policy = policy.with_tool_tier(trimmed.to_string(), ActionRiskTier::Read);
        }
    }
    for name in &spec.deny_tools {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            policy = policy.deny_tool(trimmed.to_string());
        }
    }

    Ok(crate::mcp::McpToolBridge::new(transport, policy))
}

/// Connects to an external MCP server (`stdio` or HTTP JSON-RPC), discovers its tools,
/// registers them fail-closed into [`crate::ToolRegistry`], and returns a typed
/// [`McpDiscoveryReport`] showing each tool's effective risk tier and autonomy decision.
pub fn discover_mcp_tools(opts: &McpDiscoverOptions) -> Result<McpDiscoveryReport> {
    let bridge = build_mcp_bridge(&opts.to_attachment())?;
    let embedder =
        crate::memory::HashedNgramEmbedder::with_dim(crate::memory::DEFAULT_EMBEDDING_DIM);
    let mut registry = crate::orchestrator::ToolRegistry::new();
    let tools = bridge.discover_and_register(&mut registry, &embedder)?;

    let mut autonomy = AutonomyPolicy::with_level(opts.level);
    let now = current_epoch_secs();
    let report_tools: Vec<McpDiscoveredToolReport> = tools
        .iter()
        .map(|t| {
            let decision = autonomy.evaluate(
                &AutonomyContext {
                    scope: format!("mcp:{}/{}", t.server, t.name),
                    risk_tier: t.risk_tier,
                    has_rollback_checkpoint: false,
                    in_hard_sandbox: false,
                    now_epoch_secs: now,
                },
                None,
            );
            let decision_str = match decision {
                AutonomyDecision::Allow => "allow".to_string(),
                AutonomyDecision::RequireHitl { reason } => format!("require_hitl: {reason}"),
                AutonomyDecision::Deny { reason } => format!("deny: {reason}"),
            };
            McpDiscoveredToolReport {
                tool_id: t.tool_id.clone(),
                name: t.name.clone(),
                description: t.description.clone(),
                risk_tier: t.risk_tier.to_string(),
                autonomy_decision: decision_str,
            }
        })
        .collect();

    Ok(McpDiscoveryReport {
        server: opts.server_name.clone(),
        autonomy_level: opts.level.as_str().to_string(),
        registered_count: tools.len(),
        tools: report_tools,
    })
}

/// Connects to an external MCP server (`stdio` or HTTP JSON-RPC), discovers its tools,
/// registers them fail-closed into [`crate::ToolRegistry`], and returns a pretty JSON
/// governance report showing each tool's effective risk tier and autonomy decision.
pub fn discover_mcp_tools_json(opts: &McpDiscoverOptions) -> Result<String> {
    let report = discover_mcp_tools(opts)?;
    serde_json::to_string_pretty(&report)
        .map_err(|err| OmegaError::Persist(format!("serialize MCP discovery report: {err}")))
}
