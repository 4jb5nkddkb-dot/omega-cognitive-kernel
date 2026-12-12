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
    ApprovalStatus, ApprovalStore, BudgetUsage, CronSensor, FileWatchConfig, FileWatchSensor,
    InMemoryTaskQueue, McpToolAggregator, ModelProvider, ModelRequest, ModelResponse,
    PositiveCharter, QueueCounts, ReflectionPolicy, RuntimeConfig, SelfModelStore, StepBudget,
    TaskQueue, TaskRecord, TaskRunner, TaskStatus, TraceLog, TriggerEvent, TriggerSource,
    WebhookConfig, WebhookSensor, DEFAULT_APPROVAL_TTL_SECS, DEFAULT_MAX_REFLECTION_RETRIES,
    DEFAULT_MAX_STEPS, DEFAULT_MAX_TOKENS, DEFAULT_WALL_CLOCK_TIMEOUT_MS,
};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

mod config;
pub(crate) use config::*;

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
mod tests;
