//! CLI subcommand argument structs & handlers for `v8.0` Fleet Queue & Scheduler (`omega-agent fleet`).

use anyhow::Result;
use omega_agent::{
    parse_autonomy_level, resolve_cli_fast_tier_options, resolve_cli_llm_options, FleetJobEngine,
    FleetJobPriority, FleetJobSpec, FleetJobStore, FleetScheduler, FleetSchedulerConfig,
};
use omega_cli::normalize_test_command;
use std::path::PathBuf;
use std::sync::Arc;

/// Top-level `fleet` subcommand wrapper (`v8.0` Phase 1).
#[derive(Debug, clap::Args)]
pub struct FleetCliArgs {
    /// Path to durable fleet queue JSON store.
    #[arg(long, default_value = ".omega-fleet/jobs.json")]
    pub store: PathBuf,
    /// Fleet action to perform.
    #[command(subcommand)]
    pub action: FleetAction,
}

/// Supported `omega-agent fleet` operations.
#[derive(Debug, clap::Subcommand)]
pub enum FleetAction {
    /// Enqueue a new repository job into the durable fleet queue.
    Enqueue {
        /// Unique ASCII job identifier (`[A-Za-z0-9._-]`).
        #[arg(long)]
        id: String,
        /// Target Git repository root path.
        #[arg(long)]
        repo: PathBuf,
        /// Natural-language objective.
        #[arg(long)]
        goal: String,
        /// Allowlisted verification test command argv.
        #[arg(long = "test-cmd", num_args = 1..)]
        test_cmd: Vec<String>,
        /// Execution engine (`multi_role`, `react`, or `plan_graph`).
        #[arg(long, default_value = "multi_role")]
        engine: String,
        /// Autonomy level (defaults to `l2_bounded_reversible`).
        #[arg(long, default_value = "l2_bounded_reversible")]
        level: String,
        /// Scheduling priority (`low`, `normal`, `high`, `critical`).
        #[arg(long, default_value = "normal")]
        priority: String,
        /// Max ReAct / Multi-Role turns (`1..=24`).
        #[arg(long, default_value_t = 8)]
        max_turns: usize,
        /// Command sandbox (`strict`, `auto`, `bwrap`, `seatbelt`, `docker`, `host`). Default `strict` requires isolation.
        #[arg(long, default_value = "strict")]
        sandbox: String,
        /// Optional per-job token budget cap.
        #[arg(long)]
        max_tokens: Option<u64>,
        /// Optional per-job cost cap in micro-USD.
        #[arg(long)]
        max_cost_micros: Option<u64>,
    },
    /// List all persisted fleet jobs ordered by priority and creation time.
    List,
    /// Show aggregate status counts (or a single job if `--id` is passed).
    Status {
        /// Optional specific job ID to inspect.
        #[arg(long)]
        id: Option<String>,
    },
    /// Cancel a queued or non-terminal fleet job fail-closed.
    Cancel {
        /// Job ID to cancel.
        #[arg(long)]
        id: String,
        /// Reason recorded in the job audit record.
        #[arg(long, default_value = "canceled by operator")]
        reason: String,
    },
    /// Recover any crash-interrupted `Running` jobs back into the queue.
    Recover,
    /// Drain queued jobs concurrently across distinct repos with per-repo exclusive locks.
    RunBatch {
        /// Max distinct repositories processed concurrently (`1..=8`).
        #[arg(long, default_value_t = 2)]
        max_concurrency: usize,
        /// Optional fleet-wide cumulative token budget cap.
        #[arg(long)]
        max_fleet_tokens: Option<u64>,
        /// Optional fleet-wide cumulative cost cap in micro-USD.
        #[arg(long)]
        max_fleet_cost_micros: Option<u64>,
        /// Primary LLM wire protocol (`auto`, `openai`, `anthropic`, `gemini`).
        #[arg(long, default_value = "auto")]
        llm_provider: String,
        /// Primary LLM base URL.
        #[arg(long)]
        llm_base_url: Option<String>,
        /// Primary Planner model name.
        #[arg(long)]
        llm_model: Option<String>,
        /// Environment variable holding primary API key.
        #[arg(long)]
        llm_api_key_env: Option<String>,
        /// Optional Fast-tier provider for Dual-Model Cascade.
        #[arg(long, default_value = "auto")]
        fast_llm_provider: String,
        /// Optional Fast-tier base URL.
        #[arg(long)]
        fast_llm_base_url: Option<String>,
        /// Optional Fast-tier model name.
        #[arg(long)]
        fast_llm_model: Option<String>,
        /// Optional Fast-tier API key env var name.
        #[arg(long)]
        fast_llm_api_key_env: Option<String>,
        /// Allow plaintext `http://` to non-loopback hosts.
        #[arg(long)]
        allow_insecure_http: bool,
    },
}

/// Dispatches `omega-agent fleet <action>` and prints structured JSON output.
pub fn handle_fleet_cli(args: FleetCliArgs) -> Result<()> {
    let store = Arc::new(FleetJobStore::open(&args.store).map_err(|e| anyhow::anyhow!("{e}"))?);
    match args.action {
        FleetAction::Enqueue {
            id,
            repo,
            goal,
            test_cmd,
            engine,
            level,
            priority,
            max_turns,
            sandbox,
            max_tokens,
            max_cost_micros,
        } => {
            let spec = FleetJobSpec {
                job_id: id,
                repo_root: repo,
                objective: goal,
                test_command: normalize_test_command(&test_cmd),
                engine: FleetJobEngine::parse(&engine).map_err(|e| anyhow::anyhow!("{e}"))?,
                autonomy_level: parse_autonomy_level(&level).map_err(|e| anyhow::anyhow!("{e}"))?,
                priority: FleetJobPriority::parse(&priority).map_err(|e| anyhow::anyhow!("{e}"))?,
                max_turns,
                max_tokens,
                max_cost_micros,
                sandbox_mode: sandbox,
                max_retries: 1,
            };
            let rec = store.enqueue(spec).map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("{}", serde_json::to_string_pretty(&rec)?);
        }
        FleetAction::List => {
            let items = store.list();
            println!("{}", serde_json::to_string_pretty(&items)?);
        }
        FleetAction::Status { id } => {
            if let Some(job_id) = id {
                let rec = store
                    .get(&job_id)
                    .ok_or_else(|| anyhow::anyhow!("fleet job '{job_id}' not found"))?;
                println!("{}", serde_json::to_string_pretty(&rec)?);
            } else {
                let sum = store.summary();
                println!("{}", serde_json::to_string_pretty(&sum)?);
            }
        }
        FleetAction::Cancel { id, reason } => {
            let rec = store
                .cancel(&id, &reason)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("{}", serde_json::to_string_pretty(&rec)?);
        }
        FleetAction::Recover => {
            let recovered = store
                .recover_interrupted_jobs()
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "recovered_jobs": recovered,
                    "summary": store.summary(),
                }))?
            );
        }
        FleetAction::RunBatch {
            max_concurrency,
            max_fleet_tokens,
            max_fleet_cost_micros,
            llm_provider,
            llm_base_url,
            llm_model,
            llm_api_key_env,
            fast_llm_provider,
            fast_llm_base_url,
            fast_llm_model,
            fast_llm_api_key_env,
            allow_insecure_http,
        } => {
            let mut llm = resolve_cli_llm_options(
                &llm_provider,
                llm_base_url.as_deref(),
                llm_model.as_deref(),
                None,
                llm_api_key_env.as_deref(),
                60,
                0,
                0,
                allow_insecure_http,
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            let fast = resolve_cli_fast_tier_options(
                &fast_llm_provider,
                fast_llm_base_url.as_deref(),
                fast_llm_model.as_deref(),
                fast_llm_api_key_env.as_deref(),
                60,
                0,
                0,
                allow_insecure_http,
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            if let (Some(ref mut p), Some(f)) = (&mut llm, fast) {
                p.fast_tier = Some(f);
            }
            let sched = FleetScheduler::new(
                store,
                FleetSchedulerConfig {
                    max_concurrency,
                    max_fleet_tokens,
                    max_fleet_cost_micros,
                    llm,
                },
            );
            let rep = sched
                .run_pending_batch(None)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("{}", serde_json::to_string_pretty(&rep)?);
        }
    }
    Ok(())
}

/// CLI arguments for `omega-agent tower-serve` (`v8.1` unified 24/7 Control Tower daemon).
#[derive(Debug, clap::Args)]
pub struct TowerServeCliArgs {
    /// Socket address to bind (defaults to loopback `127.0.0.1:8787`).
    #[arg(long, default_value = "127.0.0.1:8787")]
    pub bind: String,
    /// Environment variable name supplying the mandatory Bearer token.
    #[arg(long, default_value = "OMEGA_COLLAB_TOKEN")]
    pub token_env: String,
    /// Path to durable multi-repo fleet job store JSON.
    #[arg(long, default_value = ".omega-fleet/jobs.json")]
    pub fleet_store: PathBuf,
    /// Optional path to persisted federated peers JSON (env-var token names only).
    #[arg(long)]
    pub peers_file: Option<PathBuf>,
    /// Autonomy level (defaults to `l2_bounded_reversible`).
    #[arg(long, default_value = "l2_bounded_reversible")]
    pub level: String,
    /// Max distinct repositories processed concurrently (`1..=8`).
    #[arg(long, default_value_t = 2)]
    pub max_concurrency: usize,
    /// Fleet worker queue polling cadence in milliseconds (`50..=60000`).
    #[arg(long, default_value_t = 1000)]
    pub poll_interval_ms: u64,
    /// Periodic federated A2A peer discovery interval in seconds (`0` disables sweeps).
    #[arg(long, default_value_t = 30)]
    pub discover_interval_secs: u64,
    /// Optional fleet-wide cumulative token budget ceiling.
    #[arg(long)]
    pub max_fleet_tokens: Option<u64>,
    /// Optional fleet-wide cumulative micro-USD cost budget ceiling.
    #[arg(long)]
    pub max_fleet_cost_micros: Option<u64>,
    /// Primary LLM wire protocol (`auto`, `openai`, `anthropic`, `gemini`).
    #[arg(long, default_value = "auto")]
    pub llm_provider: String,
    /// Primary LLM base URL.
    #[arg(long)]
    pub llm_base_url: Option<String>,
    /// Primary Planner model name.
    #[arg(long)]
    pub llm_model: Option<String>,
    /// Environment variable holding primary API key.
    #[arg(long)]
    pub llm_api_key_env: Option<String>,
    /// Allow plaintext `http://` to non-loopback hosts.
    #[arg(long)]
    pub allow_insecure_http: bool,
    /// Optional graceful shutdown duration in seconds (for supervised/smoke runs).
    #[arg(long)]
    pub max_uptime_secs: Option<u64>,
}

/// Boots the continuous 24/7 Control Tower daemon (`omega-agent tower-serve`).
pub fn handle_tower_serve_cli(args: TowerServeCliArgs) -> Result<()> {
    let token = std::env::var(&args.token_env).map_err(|_| {
        anyhow::anyhow!("required bearer token env '{}' is not set", args.token_env)
    })?;
    let level = parse_autonomy_level(&args.level).map_err(|e| anyhow::anyhow!("{e}"))?;
    let llm = resolve_cli_llm_options(
        &args.llm_provider,
        args.llm_base_url.as_deref(),
        args.llm_model.as_deref(),
        None,
        args.llm_api_key_env.as_deref(),
        60,
        0,
        0,
        args.allow_insecure_http,
    )
    .map_err(|e| anyhow::anyhow!("{e}"))?;

    let mut cfg =
        omega_agent::TowerDaemonConfig::loopback(args.bind, token, args.fleet_store.clone());
    cfg.autonomy_level = level;
    cfg.peers_file = args.peers_file;
    cfg.max_concurrency = args.max_concurrency;
    cfg.poll_interval_ms = args.poll_interval_ms;
    cfg.discover_interval_secs = args.discover_interval_secs;
    cfg.max_fleet_tokens = args.max_fleet_tokens;
    cfg.max_fleet_cost_micros = args.max_fleet_cost_micros;
    cfg.llm = llm;

    let mut handle = omega_agent::TowerDaemon::start(cfg).map_err(|e| anyhow::anyhow!("{e}"))?;
    let addr = handle.local_addr().to_string();
    let banner = serde_json::json!({
        "status": "listening",
        "mode": "tower_daemon_v81",
        "bind_addr": addr,
        "tower_url": format!("http://{addr}/tower"),
        "autonomy_level": level.as_str(),
        "fleet_store": args.fleet_store,
        "max_concurrency": args.max_concurrency,
        "routes": [
            "GET /healthz",
            "GET /.well-known/agent.json",
            "GET /tower?refresh=<5..300>",
            "GET /api/v8/tower/summary",
            "GET /api/v8/tower/events?since=<seq>",
            "GET /api/v8/fleet/jobs",
            "POST /api/v8/fleet/enqueue",
            "POST /api/v8/fleet/cancel",
            "POST /api/v8/fleet/kill-switch",
            "GET /api/v8/federation/peers",
            "POST /api/v8/federation/peers",
            "POST /a2a"
        ]
    });
    println!("{}", serde_json::to_string_pretty(&banner)?);
    if let Some(secs) = args.max_uptime_secs {
        std::thread::sleep(std::time::Duration::from_secs(secs));
        handle.shutdown();
    } else {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        }
    }
    Ok(())
}
