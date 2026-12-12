//! CLI implementation for `omega-kernel daemon` and `omega-kernel runtime status`.
//!
//! Wires the full autonomous Omega Agent Runtime event/sensor/approval closed loop:
//! - Offset-tracked durable consumption of `<state_dir>/events_inbox.jsonl`
//!   (interoperable with Python `RuntimeController.inject_event`).
//! - Native `CronSensor`, debounced `FileWatchSensor`, and authenticated `WebhookSensor`.
//! - Persistent `ApprovalStore` (TTL expiry sweep + automatic `WaitingApproval` resume/reject).
//! - Long-term `MemoryProvider` (`SqliteMemoryStore` + Markdown mirror or `MarkdownMemoryStore`),
//!   full-chain causal `TraceLog`, and bounded reflection retries (`ReflectionPolicy`).

use anyhow::{Context, Result};
use omega_cognitive_kernel::runtime::{
    ApprovalStatus, ApprovalStore, BudgetUsage, ChatRole, CronSensor, FileWatchConfig,
    FileWatchSensor, InMemoryTaskQueue, MarkdownMemoryStore, McpServerPolicy, McpServerTransport,
    McpToolAggregator, McpTransport, MemoryProvider, ModelProvider, ModelRequest, ModelResponse,
    OpenAiCompatibleConfig, PositiveCharter, QueueCounts, ReflectionPolicy, RuntimeConfig,
    SelfModelStore, StepBudget, TaskQueue, TaskRecord, TaskRunner, TaskStatus, ToolCallRequest,
    ToolSpec, TraceLog, TriggerEvent, TriggerSource, WebhookConfig, WebhookSensor,
    DEFAULT_APPROVAL_TTL_SECS, DEFAULT_FS_DEBOUNCE_MS, DEFAULT_MAX_REFLECTION_RETRIES,
    DEFAULT_MAX_STEPS, DEFAULT_MAX_TOKENS, DEFAULT_MAX_WEBHOOK_BODY_BYTES,
    DEFAULT_WALL_CLOCK_TIMEOUT_MS,
};
use omega_cognitive_kernel::safety::Vault;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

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
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DaemonWebhookSpec {
    pub(crate) bind_addr: String,
    pub(crate) endpoint: String,
    pub(crate) topic: String,
    pub(crate) api_key: String,
    #[serde(default = "default_max_webhook_body_bytes")]
    pub(crate) max_body_bytes: usize,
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
struct DryRunProvider;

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

fn expand_tilde_path(path: PathBuf) -> PathBuf {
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

fn load_daemon_config(path: &Path) -> Result<DaemonConfigFile> {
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

fn build_aggregator(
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

fn write_atomic_file(path: &Path, bytes: &[u8]) -> Result<()> {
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

fn resolve_state_vault(encrypt_state: bool) -> Result<Option<Vault>> {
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

fn build_memory_provider(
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

/// Offset-tracked consumer for `<state_dir>/events_inbox.jsonl`.
struct InboxConsumer {
    state_dir: PathBuf,
    inbox_path: PathBuf,
    offset_path: PathBuf,
    offset: u64,
}

impl InboxConsumer {
    fn open(state_dir: &Path) -> Self {
        let inbox_path = state_dir.join("events_inbox.jsonl");
        let offset_path = state_dir.join("events_inbox.offset");
        let offset = std::fs::read_to_string(&offset_path)
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        Self {
            state_dir: state_dir.to_path_buf(),
            inbox_path,
            offset_path,
            offset,
        }
    }

    fn drain_new_events(&mut self) -> Result<Vec<TriggerEvent>> {
        let _inbox_lock = omega_cognitive_kernel::runtime::acquire_inbox_lock(&self.state_dir)?;
        if !self.inbox_path.exists() {
            return Ok(Vec::new());
        }
        let meta = std::fs::metadata(&self.inbox_path)?;
        let file_len = meta.len();
        if file_len < self.offset {
            // File was truncated or rotated; resync from start.
            self.offset = 0;
        }
        const INBOX_ROTATE_THRESHOLD_BYTES: u64 = 1024 * 1024;
        if file_len == self.offset {
            if file_len >= INBOX_ROTATE_THRESHOLD_BYTES {
                let rotated = self.inbox_path.with_extension("jsonl.rotated");
                if std::fs::rename(&self.inbox_path, &rotated).is_ok() {
                    // Drain any bytes appended between stat and rename before removing rotated file.
                    let mut trailing = Vec::new();
                    if let Ok(mut f) = std::fs::File::open(&rotated) {
                        if f.seek(SeekFrom::Start(self.offset)).is_ok() {
                            let mut tail = String::new();
                            if f.read_to_string(&mut tail).is_ok() {
                                for line in tail.lines() {
                                    let trimmed = line.trim();
                                    if !trimmed.is_empty() {
                                        if let Ok(ev) =
                                            serde_json::from_str::<TriggerEvent>(trimmed)
                                        {
                                            trailing.push(ev);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let _ = std::fs::remove_file(&rotated);
                    self.offset = 0;
                    write_atomic_file(&self.offset_path, b"0")?;
                    return Ok(trailing);
                }
            }
            return Ok(Vec::new());
        }

        let mut file = std::fs::File::open(&self.inbox_path)?;
        file.seek(SeekFrom::Start(self.offset))?;
        let mut buf = String::new();
        file.read_to_string(&mut buf)?;

        // Only advance through the last complete newline so partial writes are never lost.
        let Some(last_nl) = buf.rfind('\n') else {
            return Ok(Vec::new());
        };
        let complete = &buf[..=last_nl];
        let mut events = Vec::new();
        for line in complete.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(event) = serde_json::from_str::<TriggerEvent>(trimmed) {
                events.push(event);
            }
        }
        self.offset = self.offset.saturating_add(complete.len() as u64);
        write_atomic_file(&self.offset_path, self.offset.to_string().as_bytes())?;
        Ok(events)
    }
}

/// Polls configured directories using a debounced, path-whitelisted [`FileWatchSensor`].
struct FileWatchPoller {
    sensor: FileWatchSensor,
    roots: Vec<PathBuf>,
    fingerprints: HashMap<PathBuf, (u64, u128)>,
}

impl FileWatchPoller {
    fn new(spec: &DaemonFileWatchSpec) -> Result<Self> {
        let cfg = FileWatchConfig {
            topic: spec.topic.clone(),
            allowed_roots: spec.allowed_roots.clone(),
            debounce_ms: spec.debounce_ms,
        };
        let sensor = FileWatchSensor::new(cfg)?;
        Ok(Self {
            sensor,
            roots: spec.allowed_roots.clone(),
            fingerprints: HashMap::new(),
        })
    }

    fn poll(&mut self) -> Vec<TriggerEvent> {
        const MAX_WATCH_DEPTH: usize = 16;
        let mut events = Vec::new();
        let mut seen_paths = HashSet::new();
        let now = Instant::now();
        for root in &self.roots {
            if !root.exists() {
                continue;
            }
            let mut stack = vec![(root.clone(), 0usize)];
            while let Some((dir, depth)) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    if ft.is_symlink() {
                        continue;
                    }
                    let path = entry.path();
                    if ft.is_dir() {
                        if depth < MAX_WATCH_DEPTH {
                            stack.push((path, depth + 1));
                        }
                        continue;
                    }
                    if !ft.is_file() {
                        continue;
                    }
                    let Ok(meta) = entry.metadata() else {
                        continue;
                    };
                    seen_paths.insert(path.clone());
                    let mtime_ns = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos())
                        .unwrap_or(0);
                    let fp = (meta.len(), mtime_ns);
                    let kind = match self.fingerprints.get(&path) {
                        None => Some("created"),
                        Some(prev) if *prev != fp => Some("modified"),
                        Some(_) => None,
                    };
                    if let Some(change_kind) = kind {
                        self.fingerprints.insert(path.clone(), fp);
                        if let Some(ev) = self.sensor.evaluate_change(&path, change_kind, now) {
                            events.push(ev);
                        }
                    }
                }
            }
        }
        self.fingerprints
            .retain(|path, _| seen_paths.contains(path));
        self.sensor.retain_paths(&seen_paths);
        events
    }
}

/// Non-blocking local HTTP webhook ingress poller backed by [`WebhookSensor`].
struct WebhookPoller {
    sensor: WebhookSensor,
    listener: TcpListener,
}

impl WebhookPoller {
    fn bind(spec: &DaemonWebhookSpec) -> Result<Self> {
        let cfg = WebhookConfig {
            endpoint: spec.endpoint.clone(),
            topic: spec.topic.clone(),
            api_key: spec.api_key.clone(),
            max_body_bytes: spec.max_body_bytes,
        };
        let sensor = WebhookSensor::new(cfg)?;
        let listener = TcpListener::bind(&spec.bind_addr)
            .with_context(|| format!("failed to bind webhook listener on {}", spec.bind_addr))?;
        listener
            .set_nonblocking(true)
            .context("failed to set webhook listener non-blocking")?;
        Ok(Self { sensor, listener })
    }

    fn poll(&self) -> Vec<TriggerEvent> {
        let mut events = Vec::new();
        for _ in 0..32 {
            match self.sensor.accept_one(&self.listener) {
                Ok(outcome) => {
                    if let Some(ev) = outcome.event {
                        events.push(ev);
                    }
                }
                Err(_) => break,
            }
        }
        events
    }
}

/// Sweep expired TTL approvals and automatically resume approved or fail denied/expired
/// `WaitingApproval` tasks in the queue.
fn reconcile_waiting_approvals<Q: TaskQueue, P: ModelProvider>(
    queue: &Q,
    runner: &TaskRunner<Q, P>,
    approval_store: &ApprovalStore,
) -> Result<(u64, u64)> {
    let _ = approval_store.expire_stale()?;
    let waiting = queue.list_by_status(TaskStatus::WaitingApproval, 128)?;
    if waiting.is_empty() {
        return Ok((0, 0));
    }
    let all_tickets = approval_store.list(None)?;
    let mut resumed = 0u64;
    let mut rejected = 0u64;

    for task in waiting {
        let mut has_approved = false;
        let mut has_pending = false;
        let mut rejected_reason: Option<&'static str> = None;

        for ticket in all_tickets.iter().filter(|t| t.task_id == task.task_id) {
            match ticket.status {
                ApprovalStatus::Approved if !ticket.consumed => {
                    has_approved = true;
                }
                ApprovalStatus::Pending => {
                    has_pending = true;
                }
                ApprovalStatus::Denied => {
                    rejected_reason = Some("approval ticket denied by operator");
                }
                ApprovalStatus::Expired => {
                    if rejected_reason.is_none() {
                        rejected_reason = Some("approval ticket expired (TTL exceeded)");
                    }
                }
                ApprovalStatus::Approved => {}
            }
        }

        if has_approved {
            if runner.resume_waiting_task(task.task_id)?.is_some() {
                resumed = resumed.saturating_add(1);
            }
        } else if !has_pending {
            if let Some(reason) = rejected_reason {
                queue.update_status(
                    task.task_id,
                    TaskStatus::Failed,
                    task.usage,
                    Some(reason.to_string()),
                )?;
                let _ = queue.save_resume_checkpoint(task.task_id, None);
                rejected = rejected.saturating_add(1);
            }
        }
    }
    Ok((resumed, rejected))
}

fn write_status_snapshot(state_dir: &Path, snapshot: &RuntimeStatusSnapshot) -> Result<()> {
    let status_path = state_dir.join("runtime_status.json");
    let json = serde_json::to_string_pretty(snapshot)?;
    write_atomic_file(&status_path, json.as_bytes())
}

pub(crate) fn run_loop_with_queue<Q: TaskQueue>(
    queue: Arc<Q>,
    provider: Arc<dyn ModelProvider>,
    aggregator: Arc<McpToolAggregator>,
    config: &RuntimeConfig,
    opts: &DaemonLoopOptions,
) -> Result<RuntimeStatusSnapshot> {
    let _daemon_lock = omega_cognitive_kernel::runtime::try_acquire_daemon_lock(&config.state_dir)?;
    let recovered = queue.recover_interrupted()?;
    let started_at = omega_cognitive_kernel::now_utc_string();
    let provider_name = provider.provider_name().to_string();

    struct DynProvider(Arc<dyn ModelProvider>);
    impl ModelProvider for DynProvider {
        fn provider_name(&self) -> &str {
            self.0.provider_name()
        }
        fn complete(
            &self,
            request: &ModelRequest,
        ) -> omega_cognitive_kernel::Result<ModelResponse> {
            self.0.complete(request)
        }
    }

    let state_vault = resolve_state_vault(config.encrypt_state)?;
    let approval_store = Arc::new(ApprovalStore::open(
        config.state_dir.join("approvals.json"),
    )?);
    let self_model_store = Arc::new(SelfModelStore::new(
        config.state_dir.join("self_model.json"),
    ));
    let mut runner = TaskRunner::new(
        Arc::clone(&queue),
        Arc::new(DynProvider(provider)),
        aggregator,
        opts.system_prompt.clone(),
        opts.available_tools.clone(),
    )
    .with_approval_store(Arc::clone(&approval_store))
    .with_approval_ttl_secs(opts.approval_ttl_secs)
    .with_reflection_policy(ReflectionPolicy::with_max_retries(
        opts.reflection_max_retries,
    ))
    .with_positive_charter(PositiveCharter::default())
    .with_self_model_store(Arc::clone(&self_model_store));

    let trace_log = if opts.enable_trace_log {
        let log = Arc::new(TraceLog::new(config.state_dir.join("runtime-trace.jsonl")));
        runner = runner.with_trace_log(Arc::clone(&log));
        Some(log)
    } else {
        None
    };
    let memory_handle = if opts.enable_memory {
        let memory = build_memory_provider(&config.state_dir, state_vault)?;
        runner = runner.with_memory_provider(Arc::clone(&memory));
        Some(memory)
    } else {
        None
    };

    let mut inbox = InboxConsumer::open(&config.state_dir);
    let cron_sensors: Vec<CronSensor> = opts
        .cron_sensors
        .iter()
        .map(|spec| CronSensor::new(spec.topic.clone(), &spec.expression))
        .collect::<omega_cognitive_kernel::Result<Vec<_>>>()?;
    let mut file_pollers: Vec<FileWatchPoller> = opts
        .file_watch_sensors
        .iter()
        .map(FileWatchPoller::new)
        .collect::<Result<Vec<_>>>()?;
    let webhook_poller = match &opts.webhook {
        Some(spec) => Some(WebhookPoller::bind(spec)?),
        None => None,
    };

    let mut ticks_completed = 0u64;
    let mut inbox_events_consumed = 0u64;
    let mut sensor_events_emitted = 0u64;
    let mut approvals_resumed = 0u64;
    let mut approvals_rejected = 0u64;

    loop {
        ticks_completed += 1;

        // 1. Reconcile HITL approvals (expire stale, resume approved, fail denied/expired).
        let (resumed, rejected) = reconcile_waiting_approvals(&*queue, &runner, &approval_store)?;
        approvals_resumed = approvals_resumed.saturating_add(resumed);
        approvals_rejected = approvals_rejected.saturating_add(rejected);

        // 2. Drain durable events_inbox.jsonl (e.g., Python RuntimeController.inject_event).
        for event in inbox.drain_new_events()? {
            let task = TaskRecord::from_event(&event, config.default_budget, 10);
            queue.enqueue(task)?;
            inbox_events_consumed = inbox_events_consumed.saturating_add(1);
        }

        // 3. Poll native sensors (Cron, FileWatch, Webhook).
        let now = omega_cognitive_kernel::now_utc();
        for sensor in &cron_sensors {
            if let Some(event) = sensor.poll(now) {
                let task = TaskRecord::from_event(&event, config.default_budget, 5);
                queue.enqueue(task)?;
                sensor_events_emitted = sensor_events_emitted.saturating_add(1);
                sensor.mark_finished();
            }
        }
        for poller in &mut file_pollers {
            for event in poller.poll() {
                let task = TaskRecord::from_event(&event, config.default_budget, 5);
                queue.enqueue(task)?;
                sensor_events_emitted = sensor_events_emitted.saturating_add(1);
            }
        }
        if let Some(wh) = &webhook_poller {
            for event in wh.poll() {
                let task = TaskRecord::from_event(&event, config.default_budget, 8);
                queue.enqueue(task)?;
                sensor_events_emitted = sensor_events_emitted.saturating_add(1);
            }
        }

        // 4. Emit periodic heartbeat task (when enabled).
        if opts.emit_heartbeat_tasks {
            let event = TriggerEvent::new(
                "heartbeat.tick",
                TriggerSource::Heartbeat,
                json!({ "tick": ticks_completed }),
            );
            let task = TaskRecord::from_event(&event, config.default_budget, 0);
            queue.enqueue(task)?;
        }

        // 5. Execute all currently queued tasks under budget, risk, HITL & reflection guardrails.
        while let Some(_report) = runner.run_next()? {}

        let snapshot = RuntimeStatusSnapshot {
            pid: std::process::id(),
            state_dir: config.state_dir.display().to_string(),
            provider: provider_name.clone(),
            encrypt_state: config.encrypt_state,
            heartbeat_interval_secs: opts.heartbeat_secs,
            budget: config.default_budget,
            started_at: started_at.clone(),
            last_heartbeat_at: omega_cognitive_kernel::now_utc_string(),
            ticks_completed,
            recovered_interrupted: recovered,
            queued_tasks: queue.count_by_status(TaskStatus::Queued)?,
            running_tasks: queue.count_by_status(TaskStatus::Running)?,
            waiting_approval_tasks: queue.count_by_status(TaskStatus::WaitingApproval)?,
            completed_tasks: queue.count_by_status(TaskStatus::Completed)?,
            failed_tasks: queue.count_by_status(TaskStatus::Failed)?,
            tripped_tasks: queue.count_by_status(TaskStatus::Tripped)?,
            inbox_events_consumed,
            sensor_events_emitted,
            approvals_resumed,
            approvals_rejected,
        };
        let _ = self_model_store.refresh_and_save(
            trace_log.as_deref(),
            Some(&*approval_store),
            QueueCounts {
                queued: snapshot.queued_tasks,
                running: snapshot.running_tasks,
                waiting_approval: snapshot.waiting_approval_tasks,
                completed: snapshot.completed_tasks,
                failed: snapshot.failed_tasks,
                tripped: snapshot.tripped_tasks,
            },
        );
        if ticks_completed.is_multiple_of(100) {
            const DEFAULT_RETAIN_TERMINAL_TASKS: usize = 2_000;
            const DEFAULT_RETAIN_TERMINAL_APPROVALS: usize = 1_000;
            if let Some(mem) = &memory_handle {
                let _ = mem.consolidate(0.99, 0.05);
            }
            let _ = queue.prune_terminal_tasks(DEFAULT_RETAIN_TERMINAL_TASKS);
            let _ = approval_store.prune_terminal_tickets(DEFAULT_RETAIN_TERMINAL_APPROVALS);
        }
        write_status_snapshot(&config.state_dir, &snapshot)?;

        let stop_sentinel = config.state_dir.join("daemon.stop");
        if stop_sentinel.exists() {
            let _ = std::fs::remove_file(&stop_sentinel);
            return Ok(snapshot);
        }
        if let Some(limit) = opts.target_ticks {
            if ticks_completed >= limit {
                return Ok(snapshot);
            }
        }
        // Sleep in 200ms slices so a cooperative `daemon.stop` sentinel exits promptly.
        let total_sleep_ms = opts.heartbeat_secs.max(1).saturating_mul(1_000);
        let mut slept_ms = 0u64;
        while slept_ms < total_sleep_ms {
            if stop_sentinel.exists() {
                let _ = std::fs::remove_file(&stop_sentinel);
                return Ok(snapshot);
            }
            let chunk = (total_sleep_ms - slept_ms).min(200);
            std::thread::sleep(Duration::from_millis(chunk));
            slept_ms = slept_ms.saturating_add(chunk);
        }
    }
}

/// Start the autonomous agent runtime daemon loop.
fn resolve_model_api_key_with<F>(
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

fn merge_available_tools(discovered: Vec<ToolSpec>, explicit: Vec<ToolSpec>) -> Vec<ToolSpec> {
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

pub(crate) fn run_daemon(args: &DaemonArgs) -> Result<RuntimeStatusSnapshot> {
    let file_cfg = match &args.daemon_config {
        Some(path) => load_daemon_config(path)?,
        None => DaemonConfigFile::default(),
    };

    let state_dir = expand_tilde_path(
        file_cfg
            .state_dir
            .clone()
            .unwrap_or_else(|| args.state_dir.clone()),
    );
    let heartbeat_secs = file_cfg
        .heartbeat_interval_secs
        .unwrap_or(args.heartbeat_secs)
        .max(1);
    let nested_budget = file_cfg.budget.as_ref();
    let budget = StepBudget {
        max_steps: file_cfg
            .max_steps
            .or_else(|| nested_budget.and_then(|b| b.max_steps))
            .unwrap_or(args.max_steps),
        max_tokens: file_cfg
            .max_tokens
            .or_else(|| nested_budget.and_then(|b| b.max_tokens))
            .unwrap_or(args.max_tokens),
        wall_clock_timeout_ms: file_cfg
            .wall_clock_timeout_ms
            .or_else(|| nested_budget.and_then(|b| b.wall_clock_timeout_ms))
            .unwrap_or(args.timeout_ms),
    };
    let runtime_cfg = RuntimeConfig {
        state_dir: state_dir.clone(),
        default_budget: budget,
        encrypt_state: file_cfg.encrypt_state.unwrap_or(args.encrypt_state),
        ..Default::default()
    };
    runtime_cfg.validate()?;

    std::fs::create_dir_all(&state_dir)
        .with_context(|| format!("failed to create state dir {}", state_dir.display()))?;

    let aggregator = build_aggregator(&state_dir, &file_cfg.mcp_servers)?;
    let provider: Arc<dyn ModelProvider> = match file_cfg.model {
        Some(mut model_cfg) => {
            resolve_model_api_key_with(&mut model_cfg, |k| std::env::var(k).ok());
            #[cfg(feature = "ureq")]
            {
                Arc::new(omega_cognitive_kernel::runtime::OpenAiCompatibleProvider::new(model_cfg)?)
            }
            #[cfg(not(feature = "ureq"))]
            {
                let _ = model_cfg;
                anyhow::bail!("OpenAI-compatible model provider requires `--features ureq`");
            }
        }
        None => Arc::new(DryRunProvider),
    };

    let opts = DaemonLoopOptions {
        system_prompt: file_cfg.system_prompt.unwrap_or_else(|| {
            "You are Omega Agent Runtime. Operate strictly within policy.".into()
        }),
        heartbeat_secs,
        target_ticks: if args.once { Some(1) } else { args.max_ticks },
        emit_heartbeat_tasks: file_cfg.emit_heartbeat_tasks.unwrap_or(true),
        approval_ttl_secs: file_cfg
            .approval_ttl_secs
            .unwrap_or(DEFAULT_APPROVAL_TTL_SECS),
        reflection_max_retries: file_cfg
            .reflection_max_retries
            .unwrap_or(DEFAULT_MAX_REFLECTION_RETRIES),
        enable_memory: file_cfg.enable_memory.unwrap_or(true),
        enable_trace_log: file_cfg.enable_trace_log.unwrap_or(true),
        available_tools: merge_available_tools(aggregator.discover_tools(), file_cfg.tools),
        cron_sensors: file_cfg.cron_sensors,
        file_watch_sensors: file_cfg.file_watch_sensors,
        webhook: file_cfg.webhook,
    };

    #[cfg(feature = "sqlite")]
    {
        let queue_path = state_dir.join("runtime_tasks.sqlite");
        let queue = Arc::new(omega_cognitive_kernel::runtime::SqliteTaskQueue::open(
            &queue_path,
        )?);
        run_loop_with_queue(queue, provider, aggregator, &runtime_cfg, &opts)
    }

    #[cfg(not(feature = "sqlite"))]
    {
        let queue = Arc::new(InMemoryTaskQueue::new());
        run_loop_with_queue(queue, provider, aggregator, &runtime_cfg, &opts)
    }
}

/// Inspect the persisted status snapshot of an `omega-kernel daemon` state directory.
pub(crate) fn load_runtime_status(state_dir: &Path) -> Result<RuntimeStatusSnapshot> {
    let status_path = state_dir.join("runtime_status.json");
    let raw = std::fs::read_to_string(&status_path).with_context(|| {
        format!(
            "no runtime status found at {} (start `omega-kernel daemon` first)",
            status_path.display()
        )
    })?;
    let snapshot: RuntimeStatusSnapshot = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse {}", status_path.display()))?;
    Ok(snapshot)
}

/// Print runtime status in either JSON or human-readable format.
pub(crate) fn print_runtime_status(state_dir: &Path, json: bool) -> Result<()> {
    let snapshot = load_runtime_status(state_dir)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&snapshot)?);
    } else {
        println!("Omega Agent Runtime Status");
        println!("  State Dir:      {}", snapshot.state_dir);
        println!("  PID:            {}", snapshot.pid);
        println!("  Provider:       {}", snapshot.provider);
        println!("  Encrypt State:  {}", snapshot.encrypt_state);
        println!("  Heartbeat:      {}s", snapshot.heartbeat_interval_secs);
        println!("  Ticks:          {}", snapshot.ticks_completed);
        println!("  Last Heartbeat: {}", snapshot.last_heartbeat_at);
        println!(
            "  Tasks:          queued={} running={} waiting_approval={} completed={} failed={} tripped={}",
            snapshot.queued_tasks,
            snapshot.running_tasks,
            snapshot.waiting_approval_tasks,
            snapshot.completed_tasks,
            snapshot.failed_tasks,
            snapshot.tripped_tasks
        );
        println!(
            "  Closed Loop:    inbox_consumed={} sensor_events={} approvals_resumed={} approvals_rejected={}",
            snapshot.inbox_events_consumed,
            snapshot.sensor_events_emitted,
            snapshot.approvals_resumed,
            snapshot.approvals_rejected
        );
        println!(
            "  Budget:         max_steps={} max_tokens={} timeout_ms={}",
            snapshot.budget.max_steps,
            snapshot.budget.max_tokens,
            snapshot.budget.wall_clock_timeout_ms
        );
    }
    Ok(())
}

/// Helper keeping unused imports suppressed when `sqlite` feature is enabled.
#[allow(dead_code)]
fn _budget_usage_marker() -> BudgetUsage {
    let _ = (
        DEFAULT_MAX_STEPS,
        DEFAULT_MAX_TOKENS,
        DEFAULT_WALL_CLOCK_TIMEOUT_MS,
        InMemoryTaskQueue::new,
    );
    BudgetUsage::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use omega_cognitive_kernel::runtime::{ToolCallRequest, ToolRiskMatrix, ToolRiskTier};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn daemon_once_persists_status_and_loads_cleanly() {
        let dir = std::env::temp_dir().join(format!(
            "omega_daemon_cli_test_{}",
            omega_cognitive_kernel::new_uuid()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        let args = DaemonArgs {
            daemon_config: None,
            state_dir: dir.clone(),
            heartbeat_secs: 1,
            max_steps: 4,
            max_tokens: 4_000,
            timeout_ms: 10_000,
            encrypt_state: false,
            once: true,
            max_ticks: None,
        };
        let snapshot = run_daemon(&args).expect("daemon once succeeds");
        assert_eq!(snapshot.ticks_completed, 1);
        assert_eq!(snapshot.completed_tasks, 1);
        assert_eq!(snapshot.tripped_tasks, 0);
        assert_eq!(snapshot.provider, "dry-run-local");

        let loaded = load_runtime_status(&dir).expect("load runtime status");
        assert_eq!(loaded.ticks_completed, 1);
        assert_eq!(loaded.completed_tasks, 1);
        assert!(dir.join("runtime-trace.jsonl").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn daemon_rejects_zero_budget() {
        let dir = std::env::temp_dir().join(format!(
            "omega_daemon_bad_budget_{}",
            omega_cognitive_kernel::new_uuid()
        ));
        let args = DaemonArgs {
            daemon_config: None,
            state_dir: dir,
            heartbeat_secs: 1,
            max_steps: 0,
            max_tokens: 4_000,
            timeout_ms: 10_000,
            encrypt_state: false,
            once: true,
            max_ticks: None,
        };
        assert!(run_daemon(&args).is_err());
    }

    #[test]
    fn daemon_consumes_inbox_events_with_offset_dedup_and_writes_trace() {
        let dir = std::env::temp_dir().join(format!(
            "omega_daemon_inbox_{}",
            omega_cognitive_kernel::new_uuid()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create state dir");

        let e1 = TriggerEvent::new(
            "alerts.cpu",
            TriggerSource::Manual {
                actor: "python-sdk".into(),
            },
            json!({"pct": 95}),
        );
        let e2 = TriggerEvent::new(
            "alerts.disk",
            TriggerSource::Manual {
                actor: "python-sdk".into(),
            },
            json!({"pct": 91}),
        );
        let inbox_content = format!(
            "{}\n{}\n",
            serde_json::to_string(&e1).expect("ser e1"),
            serde_json::to_string(&e2).expect("ser e2")
        );
        std::fs::write(dir.join("events_inbox.jsonl"), inbox_content).expect("write inbox");

        let args = DaemonArgs {
            daemon_config: None,
            state_dir: dir.clone(),
            heartbeat_secs: 1,
            max_steps: 4,
            max_tokens: 4_000,
            timeout_ms: 10_000,
            encrypt_state: false,
            once: true,
            max_ticks: None,
        };
        let snap1 = run_daemon(&args).expect("first daemon run");
        assert_eq!(snap1.inbox_events_consumed, 2);
        assert_eq!(snap1.completed_tasks, 3); // 2 inbox + 1 heartbeat
        assert!(dir.join("events_inbox.offset").exists());

        // Second run must not re-consume the already-offset inbox events.
        let snap2 = run_daemon(&args).expect("second daemon run");
        assert_eq!(snap2.inbox_events_consumed, 0);

        let trace_log = TraceLog::new(dir.join("runtime-trace.jsonl"));
        let timelines = trace_log.list_timelines(32).expect("list timelines");
        assert!(timelines.len() >= 3);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn daemon_polls_cron_and_file_watch_sensors() {
        let dir = std::env::temp_dir().join(format!(
            "omega_daemon_sensors_{}",
            omega_cognitive_kernel::new_uuid()
        ));
        let watch_dir = dir.join("watch_inbox");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&watch_dir).expect("create watch dir");
        std::fs::write(watch_dir.join("report.txt"), "new drop").expect("write watched file");

        let cfg = RuntimeConfig {
            state_dir: dir.clone(),
            default_budget: StepBudget {
                max_steps: 4,
                max_tokens: 4_000,
                wall_clock_timeout_ms: 10_000,
            },
            ..Default::default()
        };
        let opts = DaemonLoopOptions {
            emit_heartbeat_tasks: false,
            cron_sensors: vec![DaemonCronSpec {
                topic: "cron.every_minute".into(),
                expression: "* * * * *".into(),
            }],
            file_watch_sensors: vec![DaemonFileWatchSpec {
                topic: "fs.drop".into(),
                allowed_roots: vec![watch_dir.clone()],
                debounce_ms: 10,
            }],
            ..Default::default()
        };
        let queue = Arc::new(InMemoryTaskQueue::new());
        let agg = Arc::new(McpToolAggregator::new(None));
        let snap = run_loop_with_queue(queue, Arc::new(DryRunProvider), agg, &cfg, &opts)
            .expect("sensor daemon loop");
        assert_eq!(snap.sensor_events_emitted, 2);
        assert_eq!(snap.completed_tasks, 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn daemon_hitl_suspend_approve_resume_and_deny_lifecycle() {
        struct DestructiveOnceProvider;
        impl ModelProvider for DestructiveOnceProvider {
            fn provider_name(&self) -> &str {
                "mock-destructive"
            }
            fn complete(
                &self,
                request: &ModelRequest,
            ) -> omega_cognitive_kernel::Result<ModelResponse> {
                let has_tool_result = request
                    .messages
                    .iter()
                    .any(|m| matches!(m.role, omega_cognitive_kernel::runtime::ChatRole::Tool));
                if has_tool_result {
                    return Ok(ModelResponse {
                        content: Some("destructive cleanup completed".into()),
                        tool_calls: Vec::new(),
                        tokens_used: 5,
                    });
                }
                Ok(ModelResponse {
                    content: None,
                    tool_calls: vec![ToolCallRequest {
                        call_id: "call-rm-1".into(),
                        server: "shell".into(),
                        tool: "rm_rf".into(),
                        arguments: json!({"path": "/tmp/demo"}),
                    }],
                    tokens_used: 5,
                })
            }
        }

        struct CountingTransport(Arc<AtomicUsize>);
        impl McpTransport for CountingTransport {
            fn call_tool(
                &self,
                _server: &str,
                _tool: &str,
                _arguments: &serde_json::Value,
            ) -> omega_cognitive_kernel::Result<serde_json::Value> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"deleted": true}))
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "omega_daemon_hitl_{}",
            omega_cognitive_kernel::new_uuid()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create state dir");

        let exec_count = Arc::new(AtomicUsize::new(0));
        let agg = Arc::new(McpToolAggregator::new(None));
        let mut policy = McpServerPolicy::new("shell");
        let mut matrix = ToolRiskMatrix::strict_default();
        matrix.set_rule("shell/rm_rf", ToolRiskTier::Destructive);
        policy.risk_matrix = Some(matrix);
        agg.register_server(policy, Arc::new(CountingTransport(Arc::clone(&exec_count))))
            .expect("register shell server");

        let queue = Arc::new(InMemoryTaskQueue::new());
        let cfg = RuntimeConfig {
            state_dir: dir.clone(),
            default_budget: StepBudget {
                max_steps: 4,
                max_tokens: 4_000,
                wall_clock_timeout_ms: 10_000,
            },
            ..Default::default()
        };
        let opts = DaemonLoopOptions {
            emit_heartbeat_tasks: false,
            enable_memory: false,
            ..Default::default()
        };

        // Enqueue task 1 (will be approved) and task 2 (will be denied).
        let t1 = TaskRecord::from_event(
            &TriggerEvent::new("ops.cleanup.1", TriggerSource::Heartbeat, json!({})),
            cfg.default_budget,
            10,
        );
        let t2 = TaskRecord::from_event(
            &TriggerEvent::new("ops.cleanup.2", TriggerSource::Heartbeat, json!({})),
            cfg.default_budget,
            5,
        );
        let t1_id = t1.task_id;
        let t2_id = t2.task_id;
        queue.enqueue(t1).expect("enqueue t1");
        queue.enqueue(t2).expect("enqueue t2");

        // Tick 1: both destructive tasks suspend into WaitingApproval; tool not executed.
        let snap1 = run_loop_with_queue(
            Arc::clone(&queue),
            Arc::new(DestructiveOnceProvider),
            Arc::clone(&agg),
            &cfg,
            &opts,
        )
        .expect("tick 1");
        assert_eq!(snap1.waiting_approval_tasks, 2);
        assert_eq!(exec_count.load(Ordering::SeqCst), 0);

        // Operator approves t1 and denies t2 via ApprovalStore.
        let store = ApprovalStore::open(dir.join("approvals.json")).expect("open store");
        let tickets = store
            .list(Some(ApprovalStatus::Pending))
            .expect("list pending");
        assert_eq!(tickets.len(), 2);
        for ticket in tickets {
            if ticket.task_id == t1_id {
                store
                    .approve(ticket.ticket_id, "operator", Some("approved".into()))
                    .expect("approve t1");
            } else if ticket.task_id == t2_id {
                store
                    .deny(ticket.ticket_id, "operator", Some("too risky".into()))
                    .expect("deny t2");
            }
        }

        // Tick 2: daemon automatically resumes t1 (executes once & completes) and fails t2!
        let snap2 = run_loop_with_queue(
            Arc::clone(&queue),
            Arc::new(DestructiveOnceProvider),
            Arc::clone(&agg),
            &cfg,
            &opts,
        )
        .expect("tick 2");
        assert_eq!(snap2.waiting_approval_tasks, 0);
        assert_eq!(snap2.approvals_resumed, 1);
        assert_eq!(snap2.approvals_rejected, 1);
        assert_eq!(snap2.completed_tasks, 1);
        assert_eq!(snap2.failed_tasks, 1);
        assert_eq!(exec_count.load(Ordering::SeqCst), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn daemon_encrypt_state_fails_closed_without_key() {
        let dir = std::env::temp_dir().join(format!(
            "omega_daemon_encrypt_nokey_{}",
            omega_cognitive_kernel::new_uuid()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        if std::env::var("OMEGA_STATE_KEY")
            .map(|v| v.trim().is_empty())
            .unwrap_or(true)
        {
            let args = DaemonArgs {
                daemon_config: None,
                state_dir: dir.clone(),
                heartbeat_secs: 1,
                max_steps: 4,
                max_tokens: 4_000,
                timeout_ms: 10_000,
                encrypt_state: true,
                once: true,
                max_ticks: None,
            };
            assert!(run_daemon(&args).is_err());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_watch_poller_prunes_deleted_files() {
        let dir = std::env::temp_dir().join(format!(
            "omega_watch_prune_{}",
            omega_cognitive_kernel::new_uuid()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create watch dir");
        let f = dir.join("ephemeral.txt");
        std::fs::write(&f, "hello").expect("write file");

        let mut poller = FileWatchPoller::new(&DaemonFileWatchSpec {
            topic: "fs.test".into(),
            allowed_roots: vec![dir.clone()],
            debounce_ms: 10,
        })
        .expect("create poller");
        let events1 = poller.poll();
        assert_eq!(events1.len(), 1);
        assert_eq!(poller.fingerprints.len(), 1);

        std::fs::remove_file(&f).expect("delete file");
        let events2 = poller.poll();
        assert!(events2.is_empty());
        assert_eq!(poller.fingerprints.len(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inbox_consumer_rotates_after_reaching_threshold() {
        let dir = std::env::temp_dir().join(format!(
            "omega_inbox_rotate_{}",
            omega_cognitive_kernel::new_uuid()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let inbox_path = dir.join("events_inbox.jsonl");
        let offset_path = dir.join("events_inbox.offset");

        // Write > 1 MiB of valid TriggerEvent lines.
        let ev = TriggerEvent::new(
            "ops.ping",
            TriggerSource::Heartbeat,
            json!({"pad": "x".repeat(1024)}),
        );
        let line = format!("{}\n", serde_json::to_string(&ev).expect("serialize"));
        let mut buf = Vec::new();
        while buf.len() < 1024 * 1024 + 4096 {
            buf.extend_from_slice(line.as_bytes());
        }
        std::fs::write(&inbox_path, &buf).expect("write large inbox");

        let mut consumer = InboxConsumer::open(&dir);
        let first = consumer.drain_new_events().expect("consume initial batch");
        assert!(!first.is_empty());
        assert_eq!(consumer.offset, buf.len() as u64);

        // Next poll sees file_len == offset >= 1 MiB and rotates cleanly.
        let second = consumer.drain_new_events().expect("rotate on idle");
        assert!(second.is_empty());
        assert_eq!(consumer.offset, 0);
        assert!(!inbox_path.exists());
        assert_eq!(
            std::fs::read_to_string(&offset_path).expect("read offset"),
            "0"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn daemon_lock_prevents_concurrent_instances_on_same_state_dir() {
        let dir = std::env::temp_dir().join(format!(
            "omega_daemon_lock_{}",
            omega_cognitive_kernel::new_uuid()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let _guard = omega_cognitive_kernel::runtime::try_acquire_daemon_lock(&dir)
            .expect("first daemon lock succeeds");
        let err = omega_cognitive_kernel::runtime::try_acquire_daemon_lock(&dir)
            .expect_err("second concurrent daemon must fail closed");
        assert!(err.to_string().contains("already running"));
        drop(_guard);

        let _guard2 = omega_cognitive_kernel::runtime::try_acquire_daemon_lock(&dir)
            .expect("lock can be re-acquired after drop");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn daemon_stops_gracefully_on_stop_sentinel() {
        let dir = std::env::temp_dir().join(format!(
            "omega_daemon_stop_{}",
            omega_cognitive_kernel::new_uuid()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("daemon.stop"), b"stop").expect("write sentinel");

        let cfg = RuntimeConfig {
            state_dir: dir.clone(),
            ..Default::default()
        };
        let opts = DaemonLoopOptions {
            heartbeat_secs: 60,
            target_ticks: None,
            emit_heartbeat_tasks: false,
            enable_memory: false,
            enable_trace_log: false,
            ..Default::default()
        };
        let queue = Arc::new(InMemoryTaskQueue::new());
        let agg = Arc::new(McpToolAggregator::new(None));
        let snap = run_loop_with_queue(queue, Arc::new(DryRunProvider), agg, &cfg, &opts)
            .expect("graceful stop");
        assert_eq!(snap.ticks_completed, 1);
        assert!(!dir.join("daemon.stop").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dry_run_provider_emits_explicit_tool_probe_once_then_acknowledges() {
        use omega_cognitive_kernel::runtime::ChatMessage;
        let first_req = ModelRequest {
            model: None,
            messages: vec![ChatMessage::user(
                r#"Topic: probe.test
Payload: {"dry_run_tool_call":{"server":"probe","tool":"run","arguments":{"fail":true}}}"#,
            )],
            tools: Vec::new(),
            temperature: Some(0.0),
        };
        let first_resp = DryRunProvider.complete(&first_req).expect("first turn");
        assert_eq!(first_resp.tool_calls.len(), 1);
        assert_eq!(first_resp.tool_calls[0].server, "probe");
        assert_eq!(first_resp.tool_calls[0].tool, "run");
        assert_eq!(first_resp.tool_calls[0].arguments["fail"], true);

        let second_req = ModelRequest {
            model: None,
            messages: vec![
                first_req.messages[0].clone(),
                ChatMessage::tool_result(first_resp.tool_calls[0].call_id.clone(), "tool error"),
            ],
            tools: Vec::new(),
            temperature: Some(0.0),
        };
        let second_resp = DryRunProvider.complete(&second_req).expect("second turn");
        assert!(second_resp.tool_calls.is_empty());
        assert!(second_resp
            .content
            .as_deref()
            .unwrap_or_default()
            .contains("dry-run acknowledged"));
    }

    #[test]
    fn daemon_config_parses_nested_budget_table_and_expands_tilde_state_dir() {
        let raw_json = r#"{
            "state_dir": "~/.omega-runtime",
            "heartbeat_interval_secs": 60,
            "budget": {
                "max_steps": 12,
                "max_tokens": 32000,
                "wall_clock_timeout_ms": 120000
            }
        }"#;
        let cfg: DaemonConfigFile =
            serde_json::from_str(raw_json).expect("parse nested budget json");
        let budget = cfg.budget.expect("nested budget");
        assert_eq!(budget.max_steps, Some(12));
        assert_eq!(budget.max_tokens, Some(32000));
        assert_eq!(budget.wall_clock_timeout_ms, Some(120000));

        #[cfg(feature = "toml")]
        {
            let raw_toml = r#"
state_dir = "~/.omega-runtime"
heartbeat_interval_secs = 60

[budget]
max_steps = 12
max_tokens = 32000
wall_clock_timeout_ms = 120000
"#;
            let toml_cfg: DaemonConfigFile =
                toml::from_str(raw_toml).expect("parse nested budget toml");
            let toml_budget = toml_cfg.budget.expect("nested budget toml");
            assert_eq!(toml_budget.max_steps, Some(12));
            assert_eq!(toml_budget.max_tokens, Some(32000));
            assert_eq!(toml_budget.wall_clock_timeout_ms, Some(120000));
        }

        let expanded = expand_tilde_path(cfg.state_dir.expect("state_dir"));
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            assert_eq!(expanded, PathBuf::from(home).join(".omega-runtime"));
        }
    }

    #[test]
    fn model_config_falls_back_to_env_api_key_when_omitted() {
        use omega_cognitive_kernel::runtime::OpenAiCompatibleConfig;

        let mut explicit = OpenAiCompatibleConfig {
            base_url: "https://api.example.com/v1".into(),
            model: "gpt-4o-mini".into(),
            api_key: Some("explicit-key".into()),
            timeout_secs: 30,
        };
        resolve_model_api_key_with(&mut explicit, |_| Some("env-key".into()));
        assert_eq!(explicit.api_key.as_deref(), Some("explicit-key"));

        let mut prefer_omega = OpenAiCompatibleConfig {
            base_url: "https://api.example.com/v1".into(),
            model: "gpt-4o-mini".into(),
            api_key: None,
            timeout_secs: 30,
        };
        resolve_model_api_key_with(&mut prefer_omega, |k| match k {
            "OMEGA_MODEL_API_KEY" => Some("omega-key".into()),
            "OPENAI_API_KEY" => Some("openai-key".into()),
            _ => None,
        });
        assert_eq!(prefer_omega.api_key.as_deref(), Some("omega-key"));

        let mut fallback_openai = OpenAiCompatibleConfig {
            base_url: "https://api.example.com/v1".into(),
            model: "gpt-4o-mini".into(),
            api_key: Some("   ".into()),
            timeout_secs: 30,
        };
        resolve_model_api_key_with(&mut fallback_openai, |k| match k {
            "OMEGA_MODEL_API_KEY" => Some("".into()),
            "OPENAI_API_KEY" => Some("openai-key".into()),
            _ => None,
        });
        assert_eq!(fallback_openai.api_key.as_deref(), Some("openai-key"));

        let mut local_unauth = OpenAiCompatibleConfig {
            base_url: "http://127.0.0.1:11434/v1".into(),
            model: "qwen2.5:14b".into(),
            api_key: None,
            timeout_secs: 30,
        };
        resolve_model_api_key_with(&mut local_unauth, |_| None);
        assert!(local_unauth.api_key.is_none());
    }

    #[test]
    fn merge_available_tools_prefers_explicit_overrides_without_duplicates() {
        let discovered = vec![
            ToolSpec {
                server: "notes".into(),
                name: "search".into(),
                description: "discovered search".into(),
                input_schema: serde_json::json!({"type": "object"}),
            },
            ToolSpec {
                server: "notes".into(),
                name: "summarize".into(),
                description: "discovered summarize".into(),
                input_schema: serde_json::json!({"type": "object"}),
            },
        ];
        let explicit = vec![ToolSpec {
            server: "notes".into(),
            name: "search".into(),
            description: "custom override".into(),
            input_schema: serde_json::json!({"type": "object"}),
        }];
        let merged = merge_available_tools(discovered, explicit);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].description, "custom override");
        assert_eq!(merged[1].name, "summarize");
    }
}
