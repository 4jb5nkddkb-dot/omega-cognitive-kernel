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
        /// Command sandbox (`auto`, `bwrap`, `seatbelt`, `docker`, `host`).
        #[arg(long, default_value = "auto")]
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
