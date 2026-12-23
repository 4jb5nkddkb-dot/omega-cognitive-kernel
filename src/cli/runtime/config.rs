use anyhow::{Context, Result};
use omega_cognitive_kernel::runtime::{
    ChatRole, MarkdownMemoryStore, McpServerPolicy, McpServerTransport, McpToolAggregator,
    McpTransport, MemoryProvider, ModelProvider, ModelRequest, ModelResponse,
    OpenAiCompatibleConfig, StepBudget, ToolCallRequest, ToolSpec, DEFAULT_APPROVAL_TTL_SECS,
    DEFAULT_FS_DEBOUNCE_MS, DEFAULT_MAX_REFLECTION_RETRIES, DEFAULT_MAX_WEBHOOK_BODY_BYTES,
};
use omega_cognitive_kernel::safety::Vault;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Declarative MCP server entry in a daemon TOML/JSON configuration file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DaemonMcpServerSpec {
    pub(crate) policy: McpServerPolicy,
    pub(crate) transport: McpServerTransport,
}

/// Declarative cron sensor entry in `daemon.toml` / JSON.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DaemonCronSpec {
    pub(crate) topic: String,
    pub(crate) expression: String,
}

fn default_debounce_ms() -> u64 {
    DEFAULT_FS_DEBOUNCE_MS
}

fn default_max_webhook_body_bytes() -> usize {
    DEFAULT_MAX_WEBHOOK_BODY_BYTES
}

/// Declarative debounced file-watch sensor entry in `daemon.toml` / JSON.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DaemonFileWatchSpec {
    pub(crate) topic: String,
    pub(crate) allowed_roots: Vec<PathBuf>,
    #[serde(default = "default_debounce_ms")]
    pub(crate) debounce_ms: u64,
}

/// Declarative authenticated HTTP webhook ingress in `daemon.toml` / JSON.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct DaemonWebhookSpec {
    pub(crate) bind_addr: String,
    pub(crate) endpoint: String,
    pub(crate) topic: String,
    pub(crate) api_key: String,
    #[serde(default = "default_max_webhook_body_bytes")]
    pub(crate) max_body_bytes: usize,
}

impl std::fmt::Debug for DaemonWebhookSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonWebhookSpec")
            .field("bind_addr", &self.bind_addr)
            .field("endpoint", &self.endpoint)
            .field("topic", &self.topic)
            .field("api_key", &"<redacted>")
            .field("max_body_bytes", &self.max_body_bytes)
            .finish()
    }
}

/// Nested `[budget]` table supported by `omega-runtime.toml` scaffolds.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct DaemonBudgetConfig {
    #[serde(default)]
    pub(crate) max_steps: Option<u32>,
    #[serde(default)]
    pub(crate) max_tokens: Option<u64>,
    #[serde(default)]
    pub(crate) wall_clock_timeout_ms: Option<u64>,
}

/// Optional configuration file loaded by `omega-kernel daemon --daemon-config`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct DaemonConfigFile {
    #[serde(default)]
    pub(crate) state_dir: Option<PathBuf>,
    #[serde(default)]
    pub(crate) heartbeat_interval_secs: Option<u64>,
    #[serde(default)]
    pub(crate) max_steps: Option<u32>,
    #[serde(default)]
    pub(crate) max_tokens: Option<u64>,
    #[serde(default)]
    pub(crate) wall_clock_timeout_ms: Option<u64>,
    #[serde(default)]
    pub(crate) budget: Option<DaemonBudgetConfig>,
    #[serde(default)]
    pub(crate) encrypt_state: Option<bool>,
    #[serde(default)]
    pub(crate) system_prompt: Option<String>,
    #[serde(default)]
    pub(crate) model: Option<OpenAiCompatibleConfig>,
    #[serde(default)]
    pub(crate) mcp_servers: Vec<DaemonMcpServerSpec>,
    #[serde(default)]
    pub(crate) tools: Vec<ToolSpec>,
    #[serde(default)]
    pub(crate) cron_sensors: Vec<DaemonCronSpec>,
    #[serde(default)]
    pub(crate) file_watch_sensors: Vec<DaemonFileWatchSpec>,
    #[serde(default)]
    pub(crate) webhook: Option<DaemonWebhookSpec>,
    #[serde(default)]
    pub(crate) approval_ttl_secs: Option<u64>,
    #[serde(default)]
    pub(crate) reflection_max_retries: Option<u32>,
    #[serde(default)]
    pub(crate) enable_memory: Option<bool>,
    #[serde(default)]
    pub(crate) enable_trace_log: Option<bool>,
    #[serde(default)]
    pub(crate) emit_heartbeat_tasks: Option<bool>,
}

/// Persisted snapshot written to `<state_dir>/runtime_status.json` for `runtime status` & `top`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct RuntimeStatusSnapshot {
    pub(crate) pid: u32,
    pub(crate) state_dir: String,
    pub(crate) provider: String,
    pub(crate) encrypt_state: bool,
    pub(crate) heartbeat_interval_secs: u64,
    pub(crate) budget: StepBudget,
    pub(crate) started_at: String,
    pub(crate) last_heartbeat_at: String,
    pub(crate) ticks_completed: u64,
    pub(crate) recovered_interrupted: usize,
    pub(crate) queued_tasks: usize,
    pub(crate) running_tasks: usize,
    pub(crate) waiting_approval_tasks: usize,
    pub(crate) completed_tasks: usize,
    pub(crate) failed_tasks: usize,
    pub(crate) tripped_tasks: usize,
    #[serde(default)]
    pub(crate) inbox_events_consumed: u64,
    #[serde(default)]
    pub(crate) sensor_events_emitted: u64,
    #[serde(default)]
    pub(crate) approvals_resumed: u64,
    #[serde(default)]
    pub(crate) approvals_rejected: u64,
}

/// CLI options for `omega-kernel daemon`.
#[derive(Debug, Clone)]
pub(crate) struct DaemonArgs {
    pub(crate) daemon_config: Option<PathBuf>,
    pub(crate) state_dir: PathBuf,
    pub(crate) heartbeat_secs: u64,
    pub(crate) max_steps: u32,
    pub(crate) max_tokens: u64,
    pub(crate) timeout_ms: u64,
    pub(crate) encrypt_state: bool,
    pub(crate) once: bool,
    pub(crate) max_ticks: Option<u64>,
}

/// Resolved runtime loop options shared by `run_daemon` and tests.
#[derive(Debug, Clone)]
pub(crate) struct DaemonLoopOptions {
    pub(crate) system_prompt: String,
    pub(crate) heartbeat_secs: u64,
    pub(crate) target_ticks: Option<u64>,
    pub(crate) emit_heartbeat_tasks: bool,
    pub(crate) approval_ttl_secs: u64,
    pub(crate) reflection_max_retries: u32,
    pub(crate) enable_memory: bool,
    pub(crate) enable_trace_log: bool,
    pub(crate) available_tools: Vec<ToolSpec>,
    pub(crate) cron_sensors: Vec<DaemonCronSpec>,
    pub(crate) file_watch_sensors: Vec<DaemonFileWatchSpec>,
    pub(crate) webhook: Option<DaemonWebhookSpec>,
}

impl Default for DaemonLoopOptions {
    fn default() -> Self {
        Self {
            system_prompt: "You are Omega Agent Runtime. Operate strictly within policy.".into(),
            heartbeat_secs: 1,
            target_ticks: Some(1),
            emit_heartbeat_tasks: true,
            approval_ttl_secs: DEFAULT_APPROVAL_TTL_SECS,
            reflection_max_retries: DEFAULT_MAX_REFLECTION_RETRIES,
            enable_memory: true,
            enable_trace_log: true,
            available_tools: Vec::new(),
            cron_sensors: Vec::new(),
            file_watch_sensors: Vec::new(),
            webhook: None,
        }
    }
}

/// Fallback provider used when no external LLM endpoint is configured (safe local heartbeat mode).
pub(super) struct DryRunProvider;

fn parse_dry_run_tool_call(request: &ModelRequest) -> Option<ToolCallRequest> {
    if request.messages.iter().any(|m| m.role == ChatRole::Tool) {
        return None;
    }
    let user_msg = request
        .messages
        .iter()
        .rev()
        .find(|m| m.role == ChatRole::User)?;
    let (_, raw_payload) = user_msg.content.split_once("\nPayload: ")?;
    let payload: serde_json::Value = serde_json::from_str(raw_payload.trim()).ok()?;
    let spec = payload.get("dry_run_tool_call")?;
    let raw_tool = spec
        .get("tool")
        .or_else(|| spec.get("name"))?
        .as_str()?
        .trim();
    if raw_tool.is_empty() {
        return None;
    }
    let server = spec
        .get("server")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            raw_tool
                .split_once('.')
                .map(|(srv, _)| srv.to_string())
                .unwrap_or_else(|| "probe".to_string())
        });
    let tool = raw_tool
        .split_once('.')
        .map(|(_, t)| t.to_string())
        .unwrap_or_else(|| raw_tool.to_string());
    let arguments = spec.get("arguments").cloned().unwrap_or_else(|| json!({}));
    Some(ToolCallRequest {
        call_id: format!("dryrun_{}", omega_cognitive_kernel::new_uuid()),
        server,
        tool,
        arguments,
    })
}

impl ModelProvider for DryRunProvider {
    fn provider_name(&self) -> &str {
        "dry-run-local"
    }

    fn complete(&self, request: &ModelRequest) -> omega_cognitive_kernel::Result<ModelResponse> {
        if let Some(tool_call) = parse_dry_run_tool_call(request) {
            return Ok(ModelResponse {
                content: None,
                tool_calls: vec![tool_call],
                tokens_used: 1,
            });
        }
        let last_msg = request
            .messages
            .last()
            .map(|m| m.content.as_str())
            .unwrap_or("heartbeat");
        Ok(ModelResponse {
            content: Some(format!("dry-run acknowledged: {last_msg}")),
            tool_calls: Vec::new(),
            tokens_used: 1,
        })
    }
}

pub(super) fn expand_tilde_path(path: PathBuf) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path;
    };
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    let Some(home_dir) = home else {
        return path;
    };
    if raw == "~" {
        return PathBuf::from(home_dir);
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        return PathBuf::from(home_dir).join(rest);
    }
    path
}

pub(super) fn load_daemon_config(path: &Path) -> Result<DaemonConfigFile> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read daemon config {}", path.display()))?;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ext == "json" {
        serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse JSON daemon config {}", path.display()))
    } else {
        #[cfg(feature = "toml")]
        {
            toml::from_str(&raw)
                .with_context(|| format!("failed to parse TOML daemon config {}", path.display()))
        }
        #[cfg(not(feature = "toml"))]
        {
            serde_json::from_str(&raw).with_context(|| {
                format!(
                    "failed to parse daemon config {} (build with `toml` feature for TOML files)",
                    path.display()
                )
            })
        }
    }
}

pub(super) fn build_aggregator(
    state_dir: &Path,
    servers: &[DaemonMcpServerSpec],
) -> Result<Arc<McpToolAggregator>> {
    let audit_log = state_dir.join("mcp_audit.jsonl");
    let agg = Arc::new(McpToolAggregator::new(Some(audit_log)));
    for spec in servers {
        let transport: Arc<dyn McpTransport> = match &spec.transport {
            McpServerTransport::Stdio { command, args } => {
                #[cfg(any(unix, windows))]
                {
                    Arc::new(omega_cognitive_kernel::runtime::StdioMcpTransport::new(
                        command.clone(),
                        args.clone(),
                    ))
                }
                #[cfg(not(any(unix, windows)))]
                {
                    let _ = (command, args);
                    anyhow::bail!("stdio MCP transport is only supported on Unix/Windows");
                }
            }
            McpServerTransport::StreamableHttp { url, authorization } => {
                #[cfg(feature = "ureq")]
                {
                    Arc::new(omega_cognitive_kernel::runtime::HttpMcpTransport::new(
                        url.clone(),
                        authorization.clone(),
                        30,
                    ))
                }
                #[cfg(not(feature = "ureq"))]
                {
                    let _ = (url, authorization);
                    anyhow::bail!(
                        "Streamable HTTP MCP transport requires building with `--features ureq`"
                    );
                }
            }
        };
        agg.register_server(spec.policy.clone(), transport)?;
    }
    Ok(agg)
}

pub(super) fn write_atomic_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .with_context(|| format!("failed to create dir {}", parent.display()))?;
    let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("state");
    let tmp_path = parent.join(format!(
        ".{file_name}.tmp.{}",
        omega_cognitive_kernel::new_uuid()
    ));

    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp_path)
        .with_context(|| format!("failed to create temp file {}", tmp_path.display()))?;
    if let Err(err) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err).with_context(|| format!("failed to write {}", tmp_path.display()));
    }
    drop(file);
    std::fs::rename(&tmp_path, path)
        .with_context(|| format!("failed to atomically replace {}", path.display()))?;
    Ok(())
}

pub(super) fn resolve_state_vault(encrypt_state: bool) -> Result<Option<Vault>> {
    if !encrypt_state {
        return Ok(None);
    }
    let key = std::env::var("OMEGA_STATE_KEY").unwrap_or_default();
    if key.trim().is_empty() {
        anyhow::bail!(
            "--encrypt-state / encrypt_state=true requires a non-empty OMEGA_STATE_KEY environment variable (fail-closed)"
        );
    }
    let vault = Vault::from_secret(&key, b"omega-agent-runtime-v1", 10_000)
        .context("failed to initialize Vault from OMEGA_STATE_KEY")?;
    Ok(Some(vault))
}

pub(super) fn build_memory_provider(
    state_dir: &Path,
    vault: Option<Vault>,
) -> Result<Arc<dyn MemoryProvider>> {
    let mem_dir = state_dir.join("memory");
    if let Some(v) = vault {
        let md_store = MarkdownMemoryStore::open_encrypted(&mem_dir, v)?;
        return Ok(Arc::new(md_store));
    }
    let md_store = MarkdownMemoryStore::open(&mem_dir)?;
    #[cfg(feature = "sqlite")]
    {
        let db_path = mem_dir.join("memory.sqlite");
        let sqlite = omega_cognitive_kernel::runtime::SqliteMemoryStore::open(&db_path)?
            .with_markdown_mirror(md_store);
        Ok(Arc::new(sqlite))
    }
    #[cfg(not(feature = "sqlite"))]
    {
        Ok(Arc::new(md_store))
    }
}

pub(super) fn resolve_model_api_key_with<F>(
    cfg: &mut omega_cognitive_kernel::runtime::OpenAiCompatibleConfig,
    lookup: F,
) where
    F: Fn(&str) -> Option<String>,
{
    if cfg.api_key.as_deref().is_some_and(|k| !k.trim().is_empty()) {
        return;
    }
    for var in ["OMEGA_MODEL_API_KEY", "OPENAI_API_KEY"] {
        if let Some(val) = lookup(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                cfg.api_key = Some(trimmed.to_string());
                return;
            }
        }
    }
    cfg.api_key = None;
}

pub(super) fn merge_available_tools(
    discovered: Vec<ToolSpec>,
    explicit: Vec<ToolSpec>,
) -> Vec<ToolSpec> {
    let mut merged = explicit;
    for tool in discovered {
        let already_defined = merged
            .iter()
            .any(|existing| existing.server == tool.server && existing.name == tool.name);
        if !already_defined {
            merged.push(tool);
        }
    }
    merged
}
