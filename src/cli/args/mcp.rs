use clap::Subcommand;
use std::path::PathBuf;

#[derive(Subcommand, Debug)]
pub(crate) enum McpPolicyAction {
    /// Import a JSON or TOML declarative policy file as a new immutable version.
    Import {
        /// Policy name (ASCII alphanumeric, '-', '_').
        #[arg(long)]
        name: String,
        /// Path to JSON or TOML policy file.
        #[arg(long)]
        file: PathBuf,
        /// Directory storing versioned MCP policies.
        #[arg(long, default_value = ".omega/mcp-policies")]
        policy_dir: PathBuf,
        /// Actor recorded in version metadata and audit log.
        #[arg(long, default_value = "operator")]
        actor: String,
        /// Optional change note recorded in version metadata and audit log.
        #[arg(long)]
        note: Option<String>,
    },
    /// Export the current (or specified) policy version in JSON or TOML format.
    Export {
        /// Policy name.
        #[arg(long)]
        name: String,
        /// Optional specific version number (defaults to active version).
        #[arg(long)]
        version: Option<u64>,
        /// Output format: `json` or `toml`.
        #[arg(long, default_value = "json")]
        format: String,
        /// Optional output file path (prints to stdout if omitted).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Directory storing versioned MCP policies.
        #[arg(long, default_value = ".omega/mcp-policies")]
        policy_dir: PathBuf,
    },
    /// Show version history for a managed policy.
    History {
        /// Policy name.
        #[arg(long)]
        name: String,
        /// Directory storing versioned MCP policies.
        #[arg(long, default_value = ".omega/mcp-policies")]
        policy_dir: PathBuf,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show line-by-line diff between two recorded versions of a policy.
    Diff {
        /// Policy name.
        #[arg(long)]
        name: String,
        /// Source version number.
        #[arg(long)]
        from: u64,
        /// Target version number.
        #[arg(long)]
        to: u64,
        /// Directory storing versioned MCP policies.
        #[arg(long, default_value = ".omega/mcp-policies")]
        policy_dir: PathBuf,
    },
    /// Roll back a policy to any historical version (appends a new monotonic version + audit event).
    Rollback {
        /// Policy name.
        #[arg(long)]
        name: String,
        /// Historical version number to restore.
        #[arg(long)]
        to: u64,
        /// Directory storing versioned MCP policies.
        #[arg(long, default_value = ".omega/mcp-policies")]
        policy_dir: PathBuf,
        /// Actor recorded in audit log.
        #[arg(long, default_value = "operator")]
        actor: String,
        /// Optional rollback reason recorded in audit log.
        #[arg(long)]
        note: Option<String>,
    },
    /// Export chronological policy change audit events (optionally filtered by policy name).
    Audit {
        /// Optional policy name filter.
        #[arg(long)]
        name: Option<String>,
        /// Optional output JSONL file path (prints to stdout if omitted).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Directory storing versioned MCP policies.
        #[arg(long, default_value = ".omega/mcp-policies")]
        policy_dir: PathBuf,
    },
}

#[derive(Debug, clap::Args)]
pub(crate) struct McpServeArgs {
    /// Guard mode: keep, shadow (default), or active.
    #[arg(long, default_value = "shadow")]
    pub(crate) mode: String,
    /// Built-in guardrail template (`api-gateway`, `agent-tools`, or `strict-safe`).
    /// Automatically provides sensible baseline parameters and safety bounds; explicit
    /// `--baseline-json` or `--bounds-json` overrides the template values.
    #[arg(long)]
    pub(crate) template: Option<String>,
    /// Print all built-in `--template` presets and exit.
    #[arg(long)]
    pub(crate) list_templates: bool,
    /// Baseline policy parameters as a JSON object (overrides `--template` baseline when provided).
    #[arg(long)]
    pub(crate) baseline_json: Option<String>,
    /// Optional per-parameter safety bounds JSON object ({"param":{"min":...,"max":...,"max_step_delta":...}}).
    #[arg(long)]
    pub(crate) bounds_json: Option<String>,
    /// Optional directory for multi-route ScopedAdaptiveGuard persistence (one `<scope>.json` or `<scope>.db` per scope).
    #[arg(long)]
    pub(crate) state_dir: Option<PathBuf>,
    /// Persistence backend for `--state-dir`: `json` (default) or `sqlite` (requires `sqlite` / `sqlite-bundled` feature).
    #[arg(long, default_value = "json")]
    pub(crate) state_dir_backend: String,
    /// Tenant team identifier for isolated `--state-dir` storage.
    #[arg(long, default_value = "default")]
    pub(crate) team: String,
    /// Tenant project identifier for isolated `--state-dir` storage.
    #[arg(long, default_value = "default")]
    pub(crate) project: String,
    /// Tenant environment identifier (e.g. `dev`, `staging`, `prod`).
    #[arg(long, default_value = "dev")]
    pub(crate) env: String,
    /// Optional HA lease backend (`none`, `etcd`, or `consul`) for multi-instance failover.
    #[arg(long, default_value = "none")]
    pub(crate) lease_backend: String,
    /// HA lease backend endpoint URL (required when `--lease-backend` is `etcd` or `consul`).
    #[arg(long)]
    pub(crate) lease_endpoint: Option<String>,
    /// HA lease key name.
    #[arg(long, default_value = "omega/mcp-guard/leader")]
    pub(crate) lease_key: String,
    /// Unique HA holder ID for this `mcp-serve` instance.
    #[arg(long)]
    pub(crate) lease_holder: Option<String>,
    /// HA lease TTL in seconds (default: 15s; failover upper bound N = 30s).
    #[arg(long, default_value_t = 15)]
    pub(crate) lease_ttl_secs: u64,
    /// Encrypt local `--state-dir` snapshot with XChaCha20-Poly1305 (`Vault`) using `--state-key` or `OMEGA_STATE_KEY`.
    #[arg(long)]
    pub(crate) encrypt_state: bool,
    /// Secret key (>= 16 chars) for `--encrypt-state` (fallback: `OMEGA_STATE_KEY`).
    #[arg(long)]
    pub(crate) state_key: Option<String>,
}

#[derive(Debug, clap::Args)]
pub(crate) struct McpProxyArgs {
    /// Upstream stdio MCP server command (e.g. "npx -y @modelcontextprotocol/server-filesystem /tmp").
    #[arg(long)]
    pub(crate) upstream: Option<String>,
    /// Upstream Streamable HTTP / JSON-RPC MCP server URL (e.g. `<https://api.githubcopilot.com/mcp/>`).
    #[arg(long)]
    pub(crate) upstream_url: Option<String>,
    /// Proxy guard mode: `shadow` (default: log violations without blocking) or `active` (enforce policies).
    #[arg(long, default_value = "shadow")]
    pub(crate) mode: String,
    /// Optional JSON or TOML policy file defining tool allow/deny lists, path prefixes, scopes, and rate limits.
    #[arg(long)]
    pub(crate) policy: Option<PathBuf>,
    /// Managed versioned policy name (resolved from `--policy-dir`) instead of `--policy`.
    #[arg(long)]
    pub(crate) policy_name: Option<String>,
    /// Directory storing versioned MCP policies when `--policy-name` is used.
    #[arg(long, default_value = ".omega/mcp-policies")]
    pub(crate) policy_dir: PathBuf,
    /// Optional Authorization header value forwarded to `--upstream-url` (fallback: `OMEGA_MCP_UPSTREAM_AUTH`).
    #[arg(long)]
    pub(crate) auth_header: Option<String>,
    /// Optional JSONL audit log path recording every intercepted tool call and guardrail decision.
    #[arg(long)]
    pub(crate) audit_log: Option<PathBuf>,
    /// Tenant team identifier for quota isolation, metrics labels, and audit attribution.
    #[arg(long, default_value = "default")]
    pub(crate) team: String,
    /// Tenant project identifier for quota isolation, metrics labels, and audit attribution.
    #[arg(long, default_value = "default")]
    pub(crate) project: String,
    /// Tenant environment identifier (e.g. `dev`, `staging`, `prod`).
    #[arg(long, default_value = "dev")]
    pub(crate) env: String,
    /// Optional per-minute call quota override for this `(team, project, env)` tenant.
    #[arg(long)]
    pub(crate) tenant_max_calls_per_minute: Option<usize>,
    /// Optional Prometheus textfile path updated with `omega_mcp_proxy_*` metrics.
    #[arg(long)]
    pub(crate) metrics_out: Option<PathBuf>,
    /// Optional JSON/TOML authentication config file (API keys + OIDC JWT/userinfo).
    #[arg(long)]
    pub(crate) auth_config: Option<PathBuf>,
    /// Optional inline API key required from callers (fallback: `OMEGA_MCP_API_KEY`).
    #[arg(long)]
    pub(crate) api_key: Option<String>,
    /// Enforce caller authentication even if no `--auth-config` / `--api-key` is given.
    #[arg(long)]
    pub(crate) require_auth: bool,
    /// Enable bounded adaptive rate-limit valve (tightens on upstream errors and recovers on clean calls).
    #[arg(long)]
    pub(crate) adaptive_valve: bool,
    /// Encrypt `--audit-log` output as `<audit-log>.vault` using XChaCha20-Poly1305 (`Vault`).
    #[arg(long)]
    pub(crate) encrypt_state: bool,
    /// Secret key (>= 16 chars) for `--encrypt-state` (fallback: `OMEGA_STATE_KEY`).
    #[arg(long)]
    pub(crate) state_key: Option<String>,
}

#[derive(Debug, clap::Args)]
pub(crate) struct McpAuditArgs {
    /// Path to JSONL audit log produced by `mcp-proxy`.
    #[arg(long)]
    pub(crate) file: PathBuf,
    /// Filter by team.
    #[arg(long)]
    pub(crate) team: Option<String>,
    /// Filter by project.
    #[arg(long)]
    pub(crate) project: Option<String>,
    /// Filter by environment.
    #[arg(long)]
    pub(crate) env: Option<String>,
    /// Filter by exact tool name.
    #[arg(long)]
    pub(crate) tool: Option<String>,
    /// Filter by decision (`allow`, `blocked`, `shadow_would_block`, `quota_exceeded`).
    #[arg(long)]
    pub(crate) decision: Option<String>,
    /// Include records with `ts_ms >= since_ms`.
    #[arg(long)]
    pub(crate) since_ms: Option<u64>,
    /// Include records with `ts_ms <= until_ms`.
    #[arg(long)]
    pub(crate) until_ms: Option<u64>,
    /// Maximum number of matching records to return.
    #[arg(long)]
    pub(crate) limit: Option<usize>,
    /// Export format: `jsonl` (default), `json`, or `csv`.
    #[arg(long, default_value = "jsonl")]
    pub(crate) format: String,
    /// Optional output file path (prints to stdout if omitted).
    #[arg(long)]
    pub(crate) out: Option<PathBuf>,
}

#[derive(Debug, clap::Args)]
pub(crate) struct McpViewArgs {
    /// Audit JSONL file(s) to aggregate (can be specified multiple times).
    #[arg(long)]
    pub(crate) audit_log: Vec<PathBuf>,
    /// Directory of `*.jsonl` audit logs across multiple wrapped MCP servers.
    #[arg(long)]
    pub(crate) audit_dir: Option<PathBuf>,
    /// Optional managed policy directory to display active policy versions.
    #[arg(long)]
    pub(crate) policy_dir: Option<PathBuf>,
    /// Optional `mcp-serve` `--state-dir` to include parameter guardrail scopes in the unified control plane.
    #[arg(long)]
    pub(crate) state_dir: Option<PathBuf>,
    /// Optional runtime causal trace JSONL file (`AuditEvent::TraceSpan`) for autonomous task timelines.
    #[arg(long)]
    pub(crate) trace_log: Option<PathBuf>,
    /// Maximum number of recent tool calls included in the unified view.
    #[arg(long, default_value_t = 50)]
    pub(crate) recent_limit: usize,
    /// Listen address for the read-only HTTP server (e.g. `127.0.0.1:8787`).
    #[arg(long, default_value = "127.0.0.1:8787")]
    pub(crate) listen: String,
    /// Print the aggregated JSON summary once and exit (without starting HTTP server).
    #[arg(long)]
    pub(crate) once_json: bool,
    /// Optional static HTML summary output path (writes file and exits).
    #[arg(long)]
    pub(crate) html_out: Option<PathBuf>,
}
