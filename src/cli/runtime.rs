//! CLI implementation for `omega-kernel daemon` and `omega-kernel runtime status`.

use anyhow::{Context, Result};
use omega_cognitive_kernel::runtime::{
    BudgetUsage, InMemoryTaskQueue, McpServerPolicy, McpServerTransport, McpToolAggregator,
    McpTransport, ModelProvider, ModelRequest, ModelResponse, OpenAiCompatibleConfig,
    RuntimeConfig, StepBudget, TaskQueue, TaskRecord, TaskRunner, TaskStatus, TriggerEvent,
    TriggerSource, DEFAULT_MAX_STEPS, DEFAULT_MAX_TOKENS, DEFAULT_WALL_CLOCK_TIMEOUT_MS,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Declarative MCP server entry in a daemon TOML/JSON configuration file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DaemonMcpServerSpec {
    pub(crate) policy: McpServerPolicy,
    pub(crate) transport: McpServerTransport,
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
    pub(crate) encrypt_state: Option<bool>,
    #[serde(default)]
    pub(crate) system_prompt: Option<String>,
    #[serde(default)]
    pub(crate) model: Option<OpenAiCompatibleConfig>,
    #[serde(default)]
    pub(crate) mcp_servers: Vec<DaemonMcpServerSpec>,
}

/// Persisted snapshot written to `<state_dir>/runtime_status.json` for `runtime status`.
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

/// Fallback provider used when no external LLM endpoint is configured (safe local heartbeat mode).
struct DryRunProvider;

impl ModelProvider for DryRunProvider {
    fn provider_name(&self) -> &str {
        "dry-run-local"
    }

    fn complete(&self, request: &ModelRequest) -> omega_cognitive_kernel::Result<ModelResponse> {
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

fn write_status_snapshot(state_dir: &Path, snapshot: &RuntimeStatusSnapshot) -> Result<()> {
    let status_path = state_dir.join("runtime_status.json");
    let json = serde_json::to_string_pretty(snapshot)?;
    std::fs::write(&status_path, json)
        .with_context(|| format!("failed to write {}", status_path.display()))?;
    Ok(())
}

fn run_loop_with_queue<Q: TaskQueue>(
    queue: Arc<Q>,
    provider: Arc<dyn ModelProvider>,
    aggregator: Arc<McpToolAggregator>,
    config: &RuntimeConfig,
    system_prompt: String,
    heartbeat_secs: u64,
    target_ticks: Option<u64>,
) -> Result<RuntimeStatusSnapshot> {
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

    let runner = TaskRunner::new(
        Arc::clone(&queue),
        Arc::new(DynProvider(provider)),
        aggregator,
        system_prompt,
        Vec::new(),
    );

    let mut ticks_completed = 0u64;
    loop {
        ticks_completed += 1;
        let event = TriggerEvent::new(
            "heartbeat.tick",
            TriggerSource::Heartbeat,
            json!({ "tick": ticks_completed }),
        );
        let task = TaskRecord::from_event(&event, config.default_budget, 0);
        queue.enqueue(task)?;

        while let Some(_report) = runner.run_next()? {}

        let snapshot = RuntimeStatusSnapshot {
            pid: std::process::id(),
            state_dir: config.state_dir.display().to_string(),
            provider: provider_name.clone(),
            encrypt_state: config.encrypt_state,
            heartbeat_interval_secs: heartbeat_secs,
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
        };
        write_status_snapshot(&config.state_dir, &snapshot)?;

        if let Some(limit) = target_ticks {
            if ticks_completed >= limit {
                return Ok(snapshot);
            }
        }
        std::thread::sleep(Duration::from_secs(heartbeat_secs.max(1)));
    }
}

/// Start the autonomous agent runtime daemon loop.
pub(crate) fn run_daemon(args: &DaemonArgs) -> Result<RuntimeStatusSnapshot> {
    let file_cfg = match &args.daemon_config {
        Some(path) => load_daemon_config(path)?,
        None => DaemonConfigFile::default(),
    };

    let state_dir = file_cfg
        .state_dir
        .clone()
        .unwrap_or_else(|| args.state_dir.clone());
    let heartbeat_secs = file_cfg
        .heartbeat_interval_secs
        .unwrap_or(args.heartbeat_secs)
        .max(1);
    let budget = StepBudget {
        max_steps: file_cfg.max_steps.unwrap_or(args.max_steps),
        max_tokens: file_cfg.max_tokens.unwrap_or(args.max_tokens),
        wall_clock_timeout_ms: file_cfg.wall_clock_timeout_ms.unwrap_or(args.timeout_ms),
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
        Some(model_cfg) => {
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

    let system_prompt = file_cfg
        .system_prompt
        .unwrap_or_else(|| "You are Omega Agent Runtime. Operate strictly within policy.".into());
    let target_ticks = if args.once { Some(1) } else { args.max_ticks };

    #[cfg(feature = "sqlite")]
    {
        let queue_path = state_dir.join("runtime_tasks.sqlite");
        let queue = Arc::new(omega_cognitive_kernel::runtime::SqliteTaskQueue::open(
            &queue_path,
        )?);
        run_loop_with_queue(
            queue,
            provider,
            aggregator,
            &runtime_cfg,
            system_prompt,
            heartbeat_secs,
            target_ticks,
        )
    }

    #[cfg(not(feature = "sqlite"))]
    {
        let queue = Arc::new(InMemoryTaskQueue::new());
        run_loop_with_queue(
            queue,
            provider,
            aggregator,
            &runtime_cfg,
            system_prompt,
            heartbeat_secs,
            target_ticks,
        )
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
}
