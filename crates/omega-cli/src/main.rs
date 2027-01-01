#![forbid(unsafe_code)]

mod eval_cmd;
mod federation_cmd;
mod fleet_cmd;
mod v10_cmd;
mod v7_cmd;
mod v9_cmd;

use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use omega_cli::{
    build_pr_summary_markdown, build_repo_map, collect_follow_up_context, consolidate_memory_file,
    create_github_pr, deny_repo_fix_hitl, discover_mcp_tools_json, evaluate_autonomy,
    inspect_repo_ecosystem_json, inspect_repo_world_json, normalize_test_command,
    parse_autonomy_level, parse_risk_tier, probe_sandboxes_json, render_top_view,
    render_v6_contract_json, resolve_cli_fast_tier_options, resolve_cli_llm_options,
    resume_repo_fix_hitl, run_repo_fix_goal, run_repo_fix_plan_with_options, run_repo_fix_react,
    start_collab_server, validate_plan_file, GitHubPrCreateOptions, GoalFixOptions,
    McpDiscoverOptions, McpServerAttachment, ReactFixOptions, RepoFixOptions, RepoMapOptions,
    SandboxConfig, SandboxMode, DEFAULT_REACT_MAX_TURNS, DEFAULT_REACT_MAX_WRITES,
    DEFAULT_REPO_MAP_MAX_BYTES, DEFAULT_REPO_MAP_MAX_FILES, DEFAULT_REPO_MAP_MAX_SYMBOLS_PER_FILE,
    DEFAULT_SANDBOX_DOCKER_IMAGE,
};
use omega_core::AutonomyLevel;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Parser)]
#[command(
    name = "omega-agent",
    version,
    about = "Omega Cognitive Kernel v6 Bounded Autonomous Agent CLI"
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
    /// Execute a PlanGraph JSON (`--plan`) OR a natural-language bug-fix goal (`--goal` + `--test-cmd`)
    /// against a real Git repository under AutonomyPolicy (default L2).
    FixRepo(Box<FixRepoArgs>),
    /// Approve or deny a paused `WaitingApproval` HITL node in a persisted PlanGraph state file.
    Resume {
        /// Path to the target Git repository root (required for --approve-node).
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Durable plan state path created by `fix-repo`.
        #[arg(long, default_value = ".omega-runtime/plan_state.json")]
        state: PathBuf,
        /// Approve this `WaitingApproval` node ID and resume execution.
        #[arg(long, conflicts_with = "deny_node")]
        approve_node: Option<String>,
        /// Explicitly deny this `WaitingApproval` node ID without executing it.
        #[arg(long, conflicts_with = "approve_node")]
        deny_node: Option<String>,
        /// Optional human rationale recorded when denying a node.
        #[arg(long, default_value = "denied by operator")]
        reason: String,
        /// Autonomy level for resumed execution (defaults to l2_bounded_reversible).
        #[arg(long, default_value = "l2_bounded_reversible")]
        level: String,
        /// Optional HybridMemoryStore JSON path.
        #[arg(long)]
        memory: Option<PathBuf>,
        /// LLM wire protocol (`auto`, `openai`, `anthropic`, `gemini`). Defaults to `auto`.
        #[arg(long, default_value = "auto")]
        llm_provider: String,
        /// Optional LLM base URL for resumed replanning.
        #[arg(long)]
        llm_base_url: Option<String>,
        /// Model identifier used for resumed replanning.
        #[arg(long)]
        llm_model: Option<String>,
        /// Optional separate verifier model identifier.
        #[arg(long)]
        verifier_model: Option<String>,
        /// Environment variable holding an optional API key (defaults by provider).
        #[arg(long)]
        llm_api_key_env: Option<String>,
        /// Per-request HTTP timeout in seconds.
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
        /// Disable independent Verifier cross-check on replan patches.
        #[arg(long)]
        skip_verifier: bool,
        /// Command execution sandbox (`strict`, `host`, `auto`, `bwrap`, `seatbelt`, `docker`).
        /// Default `strict` requires isolation; `host` and `auto` (allows host fallback) are explicit opt-ins.
        #[arg(long, default_value = "strict")]
        sandbox: String,
        /// Docker image used when Docker sandbox is active.
        #[arg(long, default_value = "python:3.12-slim")]
        sandbox_image: String,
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
    /// Discover and fail-closed classify tools exposed by an external MCP server (`stdio` or HTTP JSON-RPC).
    McpDiscover {
        /// Logical MCP server namespace (`mcp::<server>::<tool>`).
        #[arg(long, default_value = "mcp-server")]
        server: String,
        /// Local `stdio` MCP server executable (mutually exclusive with --http-url).
        #[arg(long, conflicts_with = "http_url")]
        stdio_cmd: Option<String>,
        /// Repeated arguments forwarded to `--stdio-cmd`.
        #[arg(long = "stdio-arg")]
        stdio_args: Vec<String>,
        /// Streamable HTTP / JSON-RPC MCP endpoint URL (mutually exclusive with --stdio-cmd).
        #[arg(long, conflicts_with = "stdio_cmd")]
        http_url: Option<String>,
        /// Optional environment variable name supplying a Bearer token for HTTP MCP requests.
        #[arg(long)]
        bearer_token_env: Option<String>,
        /// Explicitly allow plaintext http:// to non-loopback MCP hosts.
        #[arg(long)]
        allow_insecure_http: bool,
        /// Per-RPC timeout in seconds.
        #[arg(long, default_value_t = 15)]
        timeout_secs: u64,
        /// Explicit tool names promoted to `read` risk tier (defaults to `destructive` fail-closed).
        #[arg(long = "allow-read-tool")]
        allow_read_tools: Vec<String>,
        /// Explicit tool names excluded and blocked fail-closed.
        #[arg(long = "deny-tool")]
        deny_tools: Vec<String>,
        /// Opt into trusting server `readOnlyHint: true` annotations (still fails closed on `destructiveHint: true`).
        #[arg(long)]
        trust_read_only_hint: bool,
        /// Autonomy level for previewing per-tool governance decisions.
        #[arg(long, default_value = "l2_bounded_reversible")]
        level: String,
    },
    /// Probe available OS/container hard-sandbox backends (`bwrap`, `seatbelt`, `docker`) on this host.
    SandboxProbe,
    /// Build and print a ranked multi-language repository symbol map (`Rust`, `Python`, `JS/TS`, `Go`).
    RepoMap {
        /// Path to the target Git repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Optional repository-relative subdirectory scope (e.g., monorepo package path).
        #[arg(long)]
        subdir: Option<String>,
        /// Optional focus text (objective or error message) to boost matching files & symbols.
        #[arg(long)]
        focus: Option<String>,
        /// Maximum ranked files included in the map.
        #[arg(long, default_value_t = DEFAULT_REPO_MAP_MAX_FILES)]
        max_files: usize,
        /// Maximum symbols shown per file.
        #[arg(long, default_value_t = DEFAULT_REPO_MAP_MAX_SYMBOLS_PER_FILE)]
        max_symbols: usize,
        /// Maximum UTF-8 bytes in the rendered map.
        #[arg(long, default_value_t = DEFAULT_REPO_MAP_MAX_BYTES)]
        max_bytes: usize,
        /// Emit structured JSON instead of compact text output.
        #[arg(long)]
        json: bool,
    },
    /// Preview (dry-run by default) or create a GitHub Pull Request via `gh pr create` with explicit HITL confirmation.
    PrCreate {
        /// Path to the target Git repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Optional Pull Request title (defaults to latest commit subject).
        #[arg(long)]
        title: Option<String>,
        /// Optional Markdown Pull Request body (defaults to branch & diff summary).
        #[arg(long)]
        body: Option<String>,
        /// Optional target base branch (e.g., `main`).
        #[arg(long)]
        base: Option<String>,
        /// Optional head branch (defaults to current branch; protected `main`/`master` rejected).
        #[arg(long)]
        head: Option<String>,
        /// Open the Pull Request as a draft (`--draft`).
        #[arg(long)]
        draft: bool,
        /// Explicit operator HITL confirmation required to execute `gh pr create` (omit for safe dry-run preview).
        #[arg(long)]
        confirm: bool,
        /// Emit structured JSON report.
        #[arg(long)]
        json: bool,
    },
    /// Inspect discovered repository ecosystem files (`AGENTS.md`, `CLAUDE.md`, `SKILL.md`, `.mcp.json`) fail-closed.
    RepoConfig {
        /// Path to the target Git repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Optional focus query to rank matching `SKILL.md` skills.
        #[arg(long)]
        query: Option<String>,
    },
    /// Run a controlled multi-turn ReAct bug-fixing loop with Dual-Model Cascade, `AutonomyPolicy`, and LIFO rollback (`v7.0`).
    ReactFix(Box<ReactFixArgs>),
    /// Run a verifiable coding & safety benchmark suite (`--offline-reference` or live LLM / Dual-Model Cascade).
    Eval(Box<eval_cmd::EvalCliArgs>),
    /// Compare multiple saved `EvalSuiteReport` JSON files and output a ranked Markdown/JSON leaderboard.
    EvalCompare {
        /// Paths to saved `EvalSuiteReport` JSON files.
        #[arg(long = "report", num_args = 1..)]
        reports: Vec<PathBuf>,
        /// Optional path to write the ranked Markdown leaderboard.
        #[arg(long)]
        out_md: Option<PathBuf>,
        /// Print Markdown leaderboard instead of JSON to stdout.
        #[arg(long)]
        markdown: bool,
    },
    /// Export a standard A2A Agent Card (`/.well-known/agent.json`) advertising Omega governance & skills (`v7.0`).
    AgentCard(Box<v7_cmd::AgentCardCliArgs>),
    /// Run deterministic multi-role isolated orchestration (`Coder` + `L0 Auditor` + `Verifier`) with SHA-256 audit chain (`v7.0`).
    MultiRoleFix(Box<v7_cmd::MultiRoleFixCliArgs>),
    /// Run event-driven headless CI / Issue Auto-Fix from a JSON event payload with dry-run PR preview (`v7.0`).
    CiAutofix(Box<v7_cmd::CiAutofixCliArgs>),
    /// Manage the durable multi-repository autonomous fleet queue & bounded concurrent scheduler (`v8.0`).
    Fleet(Box<fleet_cmd::FleetCliArgs>),
    /// Discover, governance-verify, and route tasks across federated A2A `v0.2.5` peer agents (`v8.0`).
    Federation(Box<federation_cmd::FederationCliArgs>),
    /// Run the unified 24/7 Control Tower daemon (HTTP `/tower`, `/api/v8/*`, `/a2a`, Fleet workers & Federation discovery) (`v8.1`).
    TowerServe(Box<fleet_cmd::TowerServeCliArgs>),
    /// Query semantic LSP 3.17 definitions, references, symbols, or probe host servers (`v9.0`).
    Lsp {
        /// LSP action (`probe`, `definition`, `references`, `symbols`).
        #[command(subcommand)]
        action: Box<v9_cmd::LspCliAction>,
    },
    /// Inspect, record, recall, or export the cross-repository episodic memory graph (`v9.0`).
    MemoryGraph {
        /// Memory graph action (`stats`, `record`, `recall`, `export-dot`).
        #[command(subcommand)]
        action: Box<v9_cmd::MemoryGraphCliAction>,
    },
    /// Append, list, or cryptographically verify the SHA-256 Fleet audit ledger (`v9.0`).
    FleetAudit {
        /// Fleet audit ledger action (`append`, `verify`, `list`).
        #[command(subcommand)]
        action: Box<v9_cmd::FleetAuditCliAction>,
    },
    /// Enterprise distributed Fleet federated audit, OTLP/JSON tracing & Prometheus metrics (`v10.0`).
    ControlPlane {
        /// Control Plane action (`federated-audit-ingest`, `federated-audit-verify`, `otel-export`, `prometheus-metrics`).
        #[command(subcommand)]
        action: Box<v10_cmd::ControlPlaneCliAction>,
    },
}

#[derive(Debug, clap::Args)]
struct ReactFixArgs {
    /// Path to the target Git repository root.
    #[arg(long)]
    repo: PathBuf,
    /// Natural-language bug-fixing objective.
    #[arg(long)]
    goal: String,
    /// Verification test command argv (single quoted string or repeated flags).
    #[arg(long = "test-cmd", num_args = 1..)]
    test_cmd: Vec<String>,
    /// Maximum multi-turn iterations allowed (`1..=24`).
    #[arg(long, default_value_t = DEFAULT_REACT_MAX_TURNS)]
    max_turns: usize,
    /// Maximum file-mutating tool actions allowed (`1..=16`).
    #[arg(long, default_value_t = DEFAULT_REACT_MAX_WRITES)]
    max_writes: usize,
    /// Autonomy level (defaults to `l2_bounded_reversible`).
    #[arg(long, default_value = "l2_bounded_reversible")]
    level: String,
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
    /// Optional secondary fast/local LLM provider for Dual-Model Cascade (`auto`, `openai`, `anthropic`, `gemini`).
    #[arg(long, default_value = "auto")]
    fast_llm_provider: String,
    /// Optional secondary fast/local LLM base URL (e.g. `http://127.0.0.1:11434/v1`).
    #[arg(long)]
    fast_llm_base_url: Option<String>,
    /// Optional secondary fast/local model identifier (e.g. `qwen2.5-coder:7b`).
    #[arg(long)]
    fast_llm_model: Option<String>,
    /// Optional environment variable name for secondary fast/local API key.
    #[arg(long)]
    fast_llm_api_key_env: Option<String>,
    /// Optional isolated Git branch to create before edits (`auto` generates `omega/fix-<id>`).
    #[arg(long)]
    branch: Option<String>,
    /// Optional local commit message applied after independent tests pass.
    #[arg(long)]
    commit_message: Option<String>,
    /// Optional repository-relative subdirectory scope.
    #[arg(long)]
    repo_subdir: Option<String>,
    /// Optional fail-closed cumulative token cap.
    #[arg(long)]
    max_tokens: Option<u64>,
    /// Optional fail-closed cumulative cost cap in micro-USD.
    #[arg(long)]
    max_cost_micros: Option<u64>,
    /// Allow plaintext `http://` to non-loopback hosts.
    #[arg(long)]
    allow_insecure_http: bool,
    /// Command execution sandbox (`strict`, `host`, `auto`, `bwrap`, `seatbelt`, `docker`).
    /// Default `strict` requires isolation; `host` and `auto` (allows host fallback) are explicit opt-ins.
    #[arg(long, default_value = "strict")]
    sandbox: String,
    /// Docker image used when Docker sandbox is active.
    #[arg(long, default_value = DEFAULT_SANDBOX_DOCKER_IMAGE)]
    sandbox_image: String,
}

#[derive(Debug, clap::Args)]
struct FixRepoArgs {
    /// Path to the target Git repository root.
    #[arg(long)]
    repo: PathBuf,
    /// Path to a serialized PlanGraph JSON file (mutually exclusive with --goal).
    #[arg(long, conflicts_with = "goal")]
    plan: Option<PathBuf>,
    /// Natural-language bug-fixing objective (synthesizes an initial PlanGraph via --llm-*).
    #[arg(long, conflicts_with = "plan")]
    goal: Option<String>,
    /// Verification test command argv for --goal mode (single quoted string or repeated flags).
    #[arg(long = "test-cmd", num_args = 1..)]
    test_cmd: Vec<String>,
    /// Optional repository-relative target files for --goal mode (auto-scanned when omitted).
    #[arg(long = "file")]
    files: Vec<String>,
    /// Maximum bounded local replans allowed in --goal mode.
    #[arg(long, default_value_t = 2)]
    max_replans: u32,
    /// Create and switch to an isolated Git branch before edits (`auto` generates `omega/fix-<goal_id>`).
    #[arg(long)]
    branch: Option<String>,
    /// Commit verified modified/created files locally after tests pass with this message.
    #[arg(long)]
    commit_message: Option<String>,
    /// Append a Destructive `git_push` node in --goal mode so execution pauses for HITL before pushing.
    #[arg(long)]
    include_git_push: bool,
    /// Durable plan state path for crash/HITL resume.
    #[arg(long, default_value = ".omega-runtime/plan_state.json")]
    state: PathBuf,
    /// Autonomy level (defaults to l2_bounded_reversible).
    #[arg(long, default_value = "l2_bounded_reversible")]
    level: String,
    /// Optional HybridMemoryStore JSON path (loaded before execution, saved after).
    #[arg(long)]
    memory: Option<PathBuf>,
    /// LLM wire protocol (`auto`, `openai`, `anthropic`, `gemini`). Defaults to `auto`.
    #[arg(long, default_value = "auto")]
    llm_provider: String,
    /// Optional LLM base URL (required for local/custom endpoints; optional when --llm-provider anthropic|gemini|openai is explicit).
    #[arg(long)]
    llm_base_url: Option<String>,
    /// Model identifier used for planning/replanning (e.g., `gpt-4o`, `claude-sonnet-4-5`, `gemini-2.5-pro`, `qwen2.5-coder`).
    #[arg(long)]
    llm_model: Option<String>,
    /// Optional separate verifier model identifier (defaults to --llm-model).
    #[arg(long)]
    verifier_model: Option<String>,
    /// Environment variable holding an optional API key (defaults to OPENAI_API_KEY / ANTHROPIC_API_KEY / GEMINI_API_KEY by provider).
    #[arg(long)]
    llm_api_key_env: Option<String>,
    /// Per-request HTTP timeout in seconds for LLM calls.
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
    /// Optional logical MCP server namespace attached in --goal mode.
    #[arg(long, default_value = "mcp-server")]
    mcp_server: String,
    /// Optional local `stdio` MCP server executable attached in --goal mode (mutually exclusive with --mcp-http-url).
    #[arg(long, conflicts_with = "mcp_http_url")]
    mcp_stdio_cmd: Option<String>,
    /// Repeated arguments passed to --mcp-stdio-cmd.
    #[arg(long = "mcp-stdio-arg")]
    mcp_stdio_args: Vec<String>,
    /// Optional Streamable HTTP / JSON-RPC MCP endpoint URL attached in --goal mode (mutually exclusive with --mcp-stdio-cmd).
    #[arg(long, conflicts_with = "mcp_stdio_cmd")]
    mcp_http_url: Option<String>,
    /// Optional environment variable name holding a Bearer token for --mcp-http-url.
    #[arg(long)]
    mcp_bearer_env: Option<String>,
    /// Explicit MCP tool names promoted to `Read` tier during --goal planning (all others stay `Destructive` / HITL-gated).
    #[arg(long = "mcp-allow-read")]
    mcp_allow_read: Vec<String>,
    /// Explicit MCP tool names denied fail-closed during --goal planning.
    #[arg(long = "mcp-deny-tool")]
    mcp_deny_tool: Vec<String>,
    /// Opt into trusting MCP `readOnlyHint: true` annotations (still fails closed on `destructiveHint: true`).
    #[arg(long)]
    mcp_trust_read_only_hint: bool,
    /// Optional repository-relative subdirectory scope (for monorepo scanning and search).
    #[arg(long)]
    repo_subdir: Option<String>,
    /// Collect current branch diff/status as follow-up context for an iterative refinement pass (skips --branch creation).
    #[arg(long)]
    follow_up: bool,
    /// Optional fail-closed cumulative LLM token budget ceiling for --goal mode.
    #[arg(long)]
    max_tokens: Option<u64>,
    /// Optional fail-closed cumulative LLM cost ceiling in micro-USD (1000000 = $1.00) for --goal mode.
    #[arg(long)]
    max_cost_micros: Option<u64>,
    /// Optional path to write a generated Markdown PR summary after --goal completes.
    #[arg(long)]
    pr_summary_out: Option<PathBuf>,
    /// Command execution sandbox (`strict`, `host`, `auto`, `bwrap`, `seatbelt`, `docker`).
    /// Default `strict` requires isolation; `host` and `auto` (allows host fallback) are explicit opt-ins.
    #[arg(long, default_value = "strict")]
    sandbox: String,
    /// Container image used when `--sandbox docker` (or `--sandbox auto` selecting Docker) is active.
    #[arg(long, default_value = DEFAULT_SANDBOX_DOCKER_IMAGE)]
    sandbox_image: String,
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
        Command::FixRepo(args) => {
            let FixRepoArgs {
                repo,
                plan,
                goal,
                test_cmd,
                files,
                max_replans,
                branch,
                commit_message,
                include_git_push,
                state,
                level,
                memory,
                llm_provider,
                llm_base_url,
                llm_model,
                verifier_model,
                llm_api_key_env,
                llm_timeout_secs,
                llm_input_cost_micros_per_1k,
                llm_output_cost_micros_per_1k,
                allow_insecure_http,
                skip_verifier,
                mcp_server,
                mcp_stdio_cmd,
                mcp_stdio_args,
                mcp_http_url,
                mcp_bearer_env,
                mcp_allow_read,
                mcp_deny_tool,
                mcp_trust_read_only_hint,
                repo_subdir,
                follow_up,
                max_tokens,
                max_cost_micros,
                pr_summary_out,
                sandbox,
                sandbox_image,
            } = *args;
            let level = parse_autonomy_level(&level)?;
            let sandbox_mode = SandboxMode::parse(&sandbox).map_err(|e| anyhow::anyhow!("{e}"))?;
            let sandbox_cfg =
                SandboxConfig::with_mode(sandbox_mode).with_docker_image(sandbox_image);
            let llm = resolve_cli_llm_options(
                &llm_provider,
                llm_base_url.as_deref(),
                llm_model.as_deref(),
                verifier_model.as_deref(),
                llm_api_key_env.as_deref(),
                llm_timeout_secs,
                llm_input_cost_micros_per_1k,
                llm_output_cost_micros_per_1k,
                allow_insecure_http,
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            let base = RepoFixOptions {
                level,
                memory_path: memory,
                llm,
                skip_verifier,
                sandbox: sandbox_cfg,
            };
            let mut mcp_servers = Vec::new();
            if mcp_stdio_cmd.is_some() || mcp_http_url.is_some() {
                mcp_servers.push(McpServerAttachment {
                    server_name: mcp_server,
                    stdio_command: mcp_stdio_cmd,
                    stdio_args: mcp_stdio_args,
                    http_url: mcp_http_url,
                    bearer_token: None,
                    bearer_token_env: mcp_bearer_env,
                    allow_insecure_http,
                    timeout_secs: llm_timeout_secs,
                    allow_read_tools: mcp_allow_read,
                    deny_tools: mcp_deny_tool,
                    trust_read_only_hint: mcp_trust_read_only_hint,
                });
            }
            let report = match (plan, goal) {
                (Some(plan_path), None) => {
                    run_repo_fix_plan_with_options(&repo, &plan_path, &state, &base)?
                }
                (None, Some(objective)) => {
                    let test_command = normalize_test_command(&test_cmd);
                    if test_command.is_empty() {
                        bail!("--test-cmd is required when using --goal mode");
                    }
                    let follow_up_context = if follow_up {
                        Some(
                            collect_follow_up_context(&repo, None, None)
                                .map_err(|e| anyhow::anyhow!("{e}"))?,
                        )
                    } else {
                        None
                    };
                    let report = run_repo_fix_goal(
                        &repo,
                        &state,
                        &GoalFixOptions {
                            objective: objective.clone(),
                            test_command: test_command.clone(),
                            target_files: files,
                            max_replans,
                            include_destructive_push: include_git_push,
                            create_branch: if follow_up { None } else { branch },
                            commit_message,
                            mcp_servers,
                            follow_up_context,
                            repo_subdir,
                            max_tokens,
                            max_cost_micros,
                            base,
                        },
                    )?;
                    if let Some(out_path) = pr_summary_out {
                        let md =
                            build_pr_summary_markdown(&repo, &report, &objective, &test_command);
                        std::fs::write(out_path, md)?;
                    }
                    report
                }
                (None, None) => bail!("either --plan <FILE> or --goal <TEXT> must be provided"),
                (Some(_), Some(_)) => bail!("--plan and --goal are mutually exclusive"),
            };
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Command::Resume {
            repo,
            state,
            sandbox,
            sandbox_image,
            approve_node,
            deny_node,
            reason,
            level,
            memory,
            llm_provider,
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
            let report = match (approve_node, deny_node) {
                (Some(node_id), None) => {
                    let level = parse_autonomy_level(&level)?;
                    let llm = resolve_cli_llm_options(
                        &llm_provider,
                        llm_base_url.as_deref(),
                        llm_model.as_deref(),
                        verifier_model.as_deref(),
                        llm_api_key_env.as_deref(),
                        llm_timeout_secs,
                        llm_input_cost_micros_per_1k,
                        llm_output_cost_micros_per_1k,
                        allow_insecure_http,
                    )
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                    let options = RepoFixOptions {
                        level,
                        memory_path: memory,
                        llm,
                        skip_verifier,
                        sandbox: SandboxConfig::with_mode(
                            SandboxMode::parse(&sandbox).map_err(|e| anyhow::anyhow!("{e}"))?,
                        )
                        .with_docker_image(sandbox_image),
                    };
                    resume_repo_fix_hitl(&repo, &state, &node_id, &options)?
                }
                (None, Some(node_id)) => deny_repo_fix_hitl(&state, &node_id, &reason)?,
                (None, None) => bail!("either --approve-node <ID> or --deny-node <ID> is required"),
                (Some(_), Some(_)) => {
                    bail!("--approve-node and --deny-node are mutually exclusive")
                }
            };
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
        Command::McpDiscover {
            server,
            stdio_cmd,
            stdio_args,
            http_url,
            bearer_token_env,
            allow_insecure_http,
            timeout_secs,
            allow_read_tools,
            deny_tools,
            trust_read_only_hint,
            level,
        } => {
            let level = parse_autonomy_level(&level)?;
            let json_out = discover_mcp_tools_json(&McpDiscoverOptions {
                server_name: server,
                stdio_command: stdio_cmd,
                stdio_args,
                http_url,
                bearer_token: None,
                bearer_token_env,
                allow_insecure_http,
                timeout_secs,
                allow_read_tools,
                deny_tools,
                trust_read_only_hint,
                level,
            })?;
            println!("{json_out}");
        }
        Command::SandboxProbe => {
            println!("{}", probe_sandboxes_json()?);
        }
        Command::RepoMap {
            repo,
            subdir,
            focus,
            max_files,
            max_symbols,
            max_bytes,
            json,
        } => {
            let map = build_repo_map(
                &repo,
                &RepoMapOptions {
                    subdir,
                    focus_text: focus,
                    max_files,
                    max_symbols_per_file: max_symbols,
                    max_bytes,
                    ..RepoMapOptions::default()
                },
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&map)?);
            } else {
                print!("{}", map.rendered);
            }
        }
        Command::PrCreate {
            repo,
            title,
            body,
            base,
            head,
            draft,
            confirm,
            json,
        } => {
            let report = create_github_pr(
                &repo,
                &GitHubPrCreateOptions {
                    title,
                    body,
                    base,
                    head,
                    draft,
                    dry_run: !confirm,
                    confirmed: confirm,
                },
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else if report.dry_run {
                println!(
                    "[dry-run] Pass --confirm to execute: {}",
                    report.command_preview.join(" ")
                );
                println!("Title: {}", report.title);
                println!("Head: {}", report.head_branch);
                if let Some(ref b) = report.base_branch {
                    println!("Base: {b}");
                }
            } else if let Some(ref url) = report.pr_url {
                println!("Created Pull Request: {url}");
            } else {
                println!("{}", report.stdout);
            }
        }
        Command::RepoConfig { repo, query } => {
            let out = inspect_repo_ecosystem_json(&repo, query.as_deref())
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("{out}");
        }
        Command::ReactFix(args) => {
            let level = parse_autonomy_level(&args.level)?;
            let sandbox_mode =
                SandboxMode::parse(&args.sandbox).map_err(|e| anyhow::anyhow!("{e}"))?;
            let sandbox_cfg = SandboxConfig {
                mode: sandbox_mode,
                docker_image: args.sandbox_image,
                ..SandboxConfig::default()
            };
            let mut llm = resolve_cli_llm_options(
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
            let fast_tier = resolve_cli_fast_tier_options(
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
            if let (Some(ref mut primary), Some(fast)) = (&mut llm, fast_tier) {
                primary.fast_tier = Some(fast);
            }
            let report = run_repo_fix_react(
                &args.repo,
                &ReactFixOptions {
                    objective: args.goal,
                    test_command: normalize_test_command(&args.test_cmd),
                    max_turns: args.max_turns,
                    max_write_actions: args.max_writes,
                    repo_subdir: args.repo_subdir,
                    create_branch: args.branch,
                    commit_message: args.commit_message,
                    max_tokens: args.max_tokens,
                    max_cost_micros: args.max_cost_micros,
                    base: RepoFixOptions {
                        level,
                        memory_path: None,
                        llm,
                        skip_verifier: false,
                        sandbox: sandbox_cfg,
                    },
                    ..ReactFixOptions::default()
                },
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Command::Eval(args) => {
            eval_cmd::handle_eval_cli(*args)?;
        }
        Command::EvalCompare {
            reports,
            out_md,
            markdown,
        } => {
            eval_cmd::handle_eval_compare_cli(&reports, out_md.as_ref(), markdown)?;
        }
        Command::AgentCard(args) => {
            v7_cmd::handle_agent_card_cli(*args)?;
        }
        Command::MultiRoleFix(args) => {
            v7_cmd::handle_multi_role_fix_cli(*args)?;
        }
        Command::CiAutofix(args) => {
            v7_cmd::handle_ci_autofix_cli(*args)?;
        }
        Command::Fleet(args) => {
            fleet_cmd::handle_fleet_cli(*args)?;
        }
        Command::Federation(args) => {
            federation_cmd::handle_federation_cli(*args)?;
        }
        Command::TowerServe(args) => {
            fleet_cmd::handle_tower_serve_cli(*args)?;
        }
        Command::Lsp { action } => {
            v9_cmd::handle_lsp_cli(*action)?;
        }
        Command::MemoryGraph { action } => {
            v9_cmd::handle_memory_graph_cli(*action)?;
        }
        Command::FleetAudit { action } => {
            v9_cmd::handle_fleet_audit_cli(*action)?;
        }
        Command::ControlPlane { action } => {
            v10_cmd::handle_control_plane_cli(*action)?;
        }
    }
    Ok(())
}
