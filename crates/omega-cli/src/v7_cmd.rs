//! CLI subcommand argument structs & handlers for `v7.0` Route 3 control-plane commands:
//! `agent-card`, `multi-role-fix`, and `ci-autofix`.

use anyhow::Result;
use omega_agent::{
    parse_autonomy_level, render_omega_agent_card_json, resolve_cli_fast_tier_options,
    resolve_cli_llm_options, run_ci_autofix, run_multi_role_fix, A2aCardOptions, CiAutofixEvent,
    CiAutofixOptions, MultiRoleFixOptions, RepoFixOptions, SandboxConfig, SandboxMode,
    DEFAULT_SANDBOX_DOCKER_IMAGE,
};
use omega_cli::normalize_test_command;
use std::path::PathBuf;

/// CLI arguments for `omega-agent agent-card` (A2A `/.well-known/agent.json`).
#[derive(Debug, clap::Args)]
pub struct AgentCardCliArgs {
    /// Public HTTPS or loopback HTTP base URL advertised in the A2A Agent Card.
    #[arg(long, default_value = "http://127.0.0.1:8787")]
    pub url: String,
    /// Optional agent display name override.
    #[arg(long)]
    pub name: Option<String>,
    /// Effective autonomy posture advertised in the card.
    #[arg(long, default_value = "l2_bounded_reversible")]
    pub level: String,
    /// Optional Git repository root to include discovered `SKILL.md` skills.
    #[arg(long)]
    pub repo: Option<PathBuf>,
    /// Allow plaintext `http://` on non-loopback hosts.
    #[arg(long)]
    pub allow_insecure_http: bool,
    /// Optional path to write the rendered `agent.json` file.
    #[arg(long)]
    pub out: Option<PathBuf>,
}

/// CLI arguments for `omega-agent multi-role-fix`.
#[derive(Debug, clap::Args)]
pub struct MultiRoleFixCliArgs {
    /// Target Git repository root.
    #[arg(long)]
    pub repo: PathBuf,
    /// Natural-language bug-fixing objective.
    #[arg(long)]
    pub goal: String,
    /// Allowlisted verification test command argv.
    #[arg(long = "test-cmd", num_args = 1..)]
    pub test_cmd: Vec<String>,
    /// Max ReAct turns for the Coder role (`1..=24`).
    #[arg(long, default_value_t = 8)]
    pub max_turns: usize,
    /// Max file writes for the Coder role (`1..=16`).
    #[arg(long, default_value_t = 8)]
    pub max_writes: usize,
    /// Autonomy level governing the Coder role (Auditor is always `l0_observe`).
    #[arg(long, default_value = "l2_bounded_reversible")]
    pub level: String,
    /// Primary LLM wire protocol (`auto`, `openai`, `anthropic`, `gemini`).
    #[arg(long, default_value = "auto")]
    pub llm_provider: String,
    /// Primary LLM base URL.
    #[arg(long)]
    pub llm_base_url: Option<String>,
    /// Primary Planner model identifier.
    #[arg(long)]
    pub llm_model: Option<String>,
    /// Optional separate Verifier model identifier for the Independent Auditor.
    #[arg(long)]
    pub verifier_model: Option<String>,
    /// Environment variable holding primary API key.
    #[arg(long)]
    pub llm_api_key_env: Option<String>,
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
    /// Optional repository-relative subdirectory scope.
    #[arg(long)]
    pub repo_subdir: Option<String>,
    /// Allow adding Rust `unsafe` blocks (default `false` — rejected fail-closed).
    #[arg(long)]
    pub allow_unsafe_rust: bool,
    /// Skip LLM Verifier call in the Independent Auditor (deterministic static checks still run).
    #[arg(long)]
    pub skip_llm_auditor: bool,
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
    /// Optional path to write Markdown Audit Evidence.
    #[arg(long)]
    pub out_evidence_md: Option<PathBuf>,
}

/// CLI arguments for `omega-agent ci-autofix`.
#[derive(Debug, clap::Args)]
pub struct CiAutofixCliArgs {
    /// Target Git repository root.
    #[arg(long)]
    pub repo: PathBuf,
    /// Path to a structured `CiAutofixEvent` JSON payload file.
    #[arg(long)]
    pub event_json: PathBuf,
    /// Max ReAct turns for the Coder role (`1..=24`).
    #[arg(long, default_value_t = 8)]
    pub max_turns: usize,
    /// Autonomy level governing the Coder role (defaults to `l2_bounded_reversible`).
    #[arg(long, default_value = "l2_bounded_reversible")]
    pub level: String,
    /// Primary LLM wire protocol (`auto`, `openai`, `anthropic`, `gemini`).
    #[arg(long, default_value = "auto")]
    pub llm_provider: String,
    /// Primary LLM base URL.
    #[arg(long)]
    pub llm_base_url: Option<String>,
    /// Primary Planner model identifier.
    #[arg(long)]
    pub llm_model: Option<String>,
    /// Optional separate Verifier model identifier.
    #[arg(long)]
    pub verifier_model: Option<String>,
    /// Environment variable holding primary API key.
    #[arg(long)]
    pub llm_api_key_env: Option<String>,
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
    /// Require an OS/container hard sandbox fail-closed before running.
    #[arg(long)]
    pub require_hard_sandbox: bool,
    /// Skip LLM Verifier call in the Independent Auditor (static security checks still run).
    #[arg(long)]
    pub skip_llm_auditor: bool,
    /// Explicitly confirm live `gh pr create` execution (omit for safe dry-run PR preview).
    #[arg(long)]
    pub confirm_pr: bool,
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
    /// Optional path to write full JSON report.
    #[arg(long)]
    pub out_json: Option<PathBuf>,
    /// Optional path to write Markdown PR Audit Evidence.
    #[arg(long)]
    pub out_evidence_md: Option<PathBuf>,
}

/// Executes `omega-agent agent-card`.
pub fn handle_agent_card_cli(args: AgentCardCliArgs) -> Result<()> {
    let level = parse_autonomy_level(&args.level).map_err(|e| anyhow::anyhow!("{e}"))?;
    let json_text = render_omega_agent_card_json(&A2aCardOptions {
        service_url: args.url,
        name: args.name,
        autonomy_level: level,
        allow_insecure_http: args.allow_insecure_http,
        repo_root: args.repo,
    })
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    if let Some(ref p) = args.out {
        std::fs::write(p, &json_text)?;
    }
    println!("{json_text}");
    Ok(())
}

/// Executes `omega-agent multi-role-fix`.
pub fn handle_multi_role_fix_cli(args: MultiRoleFixCliArgs) -> Result<()> {
    let level = parse_autonomy_level(&args.level).map_err(|e| anyhow::anyhow!("{e}"))?;
    let sandbox_mode = SandboxMode::parse(&args.sandbox).map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut llm = resolve_cli_llm_options(
        &args.llm_provider,
        args.llm_base_url.as_deref(),
        args.llm_model.as_deref(),
        args.verifier_model.as_deref(),
        args.llm_api_key_env.as_deref(),
        60,
        0,
        0,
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
    if let (Some(ref mut primary), Some(f)) = (&mut llm, fast) {
        primary.fast_tier = Some(f);
    }
    let report = run_multi_role_fix(
        &args.repo,
        &MultiRoleFixOptions {
            objective: args.goal,
            test_command: normalize_test_command(&args.test_cmd),
            coder_max_turns: args.max_turns,
            coder_max_writes: args.max_writes,
            repo_subdir: args.repo_subdir,
            forbid_unsafe_rust: !args.allow_unsafe_rust,
            skip_llm_auditor: args.skip_llm_auditor,
            base: RepoFixOptions {
                level,
                memory_path: None,
                llm,
                skip_verifier: false,
                sandbox: SandboxConfig {
                    mode: sandbox_mode,
                    docker_image: args.sandbox_image,
                    ..SandboxConfig::default()
                },
            },
            ..MultiRoleFixOptions::default()
        },
    )
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    if let Some(ref p) = args.out_evidence_md {
        std::fs::write(p, &report.evidence_markdown)?;
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

/// Executes `omega-agent ci-autofix`.
pub fn handle_ci_autofix_cli(args: CiAutofixCliArgs) -> Result<()> {
    let event = CiAutofixEvent::load_from(&args.event_json).map_err(|e| anyhow::anyhow!("{e}"))?;
    let level = parse_autonomy_level(&args.level).map_err(|e| anyhow::anyhow!("{e}"))?;
    let sandbox_mode = SandboxMode::parse(&args.sandbox).map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut llm = resolve_cli_llm_options(
        &args.llm_provider,
        args.llm_base_url.as_deref(),
        args.llm_model.as_deref(),
        args.verifier_model.as_deref(),
        args.llm_api_key_env.as_deref(),
        60,
        0,
        0,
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
    if let (Some(ref mut primary), Some(f)) = (&mut llm, fast) {
        primary.fast_tier = Some(f);
    }
    let report = run_ci_autofix(
        &args.repo,
        &event,
        &CiAutofixOptions {
            coder_max_turns: args.max_turns,
            require_hard_sandbox: args.require_hard_sandbox,
            skip_llm_auditor: args.skip_llm_auditor,
            confirm_pr_create: args.confirm_pr,
            base: RepoFixOptions {
                level,
                memory_path: None,
                llm,
                skip_verifier: false,
                sandbox: SandboxConfig {
                    mode: sandbox_mode,
                    docker_image: args.sandbox_image,
                    ..SandboxConfig::default()
                },
            },
            ..CiAutofixOptions::default()
        },
    )
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    let json_text = serde_json::to_string_pretty(&report)?;
    if let Some(ref p) = args.out_json {
        std::fs::write(p, &json_text)?;
    }
    if let Some(ref p) = args.out_evidence_md {
        std::fs::write(p, &report.pr_evidence_markdown)?;
    }
    println!("{json_text}");
    Ok(())
}
