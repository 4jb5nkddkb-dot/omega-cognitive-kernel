#![forbid(unsafe_code)]

use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use omega_cli::{
    consolidate_memory_file, evaluate_autonomy, inspect_repo_world_json, parse_autonomy_level,
    parse_risk_tier, render_top_view, render_v6_contract_json, run_repo_fix_plan_with_options,
    start_collab_server, validate_plan_file, RepoFixLlmOptions, RepoFixOptions,
};
use omega_core::AutonomyLevel;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Parser)]
#[command(
    name = "omega-agent",
    version,
    about = "Omega Cognitive Kernel v6.0 Bounded Autonomous Agent CLI"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print the frozen v6.0 contract manifest (including default L2BoundedReversible posture).
    Contract,
    /// Evaluate an action risk tier against the v6.0 AutonomyPolicy.
    AutonomyCheck {
        /// Autonomy level (defaults to l2_bounded_reversible).
        #[arg(long, default_value = "l2_bounded_reversible")]
        level: String,
        /// Action risk tier (read | click_safe | reversible_write | destructive).
        #[arg(long)]
        tier: String,
        /// Target path, branch, or scope string.
        #[arg(long, default_value = "repo")]
        scope: String,
        /// Set when a rollback checkpoint was recorded before a reversible write.
        #[arg(long)]
        checkpoint: bool,
        /// Set when executing inside a hard-isolated zero-credential sandbox container.
        #[arg(long)]
        sandbox: bool,
        /// Simulate an active emergency kill switch.
        #[arg(long)]
        kill_switch: bool,
    },
    /// Validate a PlanGraph JSON file for dependency integrity and acyclicity.
    PlanValidate {
        /// Path to a serialized PlanGraph JSON file.
        #[arg(long)]
        file: PathBuf,
    },
    /// Execute a PlanGraph against a real Git repository under AutonomyPolicy (default L2).
    FixRepo {
        /// Path to the target Git repository root.
        #[arg(long)]
        repo: PathBuf,
        /// Path to a serialized PlanGraph JSON file.
        #[arg(long)]
        plan: PathBuf,
        /// Durable plan state path for crash/HITL resume.
        #[arg(long, default_value = ".omega-runtime/plan_state.json")]
        state: PathBuf,
        /// Autonomy level (defaults to l2_bounded_reversible).
        #[arg(long, default_value = "l2_bounded_reversible")]
        level: String,
        /// Optional HybridMemoryStore JSON path (loaded before execution, saved after).
        #[arg(long)]
        memory: Option<PathBuf>,
        /// Optional OpenAI-compatible or Ollama base URL for bounded replanning (e.g. http://127.0.0.1:11434/v1).
        #[arg(long)]
        llm_base_url: Option<String>,
        /// Model identifier used when --llm-base-url is set.
        #[arg(long)]
        llm_model: Option<String>,
        /// Optional separate verifier model identifier (defaults to --llm-model).
        #[arg(long)]
        verifier_model: Option<String>,
        /// Environment variable holding an optional Bearer API key for --llm-base-url.
        #[arg(long, default_value = "OPENAI_API_KEY")]
        llm_api_key_env: String,
        /// Per-request HTTP timeout in seconds for --llm-base-url.
        #[arg(long, default_value_t = 60)]
        llm_timeout_secs: u64,
        /// Estimated cost in micro-USD per 1,000 prompt tokens.
        #[arg(long, default_value_t = 0)]
        llm_input_cost_micros_per_1k: u64,
        /// Estimated cost in micro-USD per 1,000 completion tokens.
        #[arg(long, default_value_t = 0)]
        llm_output_cost_micros_per_1k: u64,
        /// Explicitly allow plaintext http:// to non-loopback hosts.
        #[arg(long)]
        allow_insecure_http: bool,
        /// Disable independent Verifier cross-check on replan patches (offline benchmark harnesses only).
        #[arg(long)]
        skip_verifier: bool,
    },
    /// Inspect live WorldState and SHA-256 fingerprint for a Git repository.
    WorldInspect {
        /// Path to the target Git repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Optional repository-relative files to hash and track for drift.
        #[arg(long = "watch")]
        watch: Vec<String>,
    },
    /// Run offline consolidation on a HybridMemoryStore JSON file (prune expired/revoked skills & merge constraints).
    MemoryConsolidate {
        /// Path to the persisted HybridMemoryStore JSON file.
        #[arg(long, default_value = ".omega-runtime/hybrid_memory.json")]
        file: PathBuf,
    },
    /// Render an ASCII DAG overview of a persisted PlanGraph and optional repo WorldState fingerprint.
    Top {
        /// Path to the persisted PlanGraph state JSON file.
        #[arg(long, default_value = ".omega-runtime/plan_state.json")]
        state: PathBuf,
        /// Optional Git repository root to compute a live WorldState SHA-256 fingerprint.
        #[arg(long)]
        repo: Option<PathBuf>,
    },
    /// Serve the authenticated HTTP + SSE human-agent collaboration protocol (`/api/v6/*`).
    CollabServe {
        /// Socket address to bind (defaults to loopback `127.0.0.1:8787`).
        #[arg(long, default_value = "127.0.0.1:8787")]
        bind: String,
        /// Environment variable name supplying the mandatory Bearer token.
        #[arg(long, default_value = "OMEGA_COLLAB_TOKEN")]
        token_env: String,
        /// Durable PlanGraph state JSON path.
        #[arg(long, default_value = ".omega-runtime/plan_state.json")]
        state: PathBuf,
        /// Initial autonomy level (defaults to l2_bounded_reversible).
        #[arg(long, default_value = "l2_bounded_reversible")]
        level: String,
        /// Optional graceful shutdown duration in seconds (for supervised/smoke runs).
        #[arg(long)]
        max_uptime_secs: Option<u64>,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Contract => {
            println!("{}", render_v6_contract_json()?);
        }
        Command::AutonomyCheck {
            level,
            tier,
            scope,
            checkpoint,
            sandbox,
            kill_switch,
        } => {
            let level: AutonomyLevel = parse_autonomy_level(&level)?;
            let tier = parse_risk_tier(&tier)?;
            let decision = evaluate_autonomy(level, tier, &scope, checkpoint, sandbox, kill_switch);
            println!("{}", serde_json::to_string_pretty(&decision)?);
        }
        Command::PlanValidate { file } => {
            let (order, ready) = validate_plan_file(&file)?;
            let summary = serde_json::json!({
                "valid": true,
                "topological_order": order,
                "ready_nodes": ready,
            });
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
        Command::FixRepo {
            repo,
            plan,
            state,
            level,
            memory,
            llm_base_url,
            llm_model,
            verifier_model,
            llm_api_key_env,
            llm_timeout_secs,
            llm_input_cost_micros_per_1k,
            llm_output_cost_micros_per_1k,
            allow_insecure_http,
            skip_verifier,
        } => {
            let level = parse_autonomy_level(&level)?;
            let llm = match (llm_base_url, llm_model) {
                (Some(base_url), Some(model)) => {
                    let api_key = std::env::var(&llm_api_key_env)
                        .ok()
                        .filter(|v| !v.trim().is_empty());
                    Some(RepoFixLlmOptions {
                        base_url,
                        model,
                        verifier_model,
                        api_key,
                        timeout_secs: llm_timeout_secs,
                        input_cost_micros_per_1k: llm_input_cost_micros_per_1k,
                        output_cost_micros_per_1k: llm_output_cost_micros_per_1k,
                        allow_insecure_http,
                    })
                }
                (Some(_), None) => {
                    bail!("--llm-model is required when --llm-base-url is provided");
                }
                (None, Some(_)) => {
                    bail!("--llm-base-url is required when --llm-model is provided");
                }
                (None, None) => None,
            };
            let report = run_repo_fix_plan_with_options(
                &repo,
                &plan,
                &state,
                &RepoFixOptions {
                    level,
                    memory_path: memory,
                    llm,
                    skip_verifier,
                },
            )?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Command::WorldInspect { repo, watch } => {
            println!("{}", inspect_repo_world_json(&repo, watch)?);
        }
        Command::MemoryConsolidate { file } => {
            println!("{}", consolidate_memory_file(&file)?);
        }
        Command::Top { state, repo } => {
            print!("{}", render_top_view(&state, repo.as_deref())?);
        }
        Command::CollabServe {
            bind,
            token_env,
            state,
            level,
            max_uptime_secs,
        } => {
            let level = parse_autonomy_level(&level)?;
            let mut handle = start_collab_server(&bind, &token_env, &state, level)?;
            let banner = serde_json::json!({
                "status": "listening",
                "bind_addr": handle.local_addr().to_string(),
                "autonomy_level": level.as_str(),
                "state_path": state,
                "routes": [
                    "GET /healthz",
                    "GET /api/v6/status",
                    "GET /api/v6/events?since=<seq>",
                    "POST /api/v6/plan",
                    "POST /api/v6/guidance",
                    "POST /api/v6/approve",
                    "POST /api/v6/kill-switch"
                ]
            });
            println!("{}", serde_json::to_string_pretty(&banner)?);
            if let Some(secs) = max_uptime_secs {
                std::thread::sleep(Duration::from_secs(secs));
                handle.shutdown();
            } else {
                loop {
                    std::thread::sleep(Duration::from_secs(3600));
                }
            }
        }
    }
    Ok(())
}
