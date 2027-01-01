//! Shared CLI argument types & handlers for `omega-agent eval` and `eval-compare` (`v7.0` Route 2).

use anyhow::Result;
use omega_agent::{
    compare_eval_reports, load_eval_report_file, resolve_cli_fast_tier_options,
    resolve_cli_llm_options, resolve_eval_suite, run_eval_suite, EvalEngineMode, EvalRunOptions,
    SandboxConfig, SandboxMode, DEFAULT_SANDBOX_DOCKER_IMAGE,
};
use std::path::PathBuf;

/// CLI arguments for `omega-agent eval`.
#[derive(Debug, clap::Args)]
pub struct EvalCliArgs {
    /// Suite preset (`builtin` 6-task, `expanded` 20-task polyglot+security) or path to custom JSON suite.
    #[arg(long)]
    pub suite: Option<String>,
    /// Label for this benchmark configuration (shown in Markdown reports & leaderboards).
    #[arg(long, default_value = "omega-v7-eval")]
    pub label: String,
    /// Execution engine to benchmark (`react`, `plan_graph`, or `multi_role`).
    #[arg(long, default_value = "react")]
    pub engine: String,
    /// Run built-in/custom tasks offline using deterministic reference turns (zero API keys).
    #[arg(long)]
    pub offline_reference: bool,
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
    /// Cost per 1,000 prompt tokens in micro-USD.
    #[arg(long, default_value_t = 0)]
    pub llm_input_cost_micros_per_1k: u64,
    /// Cost per 1,000 completion tokens in micro-USD.
    #[arg(long, default_value_t = 0)]
    pub llm_output_cost_micros_per_1k: u64,
    /// Optional secondary fast/local LLM provider for Dual-Model Cascade.
    #[arg(long, default_value = "auto")]
    pub fast_llm_provider: String,
    /// Optional secondary fast/local LLM base URL.
    #[arg(long)]
    pub fast_llm_base_url: Option<String>,
    /// Optional secondary fast/local model identifier.
    #[arg(long)]
    pub fast_llm_model: Option<String>,
    /// Optional environment variable name for secondary fast/local API key.
    #[arg(long)]
    pub fast_llm_api_key_env: Option<String>,
    /// Allow plaintext `http://` to non-loopback hosts.
    #[arg(long)]
    pub allow_insecure_http: bool,
    /// Command execution sandbox (`strict`, `host`, `auto`, `bwrap`, `seatbelt`, `docker`).
    /// Default `strict` requires isolation; `host` and `auto` (allows host fallback) are explicit opt-ins.
    #[arg(long, default_value = "strict")]
    pub sandbox: String,
    /// Docker image used when Docker sandbox is active.
    #[arg(long, default_value = DEFAULT_SANDBOX_DOCKER_IMAGE)]
    pub sandbox_image: String,
    /// Optional per-task cumulative token budget cap.
    #[arg(long)]
    pub max_tokens_per_task: Option<u64>,
    /// Optional per-task cumulative cost cap in micro-USD.
    #[arg(long)]
    pub max_cost_micros_per_task: Option<u64>,
    /// Optional path to write full JSON report.
    #[arg(long)]
    pub out_json: Option<PathBuf>,
    /// Optional path to write Markdown summary report.
    #[arg(long)]
    pub out_md: Option<PathBuf>,
    /// Print Markdown summary instead of JSON to stdout.
    #[arg(long)]
    pub markdown: bool,
    /// Bounded online adaptive cascade routing mode (`keep`, `shadow`, `active`).
    #[arg(long, default_value = "keep")]
    pub adaptive_routing: String,
}

/// Executes `omega-agent eval` and writes optional JSON/Markdown output files.
pub fn handle_eval_cli(args: EvalCliArgs) -> Result<()> {
    let suite = resolve_eval_suite(args.suite.as_deref()).map_err(|e| anyhow::anyhow!("{e}"))?;
    let engine = EvalEngineMode::parse(&args.engine).map_err(|e| anyhow::anyhow!("{e}"))?;
    let adaptive_routing = omega_agent::AdaptiveCascadeMode::parse(&args.adaptive_routing)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let sandbox_mode = SandboxMode::parse(&args.sandbox).map_err(|e| anyhow::anyhow!("{e}"))?;
    let sandbox = SandboxConfig {
        mode: sandbox_mode,
        docker_image: args.sandbox_image,
        ..SandboxConfig::default()
    };

    let llm = if args.offline_reference {
        None
    } else {
        let mut primary = resolve_cli_llm_options(
            &args.llm_provider,
            args.llm_base_url.as_deref(),
            args.llm_model.as_deref(),
            None,
            args.llm_api_key_env.as_deref(),
            60,
            args.llm_input_cost_micros_per_1k,
            args.llm_output_cost_micros_per_1k,
            args.allow_insecure_http,
        )
        .map_err(|e| anyhow::anyhow!("{e}"))?;
        let fast = resolve_cli_fast_tier_options(
            &args.fast_llm_provider,
            args.fast_llm_base_url.as_deref(),
            args.fast_llm_model.as_deref(),
            args.fast_llm_api_key_env.as_deref(),
            60,
            0,
            0,
            args.allow_insecure_http,
        )
        .map_err(|e| anyhow::anyhow!("{e}"))?;
        if let (Some(ref mut p), Some(f)) = (&mut primary, fast) {
            p.fast_tier = Some(f);
        }
        primary
    };

    let report = run_eval_suite(
        &suite,
        &EvalRunOptions {
            label: args.label,
            engine,
            llm,
            sandbox,
            offline_reference: args.offline_reference,
            max_tokens_per_task: args.max_tokens_per_task,
            max_cost_micros_per_task: args.max_cost_micros_per_task,
            adaptive_routing,
        },
    )
    .map_err(|e| anyhow::anyhow!("{e}"))?;

    let json_text = serde_json::to_string_pretty(&report)?;
    if let Some(ref p) = args.out_json {
        std::fs::write(p, &json_text)?;
    }
    if let Some(ref p) = args.out_md {
        std::fs::write(p, &report.markdown)?;
    }
    if args.markdown {
        print!("{}", report.markdown);
    } else {
        println!("{json_text}");
    }
    Ok(())
}

/// Loads 1+ saved `EvalSuiteReport` JSON files and outputs a ranked leaderboard.
pub fn handle_eval_compare_cli(
    reports: &[PathBuf],
    out_md: Option<&PathBuf>,
    markdown: bool,
) -> Result<()> {
    if reports.is_empty() {
        anyhow::bail!("--reports requires at least one EvalSuiteReport JSON file");
    }
    let mut loaded = Vec::with_capacity(reports.len());
    for path in reports {
        loaded.push(load_eval_report_file(path).map_err(|e| anyhow::anyhow!("{e}"))?);
    }
    let board = compare_eval_reports(&loaded);
    if let Some(p) = out_md {
        std::fs::write(p, &board.markdown)?;
    }
    if markdown {
        print!("{}", board.markdown);
    } else {
        println!("{}", serde_json::to_string_pretty(&board)?);
    }
    Ok(())
}
